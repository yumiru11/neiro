//! 音频校验（magic + ffprobe）、防假无损与防试听导出规则、ffmpeg 转码与原子落盘。

use crate::error::{Error, Result};
use crate::metadata::{CoverData, TagMetadata, write_tags};
use crate::model::{ExportOutcome, MediaProbeInfo, ResolvedLyrics, Song};
use crate::quality::Quality;
use crate::{t, tf};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct ExportPlan {
    pub target_ext: String,
    pub need_transcode: bool,
    pub channels_downmix: bool,
    pub warnings: Vec<String>,
}

/// 通过文件头 magic 识别容器类型。
pub fn detect_container_magic(head: &[u8]) -> Option<&'static str> {
    if head.len() < 12 {
        return None;
    }
    if head.starts_with(b"fLaC") {
        return Some("flac");
    }
    if head.starts_with(b"OggS") {
        return Some("ogg");
    }
    if &head[4..8] == b"ftyp" {
        return Some("m4a");
    }
    if head.starts_with(b"RIFF") && &head[8..12] == b"WAVE" {
        return Some("wav");
    }
    if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Some("mka");
    }
    if head.starts_with(b"DSD ") {
        return Some("dsf");
    }
    if head.starts_with(b"ID3") {
        return Some("mp3");
    }
    if head[0] == 0xFF && (head[1] & 0xE0) == 0xE0 {
        // MP3 / AAC ADTS 同步字；若是 (head[1] & 0x06)==0 更像 ADTS，统一标 mp3/aac 候选由 ffprobe 定 codec
        if head[1] & 0x06 == 0 {
            return Some("aac");
        }
        return Some("mp3");
    }
    None
}

pub fn looks_like_audio_magic(head: &[u8]) -> bool {
    detect_container_magic(head).is_some()
}

pub fn codec_is_lossless(codec: &str) -> Option<bool> {
    let c = codec.to_ascii_lowercase();
    if matches!(
        c.as_str(),
        "flac" | "alac" | "wavpack" | "tta" | "ape" | "shorten"
    ) || c.starts_with("pcm_")
        || c.starts_with("dsd_")
    {
        return Some(true);
    }
    if matches!(
        c.as_str(),
        "mp3"
            | "mp2"
            | "vorbis"
            | "opus"
            | "aac"
            | "ac3"
            | "eac3"
            | "wma_v1"
            | "wma_v2"
            | "amr_nb"
            | "amr_wb"
            | "atrac3"
            | "cook"
    ) || c.starts_with("wma")
    {
        return Some(false);
    }
    None
}

fn json_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn json_f64(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn ffprobe_bin() -> PathBuf {
    std::env::var("NEIRO_FFPROBE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("ffprobe"))
}

fn ffmpeg_bin() -> PathBuf {
    std::env::var("NEIRO_FFMPEG")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

pub async fn probe_audio(path: &Path) -> Result<MediaProbeInfo> {
    let mut cmd = tokio::process::Command::new(ffprobe_bin());
    cmd.kill_on_drop(true)
        .arg("-v")
        .arg("error")
        .arg("-select_streams")
        .arg("a:0")
        .arg("-show_entries")
        .arg("stream=codec_name,sample_rate,channels,duration,bit_rate:format=format_name,duration,bit_rate")
        .arg("-of")
        .arg("json")
        .arg(path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| Error::Verification(t!("domain.export.ffprobe_timeout")))?
        .map_err(|e| {
            Error::Verification(tf!(
                "domain.export.ffprobe_exec_failed",
                "error" => e
            ))
        })?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Verification(tf!(
            "domain.export.ffprobe_parse_failed",
            "error" => crate::error::truncate_chars(err.trim(), 240)
        )));
    }
    let val: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| Error::Verification(tf!("domain.export.ffprobe_json_failed", "error" => e)))?;
    let stream = val
        .get("streams")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| Error::Verification(t!("domain.export.ffprobe_no_stream")))?;
    let fmt = val.get("format");
    let codec = stream
        .get("codec_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if codec.is_empty() {
        return Err(Error::Verification(t!("domain.export.ffprobe_no_codec")));
    }
    let sample_rate = json_u64(stream.get("sample_rate")) as u32;
    let channels = json_u64(stream.get("channels")) as u32;
    let mut duration_secs = json_f64(stream.get("duration"));
    if duration_secs <= 0.0 {
        duration_secs = json_f64(fmt.and_then(|f| f.get("duration")));
    }
    let mut bitrate = json_u64(stream.get("bit_rate"));
    if bitrate == 0 {
        bitrate = json_u64(fmt.and_then(|f| f.get("bit_rate")));
    }

    let formats = fmt
        .and_then(|f| f.get("format_name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let container = match formats.split(',').next().unwrap_or("") {
        "mov" | "mp4" | "m4a" => "m4a",
        "mp3" => "mp3",
        "flac" => "flac",
        "ogg" => "ogg",
        "wav" => "wav",
        "dsf" => "dsf",
        "aac" => "aac",
        "matroska" => "mka",
        _ => {
            return Err(Error::Verification(t!(
                "domain.export.ffprobe_unknown_container"
            )));
        }
    }
    .to_owned();

    Ok(MediaProbeInfo {
        codec,
        container,
        sample_rate,
        channels,
        duration_secs,
        bitrate,
    })
}

/// 生成导出方案：在这里硬拦截假无损、静默降级、试听片段与未知编码。
pub fn build_export_plan(
    song: &Song,
    requested_q: Quality,
    probed: &MediaProbeInfo,
    cfg: &crate::config::AppConfig,
) -> Result<ExportPlan> {
    use crate::config::{ChannelMode, OutputFormat};

    let lossless = codec_is_lossless(&probed.codec).ok_or_else(|| {
        Error::Verification(tf!(
            "domain.export.unknown_codec",
            "codec" => probed.codec
        ))
    })?;

    // 1. 无损音质请求却拿到有损编码 -> 静默降级
    if requested_q.expects_lossless_hint() && !lossless {
        return Err(Error::QualityDowngrade(tf!(
            "domain.export.lossless_expected_but_lossy",
            "requested" => requested_q.as_param(),
            "codec" => probed.codec
        )));
    }

    // 2. 目标为 FLAC 时，源必须是无损（任何有损 -> FLAC 都拒绝）
    if cfg.format == OutputFormat::Flac && !lossless {
        return Err(Error::FakeLossless(tf!(
            "domain.export.lossy_to_flac_rejected",
            "codec" => probed.codec
        )));
    }

    // 3. 320 音质校验实际平均码率（避免 128 资源被标成 320 返回）
    if requested_q == Quality::K320
        && probed.codec == "mp3"
        && probed.bitrate > 0
        && probed.bitrate < 200_000
    {
        return Err(Error::QualityDowngrade(tf!(
            "domain.export.mp3_bitrate_downgrade",
            "kbps" => probed.bitrate / 1000
        )));
    }

    if cfg.strict && song.duration_ms == 0 {
        return Err(Error::Verification(t!(
            "domain.export.strict_requires_duration"
        )));
    }

    // 有参考时长时拒绝明显过短或无法探测时长的文件。
    if song.duration_ms > 0 {
        let expected_s = song.duration_ms as f64 / 1000.0;
        if !probed.duration_secs.is_finite()
            || probed.duration_secs <= 0.0
            || probed.duration_secs + 2.0 < expected_s * 0.80
        {
            return Err(Error::Verification(tf!(
                "domain.export.duration_too_short",
                "actual" => format!("{:.1}", probed.duration_secs),
                "expected" => format!("{:.1}", expected_s)
            )));
        }
    }

    let need_downmix = cfg.channels == ChannelMode::Stereo && probed.channels > 2;
    let mut warnings = Vec::new();
    if cfg.format == OutputFormat::Mp3 && probed.channels > 2 && !need_downmix {
        return Err(Error::Transcode(t!("domain.export.mp3_too_many_channels")));
    }

    let need_transcode = match cfg.format {
        OutputFormat::Mp3 => {
            if probed.codec == "mp3" && probed.container == "mp3" && !need_downmix {
                // 源就是 MP3 且无需下混 -> 直接保留原编码帧，lofty 重写标签，零音质损失
                false
            } else {
                if !lossless {
                    warnings.push(tf!(
                        "domain.export.reencode_to_mp3",
                        "codec" => probed.codec
                    ));
                } else if probed.container == "flac" {
                    warnings.push(t!("domain.export.flac_to_mp3"));
                }
                true
            }
        }
        OutputFormat::Flac => {
            // 上面已保证 lossless == true
            if need_downmix {
                warnings.push(tf!(
                    "domain.export.downmix_to_flac",
                    "channels" => probed.channels
                ));
                true
            } else if probed.codec == "flac" && probed.container == "flac" {
                false
            } else {
                warnings.push(tf!(
                    "domain.export.decode_to_flac",
                    "codec" => probed.codec,
                    "container" => probed.container
                ));
                true
            }
        }
        OutputFormat::Source => {
            if need_downmix {
                warnings.push(t!("domain.export.source_ignores_downmix"));
            }
            false
        }
    };
    let target_ext = match cfg.format {
        OutputFormat::Mp3 => "mp3".to_string(),
        OutputFormat::Flac => "flac".to_string(),
        OutputFormat::Source => probed.container.clone(),
    };

    if lossless && matches!(cfg.format, OutputFormat::Mp3) && need_transcode {
        // 上面已经加入 FLAC->MP3 提示（若有），补充比特率说明
        warnings.push(tf!(
            "domain.export.mp3_encode_params",
            "bitrate" => cfg.bitrate
        ));
    }

    Ok(ExportPlan {
        target_ext,
        need_transcode,
        channels_downmix: need_downmix && cfg.format != OutputFormat::Source,
        warnings,
    })
}

fn describe_actual_quality(p: &MediaProbeInfo) -> String {
    // 写入 AUDIO_QUALITY 标签与导出结果的标签固定使用规范文案，不随界面语言变化。
    let lang = crate::i18n::Language::Zh;
    let lossless = codec_is_lossless(&p.codec).unwrap_or(false);
    let br = if p.bitrate >= 1_000_000 {
        format!("{:.1}Mbps", p.bitrate as f64 / 1_000_000.0)
    } else if p.bitrate >= 1_000 {
        format!("{}kbps", p.bitrate / 1000)
    } else {
        crate::i18n::tr_lang_static(lang, "domain.export.unknown_bitrate").to_owned()
    };
    let kind = if lossless {
        crate::i18n::tr_lang_static(lang, "domain.export.kind_lossless")
    } else {
        crate::i18n::tr_lang_static(lang, "domain.export.kind_lossy")
    };
    format!(
        "{} {} / {} / {}Hz / {}ch ({})",
        p.codec.to_ascii_uppercase(),
        kind,
        br,
        p.sample_rate,
        p.channels,
        p.container.to_ascii_uppercase()
    )
}

fn quality_tag_for_filename(p: &MediaProbeInfo) -> String {
    if p.codec == "mp3" && p.bitrate >= 1000 {
        format!("MP3 {}k", p.bitrate / 1000)
    } else {
        p.codec.to_ascii_uppercase()
    }
}

/// 运行 ffmpeg 转码，支持取消即杀子进程（`kill_on_drop(true)` + `select!`）。
pub async fn transcode_file(
    src: &Path,
    dst: &Path,
    plan: &ExportPlan,
    cfg: &crate::config::AppConfig,
    cancel: &CancellationToken,
) -> Result<()> {
    use crate::config::OutputFormat;

    let mut cmd = tokio::process::Command::new(ffmpeg_bin());
    cmd.kill_on_drop(true)
        .arg("-y")
        .arg("-hide_banner")
        .arg("-nostdin")
        .arg("-loglevel")
        .arg("error")
        .arg("-i")
        .arg(src)
        .arg("-vn")
        .arg("-map")
        .arg("0:a:0")
        .arg("-map_metadata")
        .arg("-1");

    if plan.channels_downmix {
        cmd.arg("-ac").arg("2");
    }
    match cfg.format {
        OutputFormat::Mp3 => {
            cmd.arg("-c:a")
                .arg("libmp3lame")
                .arg("-b:a")
                .arg(&cfg.bitrate)
                .arg("-id3v2_version")
                .arg("3");
        }
        OutputFormat::Flac => {
            cmd.arg("-c:a").arg("flac");
        }
        OutputFormat::Source => {
            return Err(Error::Transcode(t!(
                "domain.export.source_transcode_unexpected"
            )));
        }
    }
    cmd.arg(dst)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());

    let child = cmd
        .spawn()
        .map_err(|e| Error::Transcode(tf!("domain.export.ffmpeg_spawn_failed", "error" => e)))?;

    let wait_fut = child.wait_with_output();
    tokio::pin!(wait_fut);
    let output = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(Error::Cancelled);
        }
        res = tokio::time::timeout(Duration::from_secs(15 * 60), &mut wait_fut) => {
            res.map_err(|_| Error::Transcode(t!("domain.export.ffmpeg_timeout")))?
                .map_err(|e| Error::Transcode(tf!("domain.export.ffmpeg_wait_failed", "error" => e)))?
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Transcode(tf!(
            "domain.export.ffmpeg_exit",
            "code" => format!("{:?}", output.status.code()),
            "stderr" => crate::error::truncate_chars(stderr.trim(), 500)
        )));
    }
    let meta = tokio::fs::metadata(dst)
        .await
        .map_err(|e| Error::io_path(dst, e))?;
    if meta.len() < 1024 {
        return Err(Error::Transcode(t!(
            "domain.export.ffmpeg_output_too_small"
        )));
    }
    Ok(())
}

pub fn sanitize_component(raw: &str, max_bytes: usize) -> String {
    const FORBIDDEN: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if FORBIDDEN.contains(&c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    while cleaned.contains("__") {
        cleaned = cleaned.replace("__", "_");
    }
    if cleaned.is_empty() {
        cleaned = "untitled".to_string();
    }
    let upper = cleaned.to_ascii_uppercase();
    let stem_upper = upper.split('.').next().unwrap_or(&upper);
    let is_reserved = matches!(stem_upper, "CON" | "PRN" | "AUX" | "NUL")
        || (stem_upper.len() == 4
            && (stem_upper.starts_with("COM") || stem_upper.starts_with("LPT"))
            && stem_upper[3..].chars().all(|c| ('1'..='9').contains(&c)));
    if is_reserved {
        cleaned = format!("_{cleaned}");
    }
    truncate_utf8_bytes(&cleaned, max_bytes)
}

pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[allow(clippy::too_many_arguments)]
pub fn build_target_path(
    base_dir: &Path,
    template: &str,
    song: &Song,
    track_no: Option<u32>,
    quality_tag: &str,
    target_ext: &str,
    overwrite: bool,
) -> Result<PathBuf> {
    let track_str = track_no
        .filter(|t| *t > 0)
        .map(|t| format!("{t:02}"))
        .unwrap_or_else(|| "00".to_string());
    let hash_short: String = song.hash.chars().take(8).collect();
    let artist = if song.artist.trim().is_empty() {
        t!("domain.export.unknown_artist")
    } else {
        song.artist.trim().to_string()
    };
    let album = if song.album.trim().is_empty() {
        t!("domain.export.unknown_album")
    } else {
        song.album.trim().to_string()
    };

    let values = [
        ("artist", artist.as_str()),
        ("album", album.as_str()),
        ("title", song.title.as_str()),
        ("track", &track_str),
        ("quality", quality_tag),
        ("hash", &hash_short),
    ];
    let mut relative = PathBuf::new();
    let mut segments = template
        .split('/')
        .filter(|segment| !segment.trim().is_empty())
        .peekable();
    while let Some(segment) = segments.next() {
        let mut remainder = segment;
        let mut expanded = String::new();
        while let Some((before, rest)) = remainder.split_once('{') {
            expanded.push_str(before);
            let Some((key, after)) = rest.split_once('}') else {
                expanded.push('{');
                remainder = rest;
                break;
            };
            if let Some((_, value)) = values.iter().find(|(name, _)| *name == key) {
                expanded.push_str(value);
            } else {
                expanded.push('{');
                expanded.push_str(key);
                expanded.push('}');
            }
            remainder = after;
        }
        expanded.push_str(remainder);
        relative.push(sanitize_component(
            &expanded,
            if segments.peek().is_none() { 205 } else { 110 },
        ));
    }
    if relative.as_os_str().is_empty() {
        relative.push("untitled");
    }
    relative.set_file_name(format!(
        "{}.{target_ext}",
        relative.file_name().unwrap_or_default().to_string_lossy()
    ));
    let target = base_dir.join(relative);
    if overwrite {
        return Ok(target);
    }
    available_targets(&target, &song.hash)
        .find(|path| !target_exists(path))
        .ok_or_else(|| Error::Verification(t!("domain.export.no_available_filename")))
}

fn target_exists(path: &Path) -> bool {
    // 仅避让音频文件（跨格式共用 stem 以保护 sidecar 归属），歌词/封面附件交由 persist_noclobber 保护
    ["mp3", "flac", "ogg", "m4a", "wav", "dsf", "aac", "mka"]
        .into_iter()
        .any(|ext| path.with_extension(ext).symlink_metadata().is_ok())
        || path.symlink_metadata().is_ok()
}

fn available_targets(target: &Path, hash: &str) -> impl Iterator<Item = PathBuf> {
    let target = target.to_owned();
    let short = sanitize_component(&hash.chars().take(8).collect::<String>(), 25);
    (0..=100).map(move |n| {
        let stem = target.file_stem().unwrap_or_default().to_string_lossy();
        let ext = target.extension().unwrap_or_default().to_string_lossy();
        match n {
            0 => target.clone(),
            1 => target.with_file_name(format!("{stem} ({short}).{ext}")),
            _ => target.with_file_name(format!("{stem} ({short}-{n}).{ext}")),
        }
    })
}

fn temporary_output(dir: &Path, ext: &str) -> Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".neiro-export-")
        .suffix(&format!(".{ext}"))
        .tempfile_in(dir)
        .map_err(|e| Error::io_path(dir, e))
}

fn write_sidecar(path: &Path, bytes: &[u8], overwrite: bool) -> Result<()> {
    use std::io::Write;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| Error::io_path(parent, e))?;
    let mut file = temporary_output(
        parent,
        path.extension().and_then(|v| v.to_str()).unwrap_or("tmp"),
    )?;
    file.write_all(bytes)
        .map_err(|e| Error::io_path(file.path(), e))?;
    let result = if overwrite {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    };
    result.map_err(|e| Error::io_path(path, e.error))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn finalize_export(
    tmp_download: tempfile::NamedTempFile,
    song: &Song,
    hash_used: &str,
    requested_q: Quality,
    source: MediaProbeInfo,
    plan: ExportPlan,
    cfg: &crate::config::AppConfig,
    meta_track: Option<u32>,
    lyrics: Option<ResolvedLyrics>,
    cover: Option<CoverData>,
    cancel: &CancellationToken,
    mut warnings: Vec<String>,
) -> Result<ExportOutcome> {
    // 先取得实测编码，再展开可能含有 {quality} 的目录模板。
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let encoded = if plan.need_transcode {
        let file = temporary_output(&cfg.output_dir, &plan.target_ext)?;
        transcode_file(tmp_download.path(), file.path(), &plan, cfg, cancel).await?;
        Some(file)
    } else {
        None
    };
    let (prepared, measured) = if let Some(file) = encoded.as_ref() {
        let probe = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            result = probe_audio(file.path()) => result?,
        };
        if probe.container != plan.target_ext || probe.codec != plan.target_ext {
            return Err(Error::Verification(tf!(
                "domain.export.transcode_mismatch",
                "expected" => plan.target_ext
            )));
        }
        if plan.channels_downmix && probe.channels != 2 {
            return Err(Error::Verification(t!(
                "domain.export.transcode_not_stereo"
            )));
        }
        (file.path().to_owned(), probe)
    } else {
        (tmp_download.path().to_owned(), source)
    };
    warnings.extend(plan.warnings);
    let target = build_target_path(
        &cfg.output_dir,
        &cfg.filename_template,
        song,
        meta_track,
        &quality_tag_for_filename(&measured),
        &plan.target_ext,
        true,
    )?;
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_owned();
    let actual_quality_label = describe_actual_quality(&measured);
    let meta = TagMetadata::from_song(song, hash_used, actual_quality_label.clone(), meta_track);
    let song_hash = song.hash.clone();
    let cfg = cfg.clone();
    let cancel = cancel.clone();

    tokio::task::spawn_blocking(move || {
        // 保持转码临时文件存活，直到提交副本写完。
        let _inputs = (encoded, tmp_download);
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        std::fs::create_dir_all(&dir).map_err(|e| Error::io_path(&dir, e))?;
        let mut staged = temporary_output(&dir, &plan.target_ext)?;
        std::fs::copy(&prepared, staged.path()).map_err(|e| Error::io_path(staged.path(), e))?;

        let lyric_text = lyrics
            .as_ref()
            .filter(|_| cfg.embed_lyrics)
            .map(|l| l.lrc.as_str())
            .filter(|text| !text.trim().is_empty());
        let cover_tag = cover.as_ref().filter(|_| cfg.embed_cover);
        let mut tags_written = false;
        if matches!(plan.target_ext.as_str(), "mp3" | "flac" | "ogg" | "m4a") {
            match write_tags(
                staged.path(),
                &plan.target_ext,
                &meta,
                lyric_text,
                cover_tag,
            ) {
                Ok(()) => tags_written = true,
                Err(e) => {
                    // 写入中途失败可能已改动 staged，回滚为未写标签的原始副本，保证音频帧无损
                    std::fs::copy(&prepared, staged.path())
                        .map_err(|copy_err| Error::io_path(staged.path(), copy_err))?;
                    warnings.push(tf!("domain.export.tags_write_failed", "error" => e));
                }
            }
        } else if lyric_text.is_some() || cover_tag.is_some() {
            warnings.push(tf!("domain.export.embedded_tags_unsupported", "ext" => plan.target_ext));
        }

        // Same-directory exports cooperate when choosing a shared sidecar basename.
        #[cfg(unix)]
        let _directory_lock = {
            let directory = std::fs::File::open(&dir).map_err(|e| Error::io_path(&dir, e))?;
            // Some shared Android filesystems do not support locking directories.
            directory.lock().ok().map(|()| directory)
        };
        let final_path = if cfg.overwrite {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            staged
                .persist(&target)
                .map_err(|e| Error::io_path(&target, e.error))?;
            target
        } else {
            let mut committed = None;
            for path in available_targets(&target, &song_hash) {
                if target_exists(&path) {
                    continue;
                }
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                match staged.persist_noclobber(&path) {
                    Ok(_) => {
                        committed = Some(path);
                        break;
                    }
                    Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                        staged = e.file
                    }
                    Err(e) => return Err(Error::io_path(&path, e.error)),
                }
            }
            committed
                .ok_or_else(|| Error::Verification(t!("domain.export.no_available_filename")))?
        };

        let mut lrc_path = None;
        let mut save = |ext: &str, bytes: &[u8]| {
            let path = final_path.with_extension(ext);
            match write_sidecar(&path, bytes, cfg.overwrite) {
                Ok(()) => Some(path),
                Err(e) => {
                    warnings.push(
                        tf!("domain.export.sidecar_write_failed", "ext" => ext, "error" => e),
                    );
                    None
                }
            }
        };
        if let Some(l) = &lyrics
            && cfg.write_lrc
        {
            lrc_path = save("lrc", l.lrc.as_bytes());
        }
        if let Some(c) = &cover
            && cfg.save_cover
        {
            save(c.extension(), &c.bytes);
        }
        if cfg.write_krc {
            match lyrics.as_ref().and_then(|l| l.raw_krc.as_deref()) {
                Some(text) => match crate::lyric::encode_krc(text) {
                    Ok(bytes) => {
                        save("krc", &bytes);
                    }
                    Err(e) => warnings.push(
                        tf!("domain.export.sidecar_write_failed", "ext" => "krc", "error" => e),
                    ),
                },
                None => warnings.push(t!("domain.export.krc_not_verified")),
            }
        }
        if cfg.overwrite {
            for (ext, generated) in [
                ("lrc", cfg.write_lrc && lyrics.is_some()),
                (
                    "krc",
                    cfg.write_krc && lyrics.as_ref().is_some_and(|l| l.raw_krc.is_some()),
                ),
                (
                    "jpg",
                    cfg.save_cover && cover.as_ref().is_some_and(|c| c.extension() == "jpg"),
                ),
                (
                    "png",
                    cfg.save_cover && cover.as_ref().is_some_and(|c| c.extension() == "png"),
                ),
            ] {
                if !generated && final_path.with_extension(ext).exists() {
                    warnings.push(tf!("domain.export.existing_sidecar_kept", "ext" => ext));
                }
            }
        }

        Ok(ExportOutcome {
            path: final_path,
            container: measured.container,
            codec: measured.codec,
            sample_rate: measured.sample_rate,
            channels: measured.channels,
            actual_quality_label,
            quality_param: requested_q.as_param().to_owned(),
            transcoded: plan.need_transcode,
            channels_downmixed: plan.channels_downmix,
            tags_written,
            lyrics_embedded: lyric_text.is_some() && tags_written,
            cover_embedded: cover_tag.is_some() && tags_written,
            lrc_path,
            warnings,
        })
    })
    .await
    .map_err(|e| Error::Verification(tf!("domain.export.finalize_task_failed", "error" => e)))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_detection_covers_main_containers() {
        assert_eq!(
            detect_container_magic(b"fLaC\0\0\0\0\0\0\0\0"),
            Some("flac")
        );
        assert_eq!(detect_container_magic(b"OggS\0\0\0\0\0\0\0\0"), Some("ogg"));
        assert_eq!(
            detect_container_magic(b"ID3\x03\0\0\0\0\0\0\0\0"),
            Some("mp3")
        );
        assert_eq!(detect_container_magic(b"\0\0\0\x18ftypM4A "), Some("m4a"));
        assert!(!looks_like_audio_magic(b"<html><body>404</body></html>"));
    }

    #[test]
    fn sanitize_truncates_utf8_and_reserved_names() {
        let long = "超".repeat(200);
        let s = sanitize_component(&long, 100);
        assert!(s.len() <= 100);
        assert_eq!(s.chars().count(), 33); // 33 * 3 = 99 字节，在字符边界截断
        assert_eq!(sanitize_component("CON", 100), "_CON");
        assert_eq!(sanitize_component("a/b:c*d?.mp3", 100), "a_b_c_d_.mp3");
    }

    #[test]
    fn filename_collision_never_clobbers_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let song = Song::from_search_value(&serde_json::json!({
            "FileHash": "ABCDEF123456", "SongName": "晴天", "SingerName": "周杰伦", "Duration": 269
        }))
        .unwrap();
        let p1 = build_target_path(
            dir.path(),
            "{artist} - {title} [{quality}]",
            &song,
            None,
            "320",
            "mp3",
            false,
        )
        .unwrap();
        std::fs::write(&p1, b"existing").unwrap();
        let p2 = build_target_path(
            dir.path(),
            "{artist} - {title} [{quality}]",
            &song,
            None,
            "320",
            "mp3",
            false,
        )
        .unwrap();
        assert_ne!(p1, p2);
        assert_eq!(std::fs::read(&p1).unwrap(), b"existing");
    }

    #[test]
    fn filename_collision_ignores_existing_sidecar_files() {
        let dir = tempfile::tempdir().unwrap();
        let song = Song::from_search_value(&serde_json::json!({
            "FileHash": "ABCDEF123456", "SongName": "晴天", "SingerName": "周杰伦", "Duration": 269
        }))
        .unwrap();
        std::fs::write(dir.path().join("晴天.lrc"), b"old lyric").unwrap();
        std::fs::write(dir.path().join("晴天.jpg"), b"old cover").unwrap();
        let p = build_target_path(dir.path(), "{title}", &song, None, "320", "mp3", false).unwrap();
        assert_eq!(
            p,
            dir.path().join("晴天.mp3"),
            "同名歌词/封面附件不应触发音频改名"
        );
    }

    #[test]
    fn filename_template_preserves_hierarchy_and_does_not_expand_injected_placeholders() {
        let song = Song::from_search_value(&serde_json::json!({
            "FileHash": "abcdef0123456789", "SongName": "{quality}", "SingerName": "Artist",
            "AlbumName": "Album"
        }))
        .unwrap();
        let path = build_target_path(
            Path::new("out"),
            "{artist}/{album}/{title} [{quality}]",
            &song,
            None,
            "MP3 320k",
            "mp3",
            true,
        )
        .unwrap();
        assert_eq!(path, Path::new("out/Artist/Album/{quality} [MP3 320k].mp3"));
    }

    #[tokio::test]
    async fn cancelled_submissions_leave_existing_output_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Track.mp3");
        std::fs::write(&target, b"existing").unwrap();
        let cfg = crate::config::AppConfig {
            output_dir: dir.path().to_owned(),
            filename_template: "{title}".into(),
            overwrite: true,
            ..Default::default()
        };
        let song = Song::from_search_value(&serde_json::json!({
            "FileHash": "abcdef0123456789", "SongName": "Track"
        }))
        .unwrap();
        let source = MediaProbeInfo {
            codec: "mp3".into(),
            container: "mp3".into(),
            sample_rate: 44100,
            channels: 2,
            duration_secs: 10.0,
            bitrate: 128_000,
        };
        let plan = build_export_plan(&song, Quality::K128, &source, &cfg).unwrap();
        let tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = finalize_export(
            tmp,
            &song,
            &song.hash,
            Quality::K128,
            source,
            plan,
            &cfg,
            None,
            None,
            None,
            &cancel,
            Vec::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, Error::Cancelled));
        assert_eq!(std::fs::read(target).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn fake_lossless_and_preview_duration_blocked() {
        let mut cfg = crate::config::AppConfig {
            format: crate::config::OutputFormat::Flac,
            ..crate::config::AppConfig::default()
        };
        let song = Song::from_search_value(&serde_json::json!({
            "FileHash": "ABC", "SongName": "晴天", "SingerName": "周杰伦", "Duration": 269
        }))
        .unwrap();
        let mp3_probe = MediaProbeInfo {
            codec: "mp3".into(),
            container: "mp3".into(),
            sample_rate: 44100,
            channels: 2,
            duration_secs: 269.0,
            bitrate: 128_000,
        };
        assert!(matches!(
            build_export_plan(&song, Quality::Flac, &mp3_probe, &cfg),
            Err(Error::FakeLossless(_)) | Err(Error::QualityDowngrade(_))
        ));
        cfg.format = crate::config::OutputFormat::Source;
        let short_probe = MediaProbeInfo {
            duration_secs: 60.0,
            ..mp3_probe
        };
        assert!(matches!(
            build_export_plan(&song, Quality::K128, &short_probe, &cfg),
            Err(Error::Verification(_))
        ));
    }
}
