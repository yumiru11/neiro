//! 封面图片校验/格式归一化、封面拉取与音频标签写入（`lofty`）。
//!
//! - 在读取到的原有标签基础上增量更新：只覆盖非空的歌名/歌手/专辑/年份/曲目号/歌词/封面，
//!   保留流派、ISRC 等未显式传入的原有标签；未提供新封面或歌词时不删除原内嵌封面/歌词；
//! - MP3 写 ID3v2.3（`TIT2/TPE1/TALB/TDRC/TRCK`、`APIC`、`USLT` 及 `KUGOU_HASH`/`AUDIO_QUALITY` `TXXX`）；
//! - FLAC/OGG 写 Vorbis Comment（含 Picture block），M4A 写 MP4 Ilst（`©nam/©ART/©alb/©day/©lyr/covr`）；
//! - 封面/歌词/标签失败属于**非致命告警**：音频文件保留，绝不因为标签问题抹掉已下载音频。

use crate::api::KugouClient;
use crate::error::{Error, Result};
use crate::model::Song;
use crate::{t, tf};
use image::ImageFormat;
use lofty::TextEncoding;
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::id3::v2::{
    Frame, FrameId, Id3v2Tag, TextInformationFrame, TimestampFrame, UnsynchronizedTextFrame,
};
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst};
use lofty::ogg::OggPictureStorage;
use lofty::ogg::tag::VorbisComments;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::items::Timestamp;
use lofty::tag::{Accessor, TagExt, TagType};
use std::borrow::Cow;
use std::io::Cursor;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct CoverData {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
}

impl CoverData {
    pub fn extension(&self) -> &'static str {
        if self.mime == "image/png" {
            "png"
        } else {
            "jpg"
        }
    }

    pub fn to_lofty_picture(&self) -> Picture {
        let mt = if self.mime == "image/png" {
            MimeType::Png
        } else {
            MimeType::Jpeg
        };
        Picture::unchecked(self.bytes.clone())
            .pic_type(PictureType::CoverFront)
            .mime_type(mt)
            .description("Cover")
            .build()
    }
}

/// 校验图片内容并归一化为 JPEG/PNG（WebP 等转为 PNG 以便所有标签器/播放器识别）。
pub fn validate_cover(raw: &[u8]) -> Result<CoverData> {
    if raw.len() > 12 * 1024 * 1024 {
        return Err(Error::Tag(t!("domain.metadata.cover_too_large")));
    }
    let reader = || {
        image::ImageReader::new(Cursor::new(raw))
            .with_guessed_format()
            .map_err(|e| Error::Tag(tf!("domain.metadata.cover_format_unrecognized", "error" => e)))
    };
    let format = reader()?.format();
    let (width, height) = reader()?.into_dimensions().map_err(|e| {
        Error::Tag(tf!("domain.metadata.cover_dimensions_unreadable", "error" => e))
    })?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 4_000_000 {
        return Err(Error::Tag(
            tf!("domain.metadata.cover_dimensions_unsupported", "width" => width, "height" => height),
        ));
    }
    let mut decoder = reader()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    decoder.limits(limits);
    let decoded = decoder
        .decode()
        .map_err(|e| Error::Tag(tf!("domain.metadata.cover_decode_failed", "error" => e)))?;
    let (bytes, mime) = match format {
        Some(ImageFormat::Jpeg) => (raw.to_vec(), "image/jpeg"),
        Some(ImageFormat::Png) => (raw.to_vec(), "image/png"),
        _ => {
            let mut output = Cursor::new(Vec::new());
            decoded
                .write_to(&mut output, ImageFormat::Png)
                .map_err(|e| {
                    Error::Tag(tf!("domain.metadata.cover_png_convert_failed", "error" => e))
                })?;
            (output.into_inner(), "image/png")
        }
    };
    Ok(CoverData {
        bytes,
        mime,
        width,
        height,
    })
}

pub fn expand_cover_template(url: &str) -> Vec<String> {
    let expand = |base: &str| -> Vec<String> {
        if base.contains("{size}") {
            ["400", "240", "500"]
                .iter()
                .map(|s| base.replace("{size}", s))
                .collect()
        } else {
            vec![base.to_string()]
        }
    };
    // 优先保留原始 URL（兼容纯 HTTP 镜像、回环地址与本地反代），HTTPS 升级地址作为后备候选。
    let mut out = expand(url);
    if let Some(rest) = url.strip_prefix("http://") {
        for u in expand(&format!("https://{rest}")) {
            if !out.contains(&u) {
                out.push(u);
            }
        }
    }
    out
}

/// 按封面 hint -> 独立封面接口 -> 大图尺寸依次尝试下载并校验。
pub async fn fetch_cover_best(client: &KugouClient, song: &Song) -> Result<CoverData> {
    const MAX_DOWNLOADS_PER_PHASE: usize = 6;
    // seen 只用于跨阶段去重避免重复请求同一 URL；每阶段下载次数预算独立计算。
    let mut seen = std::collections::HashSet::new();
    let mut last_error = None;
    let hinted_urls = song
        .cover_url
        .as_deref()
        .map(expand_cover_template)
        .unwrap_or_default();
    for phase in 0..2 {
        let urls = if phase == 0 {
            hinted_urls.clone()
        } else {
            match client
                .cover_image_urls(&song.hash, song.album_id, song.album_audio_id)
                .await
            {
                Ok(urls) => urls.iter().flat_map(|u| expand_cover_template(u)).collect(),
                Err(e) => {
                    last_error = Some(e);
                    break;
                }
            }
        };
        let mut attempts = 0usize;
        for url in urls {
            if attempts >= MAX_DOWNLOADS_PER_PHASE {
                break;
            }
            if !seen.insert(url.clone()) {
                continue;
            }
            attempts += 1;
            let bytes = match client.download_cover_bytes(&url).await {
                Ok(bytes) => bytes,
                Err(e) => {
                    last_error = Some(e);
                    continue;
                }
            };
            match tokio::task::spawn_blocking(move || validate_cover(&bytes)).await {
                Ok(Ok(cover)) => return Ok(cover),
                Ok(Err(e)) => last_error = Some(e),
                Err(_) => return Err(Error::Tag(t!("domain.metadata.cover_task_failed"))),
            }
        }
    }
    Err(last_error.unwrap_or_else(|| Error::Tag(t!("domain.metadata.no_cover_url"))))
}

#[derive(Debug, Clone)]
pub struct TagMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<String>,
    pub track: Option<u32>,
    pub hash: String,
    pub quality_label: String,
}

impl TagMetadata {
    pub fn from_song(
        song: &Song,
        hash_used: &str,
        quality_label: String,
        track: Option<u32>,
    ) -> Self {
        Self {
            title: song.title.clone(),
            artist: song.artist.clone(),
            album: song.album.clone(),
            year: None,
            track,
            hash: hash_used.to_string(),
            quality_label,
        }
    }
}

fn id3_text<'a>(id: &'static str, value: &str) -> Frame<'a> {
    Frame::Text(TextInformationFrame::new(
        FrameId::Valid(Cow::Borrowed(id)),
        TextEncoding::UTF8,
        value.to_string(),
    ))
}

pub fn write_tags(
    path: &Path,
    ext: &str,
    meta: &TagMetadata,
    lyric: Option<&str>,
    cover: Option<&CoverData>,
) -> Result<()> {
    let ext = ext.to_ascii_lowercase();
    if !matches!(ext.as_str(), "mp3" | "flac" | "ogg" | "m4a") {
        return Err(Error::Tag(tf!(
            "domain.metadata.container_unsupported",
            "ext" => ext
        )));
    }
    let tagged = lofty::read_from_path(path)
        .map_err(|e| Error::Tag(tf!("domain.metadata.read_tags_failed", "error" => e)))?;
    let lyric = lyric.filter(|s| !s.trim().is_empty());
    let year = meta
        .year
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let track = meta.track.filter(|t| *t > 0);

    match ext.as_str() {
        "mp3" => {
            let mut tag = tagged
                .tag(TagType::Id3v2)
                .cloned()
                .map(Id3v2Tag::from)
                .unwrap_or_else(Id3v2Tag::new);
            for (id, value) in [
                ("TIT2", meta.title.as_str()),
                ("TPE1", meta.artist.as_str()),
                ("TALB", meta.album.as_str()),
            ] {
                if !value.is_empty() {
                    drop(tag.remove(&FrameId::Valid(Cow::Borrowed(id))));
                    tag.insert(id3_text(id, value));
                }
            }
            if let Some(y) = year
                && let Ok(ts) = y.parse::<Timestamp>()
            {
                // ID3v2.3 写出时 lofty 只接受 TimestampFrame 形式的 TDRC（拆分为 TYER/TDAT/TIME），
                // 普通 Text 形式的 TDRC 会被直接丢弃；同时清理旧 TDAT/TIME 防止拼回旧月日。
                for id in ["TDRC", "TDAT", "TIME"] {
                    drop(tag.remove(&FrameId::Valid(Cow::Borrowed(id))));
                }
                tag.insert(Frame::Timestamp(TimestampFrame::new(
                    FrameId::Valid(Cow::Borrowed("TDRC")),
                    TextEncoding::UTF8,
                    ts,
                )));
            }
            if let Some(tr) = track {
                drop(tag.remove(&FrameId::Valid(Cow::Borrowed("TRCK"))));
                tag.insert(id3_text("TRCK", &tr.to_string()));
            }
            for (desc, value) in [
                ("KUGOU_HASH", meta.hash.as_str()),
                ("AUDIO_QUALITY", meta.quality_label.as_str()),
            ] {
                if !value.is_empty() {
                    while tag.remove_user_text(desc).is_some() {}
                    tag.insert_user_text(desc.to_string(), value.to_string());
                }
            }
            if let Some(lrc) = lyric {
                drop(tag.remove(&FrameId::Valid(Cow::Borrowed("USLT"))));
                tag.insert(Frame::UnsynchronizedText(UnsynchronizedTextFrame::new(
                    TextEncoding::UTF8,
                    *b"chi",
                    "",
                    lrc.to_string(),
                )));
            }
            if let Some(c) = cover {
                tag.remove_picture_type(PictureType::CoverFront);
                tag.insert_picture(c.to_lofty_picture());
            }
            tag.save_to_path(path, WriteOptions::new().use_id3v23(true))
                .map_err(|e| {
                    Error::Tag(tf!("domain.metadata.write_mp3_tags_failed", "error" => e))
                })?;
        }
        "flac" | "ogg" => {
            let mut vc = tagged
                .tag(TagType::VorbisComments)
                .cloned()
                .map(VorbisComments::from)
                .unwrap_or_default();
            if !meta.title.is_empty() {
                vc.insert("TITLE".into(), meta.title.clone());
            }
            if !meta.artist.is_empty() {
                vc.insert("ARTIST".into(), meta.artist.clone());
            }
            if !meta.album.is_empty() {
                vc.insert("ALBUM".into(), meta.album.clone());
            }
            if let Some(y) = year {
                vc.insert("DATE".into(), y.to_string());
            }
            if let Some(tr) = track {
                vc.insert("TRACKNUMBER".into(), tr.to_string());
            }
            if !meta.hash.is_empty() {
                vc.insert("KUGOU_HASH".into(), meta.hash.clone());
            }
            if !meta.quality_label.is_empty() {
                vc.insert("AUDIO_QUALITY".into(), meta.quality_label.clone());
            }
            if let Some(lrc) = lyric {
                vc.insert("LYRICS".into(), lrc.to_string());
            }
            if let Some(c) = cover {
                vc.remove_picture_type(PictureType::CoverFront);
                vc.insert_picture(c.to_lofty_picture(), None).map_err(|e| {
                    Error::Tag(tf!("domain.metadata.vorbis_picture_failed", "error" => e))
                })?;
            }
            vc.save_to_path(path, WriteOptions::new()).map_err(|e| {
                Error::Tag(tf!("domain.metadata.write_vorbis_tags_failed", "error" => e))
            })?;
        }
        "m4a" => {
            let mut ilst = tagged
                .tag(TagType::Mp4Ilst)
                .cloned()
                .map(Ilst::from)
                .unwrap_or_else(Ilst::new);
            if !meta.title.is_empty() {
                ilst.set_title(meta.title.clone());
            }
            if !meta.artist.is_empty() {
                ilst.set_artist(meta.artist.clone());
            }
            if !meta.album.is_empty() {
                ilst.set_album(meta.album.clone());
            }
            if let Some(y) = year {
                ilst.replace_atom(Atom::new(
                    AtomIdent::Fourcc(*b"\xa9day"),
                    AtomData::UTF8(y.to_string()),
                ));
            }
            if let Some(tr) = track {
                ilst.set_track(tr);
            }
            for (name, value) in [
                ("KUGOU_HASH", meta.hash.as_str()),
                ("AUDIO_QUALITY", meta.quality_label.as_str()),
            ] {
                if !value.is_empty() {
                    ilst.replace_atom(Atom::new(
                        AtomIdent::Freeform {
                            mean: Cow::Borrowed("com.apple.iTunes"),
                            name: Cow::Borrowed(name),
                        },
                        AtomData::UTF8(value.to_string()),
                    ));
                }
            }
            if let Some(lrc) = lyric {
                ilst.replace_atom(Atom::new(
                    AtomIdent::Fourcc(*b"\xa9lyr"),
                    AtomData::UTF8(lrc.to_string()),
                ));
            }
            if let Some(c) = cover {
                ilst.remove_pictures();
                ilst.insert_picture(c.to_lofty_picture());
            }
            ilst.save_to_path(path, WriteOptions::new()).map_err(|e| {
                Error::Tag(tf!("domain.metadata.write_m4a_tags_failed", "error" => e))
            })?;
        }
        _ => unreachable!("unsupported extension checked above"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_template_keeps_original_http_and_appends_https() {
        let urls = expand_cover_template("http://127.0.0.1:8080/{size}.jpg");
        assert_eq!(urls[0], "http://127.0.0.1:8080/400.jpg");
        assert!(urls.contains(&"https://127.0.0.1:8080/240.jpg".to_string()));
        let single = expand_cover_template("https://imge.kugou.com/a.jpg");
        assert_eq!(single, vec!["https://imge.kugou.com/a.jpg".to_string()]);
    }
}
