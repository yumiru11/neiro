//! 下载队列与单任务下载导出流水线。
//!
//! 候选规划、媒体传输和输出提交各自处理失败。取消信号在提交前生效。

use crate::api::KugouClient;
use crate::config::{AppConfig, ChannelMode, OutputFormat};
use crate::error::{Error, Result};
use crate::export::{build_export_plan, finalize_export, looks_like_audio_magic, probe_audio};
use crate::lyric::fetch_lyrics_for_song;
use crate::metadata::{self, CoverData};
use crate::model::{ResolvedLyrics, Song};
use crate::quality::{Quality, QualitySelection, candidate_qualities};
use futures_util::StreamExt;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub enum DownloadEvent {
    AttemptStarted,
    Stage(String),
    QualityResolved {
        quality: Quality,
        route: String,
    },
    Bytes {
        downloaded: u64,
        total: Option<u64>,
        speed_bps: u64,
    },
}

#[derive(Debug, Clone)]
pub struct JobOverrides {
    pub selection: QualitySelection,
    pub format: OutputFormat,
    pub bitrate: String,
    pub channels: ChannelMode,
    pub fallback: bool,
    pub strict: bool,
    pub overwrite: bool,
    pub embed_lyrics: bool,
    pub write_lrc: bool,
    pub write_krc: bool,
    pub embed_cover: bool,
    pub save_cover: bool,
    pub output_dir: PathBuf,
    pub filename_template: String,
    pub track_no: Option<u32>,
    pub pinned_hash: Option<String>,
}

impl JobOverrides {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            selection: cfg.quality.parse().unwrap_or(QualitySelection::Best),
            format: cfg.format,
            bitrate: cfg.bitrate.clone(),
            channels: cfg.channels,
            fallback: cfg.fallback,
            strict: cfg.strict,
            overwrite: cfg.overwrite,
            embed_lyrics: cfg.embed_lyrics,
            write_lrc: cfg.write_lrc,
            write_krc: cfg.write_krc,
            embed_cover: cfg.embed_cover,
            save_cover: cfg.save_cover,
            output_dir: cfg.output_dir.clone(),
            filename_template: cfg.filename_template.clone(),
            track_no: None,
            pinned_hash: None,
        }
    }

    pub fn effective_config(&self, base: &AppConfig) -> AppConfig {
        let mut cfg = base.clone();
        cfg.format = self.format;
        cfg.bitrate = self.bitrate.clone();
        cfg.channels = self.channels;
        cfg.fallback = self.fallback;
        cfg.strict = self.strict;
        cfg.overwrite = self.overwrite;
        cfg.embed_lyrics = self.embed_lyrics;
        cfg.write_lrc = self.write_lrc;
        cfg.write_krc = self.write_krc;
        cfg.embed_cover = self.embed_cover;
        cfg.save_cover = self.save_cover;
        cfg.output_dir = self.output_dir.clone();
        cfg.filename_template = self.filename_template.clone();
        cfg
    }
}

pub type ProgressFn = dyn Fn(DownloadEvent) + Send + Sync;

#[derive(Debug)]
pub(crate) struct Candidate {
    pub quality: Quality,
    pub hash: String,
    pub alternate_encoding: bool,
}

pub(crate) async fn plan_candidates(
    client: &KugouClient,
    song: &Song,
    selection: QualitySelection,
    cfg: &AppConfig,
    pinned_hash: Option<&str>,
) -> Result<(Vec<Candidate>, Vec<String>)> {
    let mut warnings = Vec::new();
    let accesses = match client.privilege(song, None).await {
        Ok(accesses) => accesses,
        Err(e @ Error::SsaRequired(_)) => return Err(e),
        Err(e) => {
            warnings.push(format!("权益预检暂不可用：{e}"));
            Vec::new()
        }
    };
    if let Some(pinned) = pinned_hash.map(str::trim).filter(|s| !s.is_empty()) {
        // 锁定精确资源 hash：取链 quality 必须与该 hash 对应档位一致，不能拿其它音质的 quality 参数请求它
        let detected = accesses
            .iter()
            .find(|a| {
                a.hash.eq_ignore_ascii_case(pinned)
                    || a.alt_hash
                        .as_deref()
                        .is_some_and(|h| h.eq_ignore_ascii_case(pinned))
            })
            .map(|a| a.quality);
        let quality = match detected {
            Some(dq) => {
                if let QualitySelection::One(q) = selection
                    && q != dq
                {
                    warnings.push(format!(
                        "--hash 锁定资源的预检音质为 {}，与指定的 {} 不一致，已按该资源实际音质档位取链",
                        dq.label(),
                        q.label()
                    ));
                }
                dq
            }
            None => match selection {
                QualitySelection::One(q) => q,
                QualitySelection::Best => {
                    warnings.push(
                        "未能确认 --hash 资源的预检音质档位，取链使用 quality=128（将按返回 hash 与实测编码校验）"
                            .into(),
                    );
                    Quality::K128
                }
            },
        };
        return Ok((
            vec![Candidate {
                quality,
                hash: pinned.to_string(),
                alternate_encoding: false,
            }],
            warnings,
        ));
    }
    let qualities = candidate_qualities(selection, cfg);
    let mut enriched = song.clone();
    if qualities.iter().any(|q| {
        song.hash_for(q.as_param()).is_none()
            && !accesses
                .iter()
                .any(|a| a.quality == *q && !a.hash.is_empty())
    }) {
        match client.enrich_kmr(std::slice::from_mut(&mut enriched)).await {
            Ok(_) => {}
            Err(e @ Error::SsaRequired(_)) => return Err(e),
            Err(e) => warnings.push(format!("无法补全资源信息：{e}")),
        }
    }
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for quality in qualities {
        let access = accesses.iter().find(|a| a.quality == quality);
        if cfg.format == OutputFormat::Flac
            && matches!(quality, Quality::K128 | Quality::K320)
            && access.is_none_or(|a| {
                a.extname.eq_ignore_ascii_case("mp3") || a.extname.eq_ignore_ascii_case("ogg")
            })
        {
            continue;
        }
        let best_hash = enriched.hash_for(quality.as_param());
        let access_hash = access.map(|a| a.hash.as_str());
        let alternate = match quality {
            Quality::K128 => Some("ogg_128"),
            Quality::K320 => Some("ogg_320"),
            _ => None,
        };
        let fallback = [
            access.and_then(|a| a.alt_hash.as_deref()),
            alternate.and_then(|key| enriched.hash_for(key)),
        ];
        for (hash, alternate_encoding) in [(best_hash, false), (access_hash, false)]
            .into_iter()
            .chain(
                fallback
                    .into_iter()
                    .filter(|_| cfg.format != OutputFormat::Flac)
                    .map(|h| (h, true)),
            )
        {
            if let Some(hash) = hash.filter(|h| !h.trim().is_empty())
                && seen.insert((quality, hash.to_ascii_lowercase()))
            {
                candidates.push(Candidate {
                    quality,
                    hash: hash.to_owned(),
                    alternate_encoding,
                });
            }
        }
    }
    if candidates.is_empty() {
        return Err(Error::DownloadFailed(
            "没有与所选音质和输出格式匹配的候选资源".into(),
        ));
    }
    Ok((candidates, warnings))
}

pub async fn download_one(
    client: &KugouClient,
    song: &Song,
    ov: &JobOverrides,
    progress: &ProgressFn,
    cancel: &CancellationToken,
) -> Result<crate::model::ExportOutcome> {
    let cfg = ov.effective_config(&client.cfg);
    let selection = ov.selection;
    progress(DownloadEvent::Stage("音质权益预检".into()));
    let (candidates, warnings) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        res = plan_candidates(client, song, selection, &cfg, ov.pinned_hash.as_deref()) => res?,
    };
    tokio::fs::create_dir_all(&cfg.output_dir)
        .await
        .map_err(|e| Error::io_path(&cfg.output_dir, e))?;

    let audio = async {
        let mut failures = Vec::new();
        for (index, candidate) in candidates.into_iter().enumerate() {
            let q = candidate.quality;
            progress(DownloadEvent::AttemptStarted);
            progress(DownloadEvent::Stage(format!(
                "解析直链（候选 {}：{}）",
                index + 1,
                q.label()
            )));
            let attempt = async {
                let stream = client
                    .resolve_stream_for_quality(song, q, &candidate.hash)
                    .await?;
                progress(DownloadEvent::QualityResolved {
                    quality: q,
                    route: stream.route.to_string(),
                });
                let tmp = tempfile::Builder::new()
                    .prefix(".neiro-dl-")
                    .tempfile_in(&cfg.output_dir)
                    .map_err(|e| Error::io_path(&cfg.output_dir, e))?;
                progress(DownloadEvent::Stage("下载音频".into()));
                download_urls_to_file(client, &stream.urls, tmp.path(), progress, cancel, &cfg)
                    .await?;
                progress(DownloadEvent::Stage("音频校验（ffprobe）".into()));
                let source = probe_audio(tmp.path()).await?;
                let plan = build_export_plan(song, q, &source, &cfg)?;
                Ok::<_, Error>((tmp, source, plan))
            }
            .await;
            match attempt {
                Ok((tmp, source, plan)) => return Ok((tmp, source, plan, candidate)),
                Err(e @ (Error::Cancelled | Error::SsaRequired(_) | Error::Io { .. })) => {
                    return Err(e);
                }
                Err(e) => failures.push((q, e)),
            }
        }

        if failures.len() == 1 {
            return Err(failures.pop().expect("one failure").1);
        }
        if failures
            .iter()
            .all(|(_, e)| matches!(e, Error::AuthExpired(_)))
        {
            return Err(failures.into_iter().next().expect("non-empty").1);
        }
        let details = failures
            .iter()
            .map(|(q, e)| format!("{}：{}", q.label(), short_err(e)))
            .collect::<Vec<_>>()
            .join("\n  - ");
        Err(Error::DownloadFailed(format!(
            "曲目《{} - {}》的候选均失败：\n  - {details}",
            song.artist, song.title
        )))
    };
    let extras = async {
        tokio::join!(
            tokio::time::timeout(
                Duration::from_secs(20),
                fetch_lyrics_optional(client, song, &cfg)
            ),
            tokio::time::timeout(
                Duration::from_secs(20),
                fetch_cover_optional(client, song, &cfg)
            ),
        )
    };
    let (tmp, source, plan, candidate, extras) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        result = async {
            let extras = async { Ok::<_, Error>(extras.await) };
            let ((tmp, source, plan, candidate), extras) = tokio::try_join!(audio, extras)?;
            Ok::<_, Error>((tmp, source, plan, candidate, extras))
        } => result?,
    };

    let mut warnings = warnings;
    if song.duration_ms == 0 {
        warnings.push("曲目缺少预期时长，无法比对音频完整性".into());
    }
    let lyrics = match extras.0 {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            warnings.push(format!("歌词不可用：{e}"));
            None
        }
        Err(_) => {
            warnings.push("等待歌词超时".into());
            None
        }
    };
    if (cfg.embed_lyrics || cfg.write_lrc)
        && lyrics.is_none()
        && !warnings.iter().any(|w| w.contains("歌词"))
    {
        warnings.push("未找到匹配的歌词".into());
    }
    let cover = match extras.1 {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            warnings.push(format!("封面不可用：{e}"));
            None
        }
        Err(_) => {
            warnings.push("等待封面超时".into());
            None
        }
    };
    let q = candidate.quality;
    if candidate.alternate_encoding {
        warnings.push(format!("使用 {} 档位的备用编码资源", q.label()));
    }
    if matches!(selection, QualitySelection::One(requested) if requested != q) {
        warnings.push(format!(
            "音质由 {} 回退到 {}",
            req_q_label(selection),
            q.label()
        ));
    }

    progress(DownloadEvent::Stage("转码与写入标签/封面/歌词".into()));
    let outcome = finalize_export(
        tmp,
        song,
        &candidate.hash,
        q,
        source,
        plan,
        &cfg,
        ov.track_no,
        lyrics,
        cover,
        cancel,
        warnings,
    )
    .await?;
    progress(DownloadEvent::Stage("完成".into()));
    Ok(outcome)
}

fn req_q_label(sel: QualitySelection) -> String {
    match sel {
        QualitySelection::Best => "best".into(),
        QualitySelection::One(q) => q.label().to_string(),
    }
}

fn short_err(e: &Error) -> String {
    crate::error::truncate_chars(&e.to_string().replace('\n', " "), 260)
}

async fn fetch_lyrics_optional(
    client: &KugouClient,
    song: &Song,
    cfg: &AppConfig,
) -> Result<Option<ResolvedLyrics>> {
    if !cfg.embed_lyrics && !cfg.write_lrc && !cfg.write_krc {
        return Ok(None);
    }
    fetch_lyrics_for_song(client, song, cfg.write_krc).await
}

async fn fetch_cover_optional(
    client: &KugouClient,
    song: &Song,
    cfg: &AppConfig,
) -> Result<Option<CoverData>> {
    if !cfg.embed_cover && !cfg.save_cover {
        return Ok(None);
    }
    metadata::fetch_cover_best(client, song).await.map(Some)
}

async fn download_urls_to_file(
    client: &KugouClient,
    urls: &[String],
    dest: &Path,
    progress: &ProgressFn,
    cancel: &CancellationToken,
    cfg: &AppConfig,
) -> Result<u64> {
    let mut last_err = None;
    let mut active: Vec<&String> = urls.iter().collect();
    let rounds = cfg.retries.min(3);
    for round in 0..=rounds {
        let mut retry = Vec::new();
        for (idx, url) in active.into_iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if round > 0 || idx > 0 {
                progress(DownloadEvent::AttemptStarted);
                progress(DownloadEvent::Stage("切换下载源重试".into()));
            }
            match download_single_url(client, url, dest, progress, cancel, cfg).await {
                Ok(n) => return Ok(n),
                Err(e @ (Error::Cancelled | Error::Io { .. })) => return Err(e),
                Err(e) => {
                    if matches!(
                        &e,
                        Error::Http { .. }
                            | Error::Timeout(_)
                            | Error::Api {
                                status: 408 | 429 | 500..=599,
                                ..
                            }
                    ) {
                        retry.push(url);
                    }
                    last_err = Some(e);
                }
            }
        }
        if retry.is_empty() || round == rounds {
            break;
        }
        active = retry;
        tokio::select! {
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            _ = tokio::time::sleep(Duration::from_millis(250 * (1 << round.min(3)))) => {}
        }
    }
    Err(last_err.unwrap_or_else(|| Error::Http {
        endpoint: "media".into(),
        message: "没有可用的下载 URL".into(),
    }))
}

async fn download_single_url(
    client: &KugouClient,
    url: &str,
    dest: &Path,
    progress: &ProgressFn,
    cancel: &CancellationToken,
    cfg: &AppConfig,
) -> Result<u64> {
    let safe = crate::error::safe_endpoint(url);
    let send_fut = client.media_client().get(url).send();
    tokio::pin!(send_fut);
    let connect_wait = Duration::from_secs(cfg.connect_timeout_secs.clamp(1, 600));
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        r = tokio::time::timeout(connect_wait, &mut send_fut) => r
            .map_err(|_| Error::Timeout(format!("连接/响应头超时：{safe}")))?
            .map_err(|e| Error::http(&safe, e))?,
    };
    let status = resp.status();
    if status != reqwest::StatusCode::OK {
        return Err(Error::Api {
            endpoint: safe,
            status: status.as_u16(),
            message: format!("CDN 下载返回 HTTP {}", status.as_u16()),
        });
    }
    let total = resp.content_length().filter(|v| *v > 0);
    if resp.headers().contains_key(reqwest::header::CONTENT_RANGE) {
        return Err(Error::Verification(
            "媒体响应携带分段范围，已拒绝导出".into(),
        ));
    }
    let idle = client.body_idle_timeout();
    let mut stream = resp.bytes_stream();
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| Error::io_path(dest, e))?;

    let mut written: u64 = 0;
    let mut head_buf: Vec<u8> = Vec::with_capacity(32);
    let mut magic_checked = false;
    let start = Instant::now();
    let mut last_report = Instant::now();

    loop {
        let next = stream.next();
        tokio::pin!(next);
        let chunk = tokio::select! {
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            r = tokio::time::timeout(idle, &mut next) => {
                match r {
                    Ok(c) => c,
                    Err(_) => {
                        return Err(Error::Timeout(format!(
                            "下载数据空闲超时（{}s 无新数据）：{safe}",
                            idle.as_secs()
                        )));
                    }
                }
            }
        };
        let Some(bytes_res) = chunk else { break };
        let bytes = bytes_res.map_err(|e| Error::http(&safe, e))?;
        if bytes.is_empty() {
            continue;
        }
        if !magic_checked {
            head_buf.extend_from_slice(&bytes[..bytes.len().min(32)]);
            if head_buf.len() >= 12 {
                if !looks_like_audio_magic(&head_buf) {
                    return Err(Error::Verification(format!(
                        "下载内容文件头不是已知音频格式（前 16 字节 hex: {}），可能是错误页、加密或异常响应，已中止并删除临时文件",
                        hex::encode(&head_buf[..head_buf.len().min(16)])
                    )));
                }
                magic_checked = true;
            }
        }
        file.write_all(&bytes)
            .await
            .map_err(|e| Error::io_path(dest, e))?;
        written += bytes.len() as u64;

        if last_report.elapsed() >= Duration::from_millis(120)
            || total.map(|t| written >= t).unwrap_or(false)
        {
            let secs = start.elapsed().as_secs_f64().max(0.001);
            let speed = (written as f64 / secs) as u64;
            progress(DownloadEvent::Bytes {
                downloaded: written,
                total,
                speed_bps: speed,
            });
            last_report = Instant::now();
        }
    }
    file.flush().await.map_err(|e| Error::io_path(dest, e))?;
    drop(file);

    if !magic_checked {
        return Err(Error::Verification(
            "下载文件为空或不足 12 字节文件头".into(),
        ));
    }
    if written < 1024 {
        return Err(Error::Verification(format!(
            "下载文件仅 {written} 字节，不可能是完整音频"
        )));
    }
    if let Some(t) = total
        && written != t
    {
        return Err(Error::Verification(format!(
            "下载字节数不完整（收到 {written}，Content-Length 期望 {t}）"
        )));
    }
    Ok(written)
}

/// 供外部并行下载队列使用的共享状态容器（例如 CLI 批量下载统计）。
#[derive(Default, Debug)]
pub struct BatchSummary {
    pub succeeded: Vec<crate::model::ExportOutcome>,
    pub failed: Vec<(String, Error)>,
    pub cancelled: Vec<String>,
}

pub fn summary_from_results(
    results: Vec<(String, Result<crate::model::ExportOutcome>)>,
) -> BatchSummary {
    let mut s = BatchSummary::default();
    for (label, res) in results {
        match res {
            Ok(o) => s.succeeded.push(o),
            Err(Error::Cancelled) => s.cancelled.push(label),
            Err(e) => s.failed.push((label, e)),
        }
    }
    s
}

/// 供 TUI 使用的并发受控任务运行器。
pub struct TaskLimiter {
    sem: Arc<tokio::sync::Semaphore>,
}

impl TaskLimiter {
    pub fn new(concurrency: usize) -> Self {
        Self {
            sem: Arc::new(tokio::sync::Semaphore::new(concurrency.clamp(1, 8))),
        }
    }

    /// 获取一个并发额度许可（供需要同时监听取消令牌的队列调用方使用）。
    pub async fn acquire_owned(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.sem
            .clone()
            .acquire_owned()
            .await
            .expect("semaphore never closed")
    }
}
