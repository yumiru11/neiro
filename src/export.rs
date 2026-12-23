//! 音频校验（magic + ffprobe）、防假无损与防试听导出规则、ffmpeg 转码与原子落盘。

use crate::error::{Error, Result};
use crate::metadata::{CoverData, TagMetadata, write_tags};
use crate::model::{ExportOutcome, MediaProbeInfo, ResolvedLyrics, Song};
use crate::quality::Quality;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct ExportPlan {
    pub target_ext: String,
    pub need_transcode: bool,
    pub channels_downmix: bool,
    pub actual_quality_label: String,
    pub filename_quality_tag: String,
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
        .arg("stream=codec_name,sample_rate,channels,duration,bit_rate:format=duration,bit_rate")
        .arg("-of")
        .arg("json")
        .arg(path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| Error::Verification("ffprobe 校验超时（30s）".into()))?
        .map_err(|e| {
            Error::Verification(format!(
                "无法执行 ffprobe（请确认已安装 ffmpeg/ffprobe 或在 PATH 中）：{e}"
            ))
        })?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Verification(format!(
            "ffprobe 无法解析该文件（可能不是有效音频或加密文件）：{}",
            crate::error::truncate_chars(err.trim(), 240)
        )));
    }
    let val: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| Error::Verification(format!("ffprobe JSON 解析失败：{e}")))?;
    let stream = val
        .get("streams")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| Error::Verification("ffprobe 未找到音轨流（streams 为空）".into()))?;
    let fmt = val.get("format");
    let codec = stream
        .get("codec_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if codec.is_empty() {
        return Err(Error::Verification("ffprobe 未返回 codec_name".into()));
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

    let mut head = [0u8; 16];
    use tokio::io::AsyncReadExt;
    let magic_container = match tokio::fs::File::open(path).await {
        Ok(mut f) => match f.read(&mut head).await {
            Ok(n) => detect_container_magic(&head[..n]),
            Err(_) => None,
        },
        Err(_) => None,
    };
    let container = magic_container.map(str::to_string).unwrap_or_else(|| {
        match codec.as_str() {
            "flac" => "flac",
            "mp3" => "mp3",
            "vorbis" | "opus" => "ogg",
            "aac" | "alac" => "m4a",
            "wavpack" => "wav",
            c if c.starts_with("pcm_") => "wav",
            c if c.starts_with("dsd_") => "dsf",
            _ => "bin",
        }
        .to_string()
    });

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
        Error::Verification(format!(
            "未知编码 `{}`，无法确认是否为无损，已拒绝导出",
            probed.codec
        ))
    })?;

    // 1. 无损音质请求却拿到有损编码 -> 静默降级
    if requested_q.expects_lossless_hint() && !lossless {
        return Err(Error::QualityDowngrade(format!(
            "请求音质 `{}` 应为无损，但下载文件实际编码为 {}（有损），疑似上游静默降级，已拒绝冒充无损导出",
            requested_q.as_param(),
            probed.codec
        )));
    }

    // 2. 目标为 FLAC 时，源必须是无损（任何有损 -> FLAC 都拒绝）
    if cfg.format == OutputFormat::Flac && !lossless {
        return Err(Error::FakeLossless(format!(
            "源文件编码为 {}（有损），目标格式要求 FLAC。禁止有损转 FLAC；请改用 --format mp3 或选择无损音质",
            probed.codec
        )));
    }

    // 3. 320 音质校验实际平均码率（避免 128 资源被标成 320 返回）
    if requested_q == Quality::K320
        && probed.codec == "mp3"
        && probed.bitrate > 0
        && probed.bitrate < 200_000
    {
        return Err(Error::QualityDowngrade(format!(
            "请求 320kbps MP3，但 ffprobe 实测码率约 {}kbps，疑似降级到 128kbps 资源",
            probed.bitrate / 1000
        )));
    }

    // 4. 时长完整性校验：长歌曲如果只有约 60 秒，必然是试听片段
    if song.duration_ms >= 90_000 && probed.duration_secs > 0.0 {
        let expected_s = song.duration_ms as f64 / 1000.0;
        if probed.duration_secs < expected_s * 0.80 {
            return Err(Error::Verification(format!(
                "文件实测时长 {:.1}s 远短于曲目预期 {:.1}s，疑似试听片段/残缺音频，已拒绝导出",
                probed.duration_secs, expected_s
            )));
        }
    }

    let need_downmix = cfg.channels == ChannelMode::Stereo && probed.channels > 2;
    let mut warnings = Vec::new();
    let actual_quality_label = describe_actual_quality(probed);
    let filename_quality_tag = quality_tag_for_filename(requested_q, lossless, probed);

    let need_transcode = match cfg.format {
        OutputFormat::Mp3 => {
            if probed.codec == "mp3" && !need_downmix {
                // 源就是 MP3 且无需下混 -> 直接保留原编码帧，lofty 重写标签，零音质损失
                false
            } else {
                if !lossless {
                    warnings.push(format!(
                        "源编码为 {}（非 MP3 有损源），导出 MP3 需进行有损二次编码；已尽量优先选择 MP3 原 hash 避免此情况",
                        probed.codec
                    ));
                } else if probed.container == "flac" {
                    warnings.push("源为无损 FLAC，已按设置转码为 MP3（有损压缩）".into());
                }
                true
            }
        }
        OutputFormat::Flac => {
            // 上面已保证 lossless == true
            if need_downmix {
                warnings.push(format!(
                    "已将 {} 声道无损源下混为 2.0 立体声 FLAC（无损容器内混音）",
                    probed.channels
                ));
                true
            } else if probed.codec == "flac" {
                false
            } else {
                warnings.push(format!(
                    "源为无损编码 {}（容器 {}），已通过 PCM 域无损转换为 FLAC",
                    probed.codec, probed.container
                ));
                true
            }
        }
        OutputFormat::Source => {
            if need_downmix {
                warnings.push("format=source 保持原始编码不变，忽略声道下混设置".into());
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
        warnings.push(format!(
            "MP3 目标编码参数：libmp3lame -b:a {}（标签 AUDIO_QUALITY 如实标注 MP3 编码，不冒充无损）",
            cfg.bitrate
        ));
    }

    Ok(ExportPlan {
        target_ext,
        need_transcode,
        channels_downmix: need_downmix && cfg.format != OutputFormat::Source,
        actual_quality_label,
        filename_quality_tag,
        warnings,
    })
}

fn describe_actual_quality(p: &MediaProbeInfo) -> String {
    let lossless = codec_is_lossless(&p.codec).unwrap_or(false);
    let br = if p.bitrate >= 1_000_000 {
        format!("{:.1}Mbps", p.bitrate as f64 / 1_000_000.0)
    } else if p.bitrate >= 1_000 {
        format!("{}kbps", p.bitrate / 1000)
    } else {
        "未知码率".to_string()
    };
    let kind = if lossless { "无损" } else { "有损" };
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

fn quality_tag_for_filename(requested_q: Quality, lossless: bool, p: &MediaProbeInfo) -> String {
    // 文件名标签如实反映最终编码类别，避免有损 MP3 文件名里写着 FLAC
    if lossless {
        if p.codec == "flac" {
            match requested_q {
                Quality::Flac => "FLAC".to_string(),
                _ => format!("FLAC-{}", requested_q.short_label()),
            }
        } else {
            format!("无损{}", requested_q.short_label())
        }
    } else {
        match p.codec.as_str() {
            "mp3" => {
                if requested_q == Quality::K128 || requested_q == Quality::K320 {
                    requested_q.as_param().to_string()
                } else {
                    format!("MP3({})", requested_q.short_label())
                }
            }
            "vorbis" | "opus" => format!("OGG({})", requested_q.short_label()),
            other => format!(
                "{}({})",
                other.to_ascii_uppercase(),
                requested_q.short_label()
            ),
        }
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
            return Err(Error::Transcode("Source 模式不应调用 ffmpeg 转码".into()));
        }
    }
    cmd.arg(dst)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());

    let child = cmd
        .spawn()
        .map_err(|e| Error::Transcode(format!("无法启动 ffmpeg（请确认已安装 ffmpeg）：{e}")))?;

    let wait_fut = child.wait_with_output();
    tokio::pin!(wait_fut);
    let output = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(Error::Cancelled);
        }
        res = tokio::time::timeout(Duration::from_secs(15 * 60), &mut wait_fut) => {
            res.map_err(|_| Error::Transcode("ffmpeg 转码超时（15 分钟）".into()))?
                .map_err(|e| Error::Transcode(format!("等待 ffmpeg 结束失败：{e}")))?
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Transcode(format!(
            "ffmpeg 退出码 {:?}：{}",
            output.status.code(),
            crate::error::truncate_chars(stderr.trim(), 500)
        )));
    }
    let meta = tokio::fs::metadata(dst)
        .await
        .map_err(|e| Error::io_path(dst, e))?;
    if meta.len() < 1024 {
        return Err(Error::Transcode("ffmpeg 输出文件异常过小".into()));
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
) -> PathBuf {
    let track_str = track_no
        .filter(|t| *t > 0)
        .map(|t| format!("{t:02}"))
        .unwrap_or_else(|| "00".to_string());
    let hash_short: String = song.hash.chars().take(8).collect();
    let artist = if song.artist.trim().is_empty() {
        "未知歌手"
    } else {
        song.artist.trim()
    };
    let album = if song.album.trim().is_empty() {
        "未知专辑"
    } else {
        song.album.trim()
    };

    let mut rel_segments = Vec::new();
    for seg in template.split('/') {
        if seg.trim().is_empty() {
            continue;
        }
        let expanded = seg
            .replace("{artist}", artist)
            .replace("{album}", album)
            .replace("{title}", &song.title)
            .replace("{track}", &track_str)
            .replace("{quality}", quality_tag)
            .replace("{hash}", &hash_short);
        let clean = sanitize_component(&expanded, 110);
        rel_segments.push(clean);
    }
    if rel_segments.is_empty() {
        rel_segments.push("untitled".to_string());
    }

    // 最后一段文件名主体做 240 字节预算截断，避免 CJK 标题触发 ENAMETOOLONG
    let last_idx = rel_segments.len() - 1;
    rel_segments[last_idx] = truncate_utf8_bytes(&rel_segments[last_idx], 220);

    let mut candidate = base_dir.join(rel_segments.join("/"));
    let stem_base = candidate
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "untitled".into());
    if !overwrite {
        let mut probe = base_dir.join(format!("{stem_base}.{target_ext}"));
        if probe.exists() {
            let suffixed = format!("{stem_base} ({hash_short})");
            probe = base_dir.join(format!("{suffixed}.{target_ext}"));
            let mut n = 1;
            while probe.exists() && n < 100 {
                probe = base_dir.join(format!("{suffixed}-{n}.{target_ext}"));
                n += 1;
            }
        }
        candidate = probe;
    } else {
        candidate = base_dir.join(format!("{stem_base}.{target_ext}"));
    }
    candidate
}

/// 原子写辅助文件（同名 `.lrc` / `.krc` / 封面图）：同目录短临时文件 + rename。
pub fn write_atomic_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io_path(parent, e))?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(
        ".neiro-sidecar-{}-{}.tmp",
        std::process::id(),
        rand::RngCore::next_u32(&mut rand::rngs::OsRng)
    ));
    std::fs::write(&tmp, bytes).map_err(|e| Error::io_path(&tmp, e))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        Error::io_path(path, e)
    })
}

/// 导出收尾：转码（可选）-> 原子移动到目标路径 -> 写标签（非致命）-> 写同名 .lrc/.krc/封面。
#[allow(clippy::too_many_arguments)]
pub async fn finalize_export(
    tmp_download: &Path,
    final_path: &Path,
    song: &Song,
    hash_used: &str,
    requested_q: Quality,
    plan: &ExportPlan,
    cfg: &crate::config::AppConfig,
    meta_track: Option<u32>,
    lyrics: Option<&ResolvedLyrics>,
    cover: Option<&CoverData>,
    cancel: &CancellationToken,
    mut extra_warnings: Vec<String>,
) -> Result<ExportOutcome> {
    use std::fs;

    if let Some(parent) = final_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| Error::io_path(parent, e))?;
    }

    let mut all_warnings = plan.warnings.clone();
    all_warnings.append(&mut extra_warnings);
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }

    if plan.need_transcode {
        let parent = final_path.parent().unwrap_or_else(|| Path::new("."));
        let trans_tmp = parent.join(format!(
            ".neiro-ff-{}-{}.{}",
            std::process::id(),
            rand::RngCore::next_u32(&mut rand::rngs::OsRng),
            plan.target_ext
        ));
        struct CleanupOnDrop(PathBuf);
        impl Drop for CleanupOnDrop {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let _guard = CleanupOnDrop(trans_tmp.clone());
        // 转码失败时只清理临时转码文件（由 CleanupOnDrop 负责），绝不删除同名既有文件：
        // 若用户开启 overwrite，目标路径原有的好文件必须保持原样直到新文件成功 rename。
        transcode_file(tmp_download, &trans_tmp, plan, cfg, cancel).await?;
        fs::rename(&trans_tmp, final_path).map_err(|e| Error::io_path(final_path, e))?;
    } else {
        fs::rename(tmp_download, final_path).map_err(|e| Error::io_path(final_path, e))?;
    }

    // 最终文件再 probe 一次，确保 outcome 反映真实导出文件编码/采样率/声道
    let final_probe = probe_audio(final_path).await.unwrap_or_else(|e| {
        all_warnings.push(format!("导出后 ffprobe 复核失败：{e}"));
        crate::model::MediaProbeInfo {
            codec: if plan.target_ext == "flac" {
                "flac"
            } else {
                "mp3"
            }
            .into(),
            container: plan.target_ext.clone(),
            sample_rate: 0,
            channels: 0,
            duration_secs: 0.0,
            bitrate: 0,
        }
    });

    // 转码后再复核一次目标容器与编码一致性（严防假无损漏网）
    if plan.target_ext == "flac" && final_probe.codec != "flac" {
        let _ = fs::remove_file(final_path);
        return Err(Error::FakeLossless(format!(
            "导出后复核发现目标扩展名为 .flac 但编码为 {}，已删除错误文件",
            final_probe.codec
        )));
    }

    let meta = TagMetadata::from_song(
        song,
        hash_used,
        describe_actual_quality(&final_probe),
        meta_track,
    );

    let lyric_text = if cfg.embed_lyrics {
        lyrics.map(|l| l.lrc.as_str())
    } else {
        None
    };
    let cover_for_tag = if cfg.embed_cover { cover } else { None };

    let mut tags_written = false;
    if plan.target_ext != "bin" {
        match write_tags(
            final_path,
            &plan.target_ext,
            &meta,
            lyric_text,
            cover_for_tag,
        ) {
            Ok(()) => tags_written = true,
            Err(e) => all_warnings.push(format!("{e}（音频文件已保留）")),
        }
    }

    let lyrics_embedded = lyric_text.is_some() && tags_written;
    let cover_embedded = cover_for_tag.is_some() && tags_written;

    let mut lrc_path = None;
    if let Some(l) = lyrics {
        if cfg.write_lrc {
            let lp = final_path.with_extension("lrc");
            match write_atomic_file(&lp, l.lrc.as_bytes()) {
                Ok(()) => lrc_path = Some(lp),
                Err(e) => all_warnings.push(format!("写入外挂 .lrc 失败：{e}")),
            }
        }
        if cfg.write_krc
            && let Some(krc) = l.raw_krc.as_deref()
        {
            match crate::lyric::encode_krc(krc) {
                Ok(bytes) => {
                    let kp = final_path.with_extension("krc");
                    if let Err(e) = write_atomic_file(&kp, &bytes) {
                        all_warnings.push(format!("写入外挂 .krc 失败：{e}"));
                    }
                }
                Err(e) => all_warnings.push(format!("编码 .krc 失败：{e}")),
            }
        }
    }
    if cfg.save_cover
        && let Some(c) = cover
    {
        let cp = final_path.with_extension(c.extension());
        if let Err(e) = write_atomic_file(&cp, &c.bytes) {
            all_warnings.push(format!("保存封面图片失败：{e}"));
        }
    }

    let actual_quality_label = describe_actual_quality(&final_probe);
    Ok(ExportOutcome {
        path: final_path.to_path_buf(),
        container: final_probe.container,
        codec: final_probe.codec,
        sample_rate: final_probe.sample_rate,
        channels: final_probe.channels,
        actual_quality_label,
        quality_param: requested_q.as_param().to_string(),
        transcoded: plan.need_transcode,
        channels_downmixed: plan.channels_downmix,
        tags_written,
        lyrics_embedded,
        cover_embedded,
        lrc_path,
        warnings: all_warnings,
    })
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
        );
        std::fs::write(&p1, b"existing").unwrap();
        let p2 = build_target_path(
            dir.path(),
            "{artist} - {title} [{quality}]",
            &song,
            None,
            "320",
            "mp3",
            false,
        );
        assert_ne!(p1, p2);
        assert_eq!(std::fs::read(&p1).unwrap(), b"existing");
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
