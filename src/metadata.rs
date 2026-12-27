//! 封面图片校验/格式归一化、封面拉取与音频标签写入（`lofty`）。
//!
//! - MP3 写 ID3v2.3：`TIT2/TPE1/TALB/TDRC/TRCK`、`APIC` 封面、`USLT` 歌词、
//!   自定义 `TXXX`（`KUGOU_HASH`、`AUDIO_QUALITY`），写入时使用 `remove_others(true)` 清理旧冲突标签；
//! - FLAC/OGG 写 Vorbis Comment：`TITLE/ARTIST/ALBUM/DATE/TRACKNUMBER/LYRICS/KUGOU_HASH/AUDIO_QUALITY`
//!   与标准 Picture block（type=3 front cover）；
//! - 封面/歌词/标签失败属于**非致命告警**：音频文件保留，绝不因为标签问题抹掉已下载音频。

use crate::api::KugouClient;
use crate::error::{Error, Result};
use crate::model::Song;
use image::ImageFormat;
use lofty::TextEncoding;
use lofty::config::WriteOptions;
use lofty::id3::v2::{
    ExtendedTextFrame, Frame, FrameId, Id3v2Tag, TextInformationFrame, UnsynchronizedTextFrame,
};
use lofty::ogg::OggPictureStorage;
use lofty::ogg::tag::VorbisComments;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::TagExt;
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
        return Err(Error::Tag("封面超过 12 MiB".into()));
    }
    let reader = || {
        image::ImageReader::new(Cursor::new(raw))
            .with_guessed_format()
            .map_err(|e| Error::Tag(format!("无法识别封面格式：{e}")))
    };
    let format = reader()?.format();
    let (width, height) = reader()?
        .into_dimensions()
        .map_err(|e| Error::Tag(format!("无法读取封面尺寸：{e}")))?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 4_000_000 {
        return Err(Error::Tag(format!("封面尺寸不受支持：{width}×{height}")));
    }
    let mut decoder = reader()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    decoder.limits(limits);
    let decoded = decoder
        .decode()
        .map_err(|e| Error::Tag(format!("封面解码失败：{e}")))?;
    let (bytes, mime) = match format {
        Some(ImageFormat::Jpeg) => (raw.to_vec(), "image/jpeg"),
        Some(ImageFormat::Png) => (raw.to_vec(), "image/png"),
        _ => {
            let mut output = Cursor::new(Vec::new());
            decoded
                .write_to(&mut output, ImageFormat::Png)
                .map_err(|e| Error::Tag(format!("封面转 PNG 失败：{e}")))?;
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

/// 按封面 hint -> 独立封面接口 -> 大图尺寸依次尝试下载并校验。
pub async fn fetch_cover_best(client: &KugouClient, song: &Song) -> Result<CoverData> {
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
        for url in urls {
            if seen.len() == 6 {
                break;
            }
            if !seen.insert(url.clone()) {
                continue;
            }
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
                Err(_) => return Err(Error::Tag("封面解码任务异常".into())),
            }
        }
    }
    Err(last_error.unwrap_or_else(|| Error::Tag("没有可用的封面 URL".into())))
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
    match ext.to_ascii_lowercase().as_str() {
        "mp3" => {
            let mut tag = Id3v2Tag::new();
            if !meta.title.is_empty() {
                tag.insert(id3_text("TIT2", &meta.title));
            }
            if !meta.artist.is_empty() {
                tag.insert(id3_text("TPE1", &meta.artist));
            }
            if !meta.album.is_empty() {
                tag.insert(id3_text("TALB", &meta.album));
            }
            if let Some(y) = meta.year.as_deref().filter(|s| !s.is_empty()) {
                tag.insert(id3_text("TDRC", y));
            }
            if let Some(tr) = meta.track.filter(|t| *t > 0) {
                tag.insert(id3_text("TRCK", &tr.to_string()));
            }
            tag.insert(Frame::UserText(ExtendedTextFrame::new(
                TextEncoding::UTF8,
                "KUGOU_HASH",
                meta.hash.clone(),
            )));
            tag.insert(Frame::UserText(ExtendedTextFrame::new(
                TextEncoding::UTF8,
                "AUDIO_QUALITY",
                meta.quality_label.clone(),
            )));
            if let Some(lrc) = lyric.filter(|s| !s.trim().is_empty()) {
                tag.insert(Frame::UnsynchronizedText(UnsynchronizedTextFrame::new(
                    TextEncoding::UTF8,
                    *b"chi",
                    "",
                    lrc.to_string(),
                )));
            }
            if let Some(c) = cover {
                tag.insert_picture(c.to_lofty_picture());
            }
            tag.save_to_path(
                path,
                WriteOptions::new().use_id3v23(true).remove_others(true),
            )
            .map_err(|e| Error::Tag(format!("写入 MP3 ID3v2.3 标签失败：{e}")))?;
            Ok(())
        }
        "flac" | "ogg" => {
            let mut vc = VorbisComments::new();
            if !meta.title.is_empty() {
                vc.insert("TITLE".into(), meta.title.clone());
            }
            if !meta.artist.is_empty() {
                vc.insert("ARTIST".into(), meta.artist.clone());
            }
            if !meta.album.is_empty() {
                vc.insert("ALBUM".into(), meta.album.clone());
            }
            if let Some(y) = meta.year.as_deref().filter(|s| !s.is_empty()) {
                vc.insert("DATE".into(), y.to_string());
            }
            if let Some(tr) = meta.track.filter(|t| *t > 0) {
                vc.insert("TRACKNUMBER".into(), tr.to_string());
            }
            if !meta.hash.is_empty() {
                vc.insert("KUGOU_HASH".into(), meta.hash.clone());
            }
            vc.insert("AUDIO_QUALITY".into(), meta.quality_label.clone());
            if let Some(lrc) = lyric.filter(|s| !s.trim().is_empty()) {
                vc.insert("LYRICS".into(), lrc.to_string());
            }
            if let Some(c) = cover {
                vc.insert_picture(c.to_lofty_picture(), None)
                    .map_err(|e| Error::Tag(format!("封面写入 Vorbis Picture block 失败：{e}")))?;
            }
            vc.save_to_path(path, WriteOptions::new().remove_others(true))
                .map_err(|e| Error::Tag(format!("写入 Vorbis Comment 标签失败：{e}")))?;
            Ok(())
        }
        other => Err(Error::Tag(format!(
            "容器格式 `.{other}` 暂不支持内嵌标签（音频已保留，可使用同名 .lrc 外挂歌词）"
        ))),
    }
}
