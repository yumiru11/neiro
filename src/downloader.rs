//! 下载队列与单任务下载导出流水线。
//!
//! 可靠性设计：
//! - 分阶段超时：连接/响应头超时 + body **空闲超时**（持续传输大文件不会被总时长一刀切）；
//! - 主 URL 失败自动尝试 `backupUrl`；403/超时可重试有限次数；
//! - 所有临时文件放在目标目录同分区（保证 `rename` 原子生效），`Drop` 守卫在取消/报错/提前返回时
//!   一律清理残留临时文件；
//! - 歌词与封面并发拉取但不阻塞主下载；二者失败只产生告警，不影响音频落盘；
//! - 任务取消通过 `CancellationToken` 传递至 HTTP 流读取与 ffmpeg 子进程（立即 kill）。

use crate::api::KugouClient;
use crate::config::{AppConfig, ChannelMode, OutputFormat};
use crate::error::{Error, Result};
use crate::export::{
    build_export_plan, build_target_path, finalize_export, looks_like_audio_magic, probe_audio,
};
use crate::lyric::fetch_lyrics_for_song;
use crate::metadata::{self, CoverData};
use crate::model::{AccountVipStatus, ResolvedLyrics, Song};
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
    Warning(String),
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
    pub membership: Option<AccountVipStatus>,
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
            membership: None,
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

struct TempFileGuard {
    path: PathBuf,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub type ProgressFn = dyn Fn(DownloadEvent) + Send + Sync;

/// 单首歌曲完整流程：预检 -> 候选直链 -> 并发下载/歌词/封面 -> 校验 -> 转码/标签 -> 原子导出。
pub async fn download_one(
    client: &KugouClient,
    song: &Song,
    ov: &JobOverrides,
    progress: &ProgressFn,
    cancel: &CancellationToken,
) -> Result<crate::model::ExportOutcome> {
    let job_cfg = ov.effective_config(&client.cfg);
    let selection = ov.selection;

    progress(DownloadEvent::Stage("音质权益预检".into()));
    let accesses = match tokio::select! {
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        r = client.privilege(song, ov.membership.as_ref()) => r,
    } {
        Ok(a) => a,
        Err(e) => {
            progress(DownloadEvent::Warning(format!(
                "权益预检接口暂不可用（继续直接尝试取链）：{e}"
            )));
            Vec::new()
        }
    };

    // 组织候选 (音质, 资源 hash, 是否 OGG 编码 hash)
    let qualities = candidate_qualities(selection, &job_cfg);
    let mut hash_attempts: Vec<(Quality, String, bool)> = Vec::new();
    let mut seen_hashes = HashSet::new();
    for q in &qualities {
        let q = *q;
        let song_h = song.hash_for(q.as_param()).map(str::to_string);
        let acc_h = accesses
            .iter()
            .find(|a| a.quality == q && !a.hash.is_empty())
            .map(|a| a.hash.clone());
        for h in [song_h, acc_h].into_iter().flatten() {
            if !h.is_empty() && seen_hashes.insert(h.to_ascii_lowercase()) {
                hash_attempts.push((q, h, false));
            }
        }
    }
    // 若目标音质在搜索与权益中都缺 hash，尝试一次 KMR 元数据补全
    let need_kmr = qualities
        .iter()
        .any(|q| !hash_attempts.iter().any(|(aq, _, _)| aq == q));
    if need_kmr {
        let mut one = [song.clone()];
        if client.enrich_kmr(&mut one).await.unwrap_or(0) > 0 {
            for q in &qualities {
                if !hash_attempts.iter().any(|(aq, _, _)| aq == q)
                    && let Some(h) = one[0].hash_for(q.as_param())
                    && !h.is_empty()
                    && seen_hashes.insert(h.to_ascii_lowercase())
                {
                    hash_attempts.push((*q, h.to_string(), false));
                }
            }
        }
    }

    // 128/320 的 OGG 编码 hash 作为最后兜底（非无损音质才允许），仅在有候选时才加入
    if job_cfg.format != OutputFormat::Flac {
        for q in [Quality::K128, Quality::K320] {
            if !qualities.contains(&q) {
                continue;
            }
            if let Some(acc) = accesses.iter().find(|a| a.quality == q)
                && let Some(alt) = acc.alt_hash.as_deref().filter(|s| !s.is_empty())
                && seen_hashes.insert(alt.to_ascii_lowercase())
            {
                hash_attempts.push((q, alt.to_string(), true));
            }
        }
    }

    if hash_attempts.is_empty() {
        return Err(Error::DownloadFailed(
            "没有可用于请求的音质资源 hash（搜索结果与权益接口均未提供）".into(),
        ));
    }

    tokio::fs::create_dir_all(&job_cfg.output_dir)
        .await
        .map_err(|e| Error::io_path(&job_cfg.output_dir, e))?;

    let mut errors: Vec<String> = Vec::new();
    let max_attempts = hash_attempts.len().min(8);
    for (attempt_idx, (q, hash, is_ogg_hash)) in
        hash_attempts.into_iter().take(max_attempts).enumerate()
    {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let q_label = q.label();
        progress(DownloadEvent::Stage(format!(
            "解析直链（第 {} 个候选：{q_label}）",
            attempt_idx + 1
        )));
        let stream = match client.resolve_stream_for_quality(song, q, &hash).await {
            Ok(s) => s,
            Err(e) => {
                errors.push(format!("{q_label}：{}", short_err(&e)));
                if matches!(e, Error::SsaRequired(_)) {
                    return Err(e);
                }
                continue;
            }
        };

        if is_ogg_hash {
            progress(DownloadEvent::Warning(format!(
                "MP3 原资源 hash 取链未成功，回退尝试音质 {} 的 OGG 编码资源 hash（导出 MP3 时会有损转码）",
                q.as_param()
            )));
        }
        progress(DownloadEvent::QualityResolved {
            quality: q,
            route: stream.route.to_string(),
        });

        let tmp_dl = job_cfg.output_dir.join(format!(
            ".neiro-dl-{}-{}.tmp",
            std::process::id(),
            rand::RngCore::next_u32(&mut rand::rngs::OsRng)
        ));
        let _guard = TempFileGuard {
            path: tmp_dl.clone(),
        };

        // 音频下载与歌词/封面拉取并发执行，取消信号可随时打断
        let audio_fut =
            download_urls_to_file(client, &stream.urls, &tmp_dl, progress, cancel, &job_cfg);
        let lyrics_fut = fetch_lyrics_optional(client, song, &job_cfg);
        let cover_fut = fetch_cover_optional(client, song, &job_cfg);
        tokio::pin!(audio_fut);
        tokio::pin!(lyrics_fut);
        tokio::pin!(cover_fut);

        progress(DownloadEvent::Stage("下载音频".into()));
        let joined = tokio::select! {
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            r = async { tokio::join!(audio_fut, lyrics_fut, cover_fut) } => r,
        };

        if let Err(e) = joined.0 {
            if matches!(e, Error::Cancelled) || cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            errors.push(format!("{q_label} 下载失败：{}", short_err(&e)));
            progress(DownloadEvent::Warning(format!(
                "{q_label} 下载失败，尝试下一候选（如有）"
            )));
            if matches!(e, Error::SsaRequired(_)) {
                return Err(e);
            }
            continue;
        }

        progress(DownloadEvent::Stage("音频校验（ffprobe）".into()));
        let probed = match probe_audio(&tmp_dl).await {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{q_label} 校验失败：{e}"));
                continue;
            }
        };
        let plan = match build_export_plan(song, q, &probed, &job_cfg) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{q_label} 被导出规则拦截：{e}"));
                progress(DownloadEvent::Warning(format!("拒绝导出 {q_label}：{e}")));
                continue;
            }
        };

        let final_path = build_target_path(
            &job_cfg.output_dir,
            &job_cfg.filename_template,
            song,
            ov.track_no,
            &plan.filename_quality_tag,
            &plan.target_ext,
            job_cfg.overwrite,
        );

        let mut extra_warnings = Vec::new();
        let lyrics_ref: Option<ResolvedLyrics> = match joined.1 {
            Ok(v) => v,
            Err(e) => {
                extra_warnings.push(format!("歌词获取失败（不影响音频）：{e}"));
                None
            }
        };
        if (job_cfg.embed_lyrics || job_cfg.write_lrc) && lyrics_ref.is_none() {
            extra_warnings
                .push("未找到时长、歌名与歌手均匹配的歌词，已跳过歌词内嵌（避免写入错词）".into());
        }
        let cover_ref: Option<CoverData> = match joined.2 {
            Ok(v) => v,
            Err(e) => {
                extra_warnings.push(format!("封面获取失败（不影响音频）：{e}"));
                None
            }
        };

        progress(DownloadEvent::Stage("转码与写入标签/封面/歌词".into()));
        match finalize_export(
            &tmp_dl,
            &final_path,
            song,
            &hash,
            q,
            &plan,
            &job_cfg,
            ov.track_no,
            lyrics_ref.as_ref(),
            cover_ref.as_ref(),
            cancel,
            extra_warnings,
        )
        .await
        {
            Ok(mut outcome) => {
                if matches!(selection, QualitySelection::One(req_q) if req_q != q) {
                    outcome.warnings.push(format!(
                        "请求音质 {} 未能直接获取，按回退规则实际导出音质 {}（实际编码 {}）",
                        req_q_label(selection),
                        q.label(),
                        outcome.codec
                    ));
                }
                for w in &outcome.warnings {
                    progress(DownloadEvent::Warning(w.clone()));
                }
                progress(DownloadEvent::Stage("完成".into()));
                return Ok(outcome);
            }
            Err(e) => {
                // 如果已把文件移到最终位置但后续步骤报错，且任务被取消，清理半成品
                if cancel.is_cancelled() || matches!(e, Error::Cancelled) {
                    let _ = tokio::fs::remove_file(&final_path).await;
                    return Err(Error::Cancelled);
                }
                errors.push(format!("{q_label} 导出收尾失败：{e}"));
            }
        }
    }

    Err(Error::DownloadFailed(format!(
        "曲目《{} - {}》未能导出，候选尝试记录：\n  - {}",
        song.artist,
        song.title,
        errors.join("\n  - ")
    )))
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
    if !cfg.embed_lyrics && !cfg.write_lrc {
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
    let mut last_err: Option<Error> = None;
    let rounds = cfg.retries.min(3) + 1;
    for round in 0..rounds {
        for (idx, url) in urls.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if round > 0 || idx > 0 {
                progress(DownloadEvent::Stage(format!(
                    "切换下载源重试（第 {} 轮 / 候选源 {}）",
                    round + 1,
                    idx + 1
                )));
            }
            match download_single_url(client, url, dest, progress, cancel, cfg).await {
                Ok(n) => return Ok(n),
                Err(e) => {
                    if matches!(e, Error::Cancelled) {
                        return Err(e);
                    }
                    last_err = Some(e);
                }
            }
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
    let connect_wait = Duration::from_secs(cfg.connect_timeout_secs.max(15));
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        r = tokio::time::timeout(connect_wait, &mut send_fut) => r
            .map_err(|_| Error::Timeout(format!("连接/响应头超时：{safe}")))?
            .map_err(|e| Error::http(&safe, e))?,
    };
    let status = resp.status();
    if !status.is_success() {
        return Err(Error::Api {
            endpoint: safe,
            status: status.as_u16(),
            message: format!("CDN 下载返回 HTTP {}", status.as_u16()),
        });
    }
    let total = resp.content_length().filter(|v| *v > 0);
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
                        hex::encode(&head_buf[..16])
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
    pub failed: Vec<(String, String)>,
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
            Err(e) => s.failed.push((label, e.to_string())),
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

    pub async fn run<F, T>(&self, fut: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        let permit = self
            .sem
            .clone()
            .acquire_owned()
            .await
            .expect("semaphore never closed");
        let out = fut.await;
        drop(permit);
        out
    }
}
