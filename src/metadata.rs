//! 封面图片校验/格式归一化、封面拉取与音频标签写入（`lofty`）。
//!
//! - MP3 写 ID3v2.3：`TIT2/TPE1/TPE2/TALB/TDRC(TRACK)/TRCK`、`APIC` 封面、`USLT` 歌词、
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
    if raw.len() < 64 {
        return Err(Error::Tag("封面数据过小，非有效图片".into()));
    }
    let is_jpeg = raw.starts_with(&[0xFF, 0xD8, 0xFF]);
    let is_png = raw.starts_with(b"\x89PNG\r\n\x1a\n");
    if is_jpeg || is_png {
        let reader = image::ImageReader::new(Cursor::new(raw))
            .with_guessed_format()
            .map_err(|e| Error::Tag(format!("封面格式识别失败：{e}")))?;
        let (w, h) = reader
            .into_dimensions()
            .map_err(|e| Error::Tag(format!("封面尺寸解析失败：{e}")))?;
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return Err(Error::Tag(format!("封面尺寸异常：{w}×{h}")));
        }
        return Ok(CoverData {
            bytes: raw.to_vec(),
            mime: if is_png { "image/png" } else { "image/jpeg" },
            width: w,
            height: h,
        });
    }

    // WebP 等非 JPEG/PNG 格式解码后转 PNG
    let img = image::load_from_memory(raw)
        .map_err(|e| Error::Tag(format!("封面不是可识别的 JPEG/PNG/WebP 图片：{e}")))?;
    let (w, h) = (
        image::GenericImageView::width(&img),
        image::GenericImageView::height(&img),
    );
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .map_err(|e| Error::Tag(format!("封面转 PNG 失败：{e}")))?;
    Ok(CoverData {
        bytes: out.into_inner(),
        mime: "image/png",
        width: w,
        height: h,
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
    let mut urls = Vec::new();
    if let Some(hint) = song.cover_url.as_deref() {
        urls.extend(expand_cover_template(hint));
    }
    if let Ok(extra) = client
        .cover_image_urls(&song.hash, song.album_id, song.album_audio_id)
        .await
    {
        for u in extra {
            for expanded in expand_cover_template(&u) {
                if !urls.contains(&expanded) {
                    urls.push(expanded);
                }
            }
        }
    }
    if urls.is_empty() {
        return Err(Error::Tag("没有可用的封面 URL".into()));
    }
    let mut last_err: Option<Error> = None;
    for u in urls.iter().take(6) {
        match client.download_cover_bytes(u).await {
            Ok(bytes) => match validate_cover(&bytes) {
                Ok(c) => return Ok(c),
                Err(e) => last_err = Some(e),
            },
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| Error::Tag("所有封面候选下载失败".into())))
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
                tag.insert(id3_text("TPE2", &meta.artist));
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
