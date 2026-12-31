//! 曲目、音质候选、导出任务与结果等核心数据模型。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub fn loose_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

pub fn loose_i64(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

pub fn loose_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn non_empty_first(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        let s = loose_str(v.get(*k));
        if !s.is_empty() {
            return s;
        }
    }
    String::new()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Song {
    /// 128kbps 主资源 hash（通常为 MP3 `FileHash`）
    pub hash: String,
    /// 按音质参数名（`"128"`, `"320"`, `"flac"`, `"high"`, `"super"`）索引的资源 hash
    pub hashes: BTreeMap<String, String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: u64,
    pub album_audio_id: u64,
    pub mix_song_id: u64,
    pub duration_ms: u64,
    #[serde(default)]
    pub track_no: Option<u32>,
    pub cover_url: Option<String>,
    pub privilege: Option<i64>,
    #[serde(default)]
    pub sizes: BTreeMap<String, u64>,
    /// 各音质附带的元数据提示（如歌词是否内嵌、分辨率等）
    #[serde(default)]
    pub bitrate_hint: BTreeMap<String, u32>,
}

impl Song {
    pub fn from_search_value(v: &Value) -> Option<Self> {
        let hash = non_empty_first(v, &["FileHash", "hash"]);
        if hash.is_empty() {
            return None;
        }
        let file_name = non_empty_first(v, &["FileName", "filename"]);
        let mut artist = non_empty_first(v, &["SingerName", "AuthorName", "singername", "artist"]);
        let mut title = non_empty_first(v, &["SongName", "songname", "title"]);
        if (title.is_empty() || artist.is_empty()) && file_name.contains(" - ") {
            let mut parts = file_name.splitn(2, " - ");
            let left = parts.next().unwrap_or("").trim();
            let right = parts.next().unwrap_or("").trim();
            if artist.is_empty() {
                artist = left.to_string();
            }
            if title.is_empty() {
                title = right.to_string();
            }
        }
        if title.is_empty() {
            title = file_name;
        }
        if artist.is_empty() {
            artist = non_empty_first(v, &["AuthorName", "Uploader"]);
        }
        if title.is_empty() {
            title = crate::t!("model.untitled_track");
        }

        let album_id = loose_u64(v.get("AlbumID").or_else(|| v.get("album_id")));
        let mix_song_id = {
            let m = loose_u64(v.get("MixSongID").or_else(|| v.get("ID")));
            if m != 0 {
                m
            } else {
                loose_u64(v.get("SongID"))
            }
        };
        let mut album_audio_id =
            loose_u64(v.get("AlbumAudioID").or_else(|| v.get("album_audio_id")));
        if album_audio_id == 0 {
            album_audio_id = mix_song_id;
        }

        let duration_ms = v.get("duration_ms").map_or_else(
            || loose_u64(v.get("Duration").or_else(|| v.get("duration"))).saturating_mul(1000),
            |ms| loose_u64(Some(ms)),
        );
        let track_no = u32::try_from(loose_u64(
            v.get("TrackNumber").or_else(|| v.get("track_no")),
        ))
        .ok()
        .filter(|n| *n > 0);

        let mut hashes = BTreeMap::new();
        let mut sizes = BTreeMap::new();
        let mut bitrate_hint = BTreeMap::new();
        let mapping = [
            ("128", &["FileHash"][..], "FileSize", "Bitrate"),
            ("320", &["HQFileHash"], "HQFileSize", "HQBitrate"),
            ("flac", &["SQFileHash"], "SQFileSize", "SQBitrate"),
            ("high", &["ResFileHash"], "ResFileSize", "ResBitrate"),
            ("super", &["SuperFileHash"], "SuperFileSize", "SuperBitrate"),
        ];
        for (q, fields, size_key, br_key) in mapping {
            let h = non_empty_first(v, fields);
            if !h.is_empty() {
                hashes.insert(q.to_string(), h);
            }
            let sz = loose_u64(v.get(size_key));
            if sz > 0 {
                sizes.insert(q.to_string(), sz);
            }
            let br = loose_u64(v.get(br_key)) as u32;
            if br > 0 {
                bitrate_hint.insert(q.to_string(), crate::quality::normalize_bitrate(br));
            }
        }

        let trans = v.get("trans_param");
        for (k, field) in [("ogg_128", "ogg_128_hash"), ("ogg_320", "ogg_320_hash")] {
            if let Some(tp) = trans {
                let h = loose_str(tp.get(field));
                if !h.is_empty() {
                    hashes.insert(k.to_string(), h);
                }
            }
        }
        let ogg128_size = trans
            .and_then(|t| t.get("ogg_128_filesize"))
            .map(|v| loose_u64(Some(v)))
            .unwrap_or(0);
        if ogg128_size > 0 {
            sizes.entry("ogg_128".to_string()).or_insert(ogg128_size);
        }
        let ogg320_size = trans
            .and_then(|t| t.get("ogg_320_filesize"))
            .map(|v| loose_u64(Some(v)))
            .unwrap_or(0);
        if ogg320_size > 0 {
            sizes.entry("ogg_320".to_string()).or_insert(ogg320_size);
        }

        let cover_url = [
            non_empty_first(v, &["Image", "ImgUrl", "AlbumImage", "cover_url"]),
            trans
                .map(|t| loose_str(t.get("union_cover")))
                .unwrap_or_default(),
        ]
        .into_iter()
        .find(|s| s.starts_with("http"));

        let priv_val = v.get("Privilege").or_else(|| v.get("privilege"));
        let privilege = priv_val.and_then(|p| match p {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        });

        Some(Self {
            hash,
            hashes,
            title,
            artist,
            album: non_empty_first(v, &["AlbumName", "album", "album_name"]),
            album_id,
            album_audio_id,
            mix_song_id,
            duration_ms,
            track_no,
            cover_url,
            privilege,
            sizes,
            bitrate_hint,
        })
    }

    /// 合并 KMR `/kmr/v2/audio` 返回的单项（`audio_info` / `album_info` / `base`）。
    pub fn merge_kmr(&mut self, item: &Value) {
        if let Some(ai) = item.get("audio_info") {
            for (q, key) in [
                ("320", "hash_320"),
                ("flac", "hash_flac"),
                ("high", "hash_high"),
                ("super", "hash_super"),
            ] {
                let h = loose_str(ai.get(key));
                if !h.is_empty() {
                    self.hashes.entry(q.to_string()).or_insert(h);
                }
            }
            if let Some(br) = ai.get("bitrate") {
                let b = loose_u64(Some(br));
                if b > 0 {
                    self.bitrate_hint
                        .entry("128".into())
                        .or_insert(crate::quality::normalize_bitrate(b as u32));
                }
            }
        }
        if let Some(album) = item.get("album_info") {
            let name = loose_str(album.get("album_name"));
            if !name.is_empty() && self.album.is_empty() {
                self.album = name;
            }
            let aid = loose_u64(album.get("album_id"));
            if self.album_id == 0 && aid != 0 {
                self.album_id = aid;
            }
            let cover = loose_str(album.get("cover"));
            if cover.starts_with("http") && self.cover_url.is_none() {
                self.cover_url = Some(cover);
            }
        }
        if let Some(base) = item.get("base")
            && self.title.is_empty()
        {
            self.title = loose_str(base.get("audio_name"));
        }
    }

    pub fn hash_for(&self, quality_param: &str) -> Option<&str> {
        self.hashes
            .get(quality_param)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if quality_param == "128" {
                    Some(self.hash.as_str())
                } else {
                    None
                }
            })
    }

    pub fn display_artist(&self) -> &str {
        if self.artist.is_empty() {
            crate::t_static!("model.unknown_artist")
        } else {
            &self.artist
        }
    }

    pub fn duration_secs(&self) -> u64 {
        self.duration_ms / 1000
    }
}

/// 从 `relate_goods` 与 KMR 解析出的单个音质预检信息（最终以下载取链实测为准）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityAccess {
    pub quality: crate::quality::Quality,
    pub exists: bool,
    /// 优先非 OGG（MP3 原编码）的资源 hash
    pub hash: String,
    /// 备用资源 hash（如概念版 OGG 编码资源 hash）
    pub alt_hash: Option<String>,
    pub extname: String,
    pub filesize: u64,
    pub bitrate: u32,
    pub level: i64,
    pub privilege: i64,
    pub status: i64,
    pub pay_type: i64,
    pub price: u64,
    pub fail_process: i64,
    pub need_vip_hint: bool,
    pub require_vip_type: String,
    pub size_text: String,
    pub account_can_hint: Option<bool>,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountVipStatus {
    pub logged_in: bool,
    pub super_vip: bool,
    pub deluxe_vip: bool,
    pub concept_vip: bool,
    pub music_vip: bool,
}

impl AccountVipStatus {
    /// 概念版 VIP 播放权限是否具备（超会/豪会/概念 VIP 均具备 concept 权限）。
    pub fn concept_access(&self) -> bool {
        self.super_vip || self.deluxe_vip || self.concept_vip
    }

    /// 按当前语言返回会员状态展示文案。
    pub fn label(&self) -> String {
        self.label_lang(crate::i18n::language())
    }

    /// 按指定语言返回会员状态展示文案。
    pub fn label_lang(&self, lang: crate::i18n::Language) -> String {
        if !self.logged_in {
            return crate::t_lang!(lang, "model.vip.not_logged");
        }
        let mut parts = Vec::new();
        if self.super_vip {
            parts.push(crate::t_lang!(lang, "model.vip.super"));
        }
        if self.deluxe_vip {
            parts.push(crate::t_lang!(lang, "model.vip.deluxe"));
        }
        if self.concept_vip {
            parts.push(crate::t_lang!(lang, "model.vip.concept"));
        }
        if self.music_vip {
            parts.push(crate::t_lang!(lang, "model.vip.music"));
        }
        if parts.is_empty() {
            crate::t_lang!(lang, "model.vip.logged_no_vip")
        } else {
            parts.join(" / ")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum VipScope {
    Concept,
    Suvip,
}

#[derive(Debug, Clone)]
pub struct ResolvedLyrics {
    pub lrc: String,
    pub plain_text: String,
    pub raw_krc: Option<String>,
    pub matched_song: String,
    pub matched_singer: String,
    pub matched_duration_ms: u64,
    pub source_label: String,
    pub score: f64,
}

#[derive(Debug, Clone)]
pub struct MediaProbeInfo {
    pub codec: String,
    pub container: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub duration_secs: f64,
    pub bitrate: u64,
}

#[derive(Debug, Clone)]
pub struct ExportOutcome {
    pub path: std::path::PathBuf,
    pub container: String,
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub actual_quality_label: String,
    pub quality_param: String,
    pub transcoded: bool,
    pub channels_downmixed: bool,
    pub tags_written: bool,
    pub lyrics_embedded: bool,
    pub cover_embedded: bool,
    pub lrc_path: Option<std::path::PathBuf>,
    pub warnings: Vec<String>,
}
