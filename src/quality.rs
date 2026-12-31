//! 音质枚举、参数映射、候选序列与 `privilege` / 会员状态解析。
//!
//! 重要实测结论：
//! 1. 不同音质对应不同资源 hash（如 128 `FileHash`、320 `HQFileHash`、FLAC `SQFileHash`、
//!    Hi-Res `ResFileHash`、Super `SuperFileHash`），**不能把 128 hash 配上 `quality=flac`**。
//! 2. `trans_param.ogg_128_hash` / `ogg_320_hash` 是 OGG 编码版本；`FileHash`/`HQFileHash`
//!    对应 MP3 编码。直连 `/v5/url` 传 MP3 hash 实测可直接拿到 MP3（即使平台为 Lite），
//!    避免 OGG→MP3 有损二次转码。
//! 3. `privilege != 0` 不能单独当作“不可下载”（实测存在 `privilege=8,status=1` 但完整 MP3
//!    URL 正常返回的情况），因此预检只作提示，最终可下载性以取链接口与文件校验为准。

use crate::config::AppConfig;
use crate::error::{Error, Result};
use crate::i18n::Language;
use crate::model::{AccountVipStatus, QualityAccess, Song, loose_i64, loose_str, loose_u64};
use crate::{t, tf};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    K128,
    K320,
    Flac,
    High,
    Super,
    ViperAtmos,
    ViperTape,
    ViperClear,
}

impl Quality {
    pub const ALL: [Quality; 8] = [
        Quality::K128,
        Quality::K320,
        Quality::Flac,
        Quality::High,
        Quality::ViperAtmos,
        Quality::ViperTape,
        Quality::ViperClear,
        Quality::Super,
    ];

    pub const fn as_param(self) -> &'static str {
        match self {
            Self::K128 => "128",
            Self::K320 => "320",
            Self::Flac => "flac",
            Self::High => "high",
            Self::Super => "super",
            Self::ViperAtmos => "viper_atmos",
            Self::ViperTape => "viper_tape",
            Self::ViperClear => "viper_clear",
        }
    }

    /// 按当前语言返回展示名称。
    pub fn label(self) -> &'static str {
        self.label_lang(crate::i18n::language())
    }

    /// 按指定语言返回展示名称。
    pub fn label_lang(self, lang: Language) -> &'static str {
        match self {
            Self::K128 => crate::t_lang_static!(lang, "quality.label.k128"),
            Self::K320 => crate::t_lang_static!(lang, "quality.label.k320"),
            Self::Flac => crate::t_lang_static!(lang, "quality.label.flac"),
            Self::High => crate::t_lang_static!(lang, "quality.label.high"),
            Self::Super => crate::t_lang_static!(lang, "quality.label.super"),
            Self::ViperAtmos => crate::t_lang_static!(lang, "quality.label.viper_atmos"),
            Self::ViperTape => crate::t_lang_static!(lang, "quality.label.viper_tape"),
            Self::ViperClear => crate::t_lang_static!(lang, "quality.label.viper_clear"),
        }
    }

    /// 按当前语言返回紧凑展示名称（用于表格列宽受限的场景）。
    pub fn short_label(self) -> &'static str {
        self.short_label_lang(crate::i18n::language())
    }

    /// 按指定语言返回紧凑展示名称。
    pub fn short_label_lang(self, lang: Language) -> &'static str {
        match self {
            Self::K128 => crate::t_lang_static!(lang, "quality.short.k128"),
            Self::K320 => crate::t_lang_static!(lang, "quality.short.k320"),
            Self::Flac => crate::t_lang_static!(lang, "quality.short.flac"),
            Self::High => crate::t_lang_static!(lang, "quality.short.high"),
            Self::Super => crate::t_lang_static!(lang, "quality.short.super"),
            Self::ViperAtmos => crate::t_lang_static!(lang, "quality.short.viper_atmos"),
            Self::ViperTape => crate::t_lang_static!(lang, "quality.short.viper_tape"),
            Self::ViperClear => crate::t_lang_static!(lang, "quality.short.viper_clear"),
        }
    }

    /// 用于展示与回退排序的音质档位（数值越大越优先）。
    pub const fn rank(self) -> u32 {
        match self {
            Self::K128 => 10,
            Self::K320 => 40,
            Self::Flac => 50,
            Self::ViperClear => 52,
            Self::ViperAtmos => 53,
            Self::ViperTape => 54,
            Self::High => 60,
            Self::Super => 70,
        }
    }

    /// 已知大概率应为无损编码的档位（用于提示“疑似静默降级”；最终仍以 magic/ffprobe 判定）。
    pub const fn expects_lossless_hint(self) -> bool {
        matches!(
            self,
            Self::Flac | Self::High | Self::ViperAtmos | Self::ViperTape
        )
    }

    pub fn privilege_levels(self) -> &'static [i64] {
        match self {
            Self::K128 => &[2, 1],
            Self::K320 => &[4],
            Self::Flac => &[5],
            Self::High => &[6],
            Self::Super => &[7],
            _ => &[],
        }
    }
}

impl std::fmt::Display for Quality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_param())
    }
}

impl FromStr for Quality {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "128" | "128k" | "mp3" | "std" | "standard" | "low" => Ok(Self::K128),
            "320" | "320k" | "hq" => Ok(Self::K320),
            "flac" | "lossless" | "sq" => Ok(Self::Flac),
            "high" | "hires" | "hi-res" | "hi_res" => Ok(Self::High),
            "super" | "dsd" => Ok(Self::Super),
            "viper_atmos" | "viper-atmos" | "atmos" => Ok(Self::ViperAtmos),
            "viper_tape" | "viper-tape" | "tape" => Ok(Self::ViperTape),
            "viper_clear" | "viper-clear" | "clear" => Ok(Self::ViperClear),
            other => Err(Error::InvalidArgument(tf!(
                "quality.invalid",
                "value" => other
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualitySelection {
    Best,
    One(Quality),
}

impl std::fmt::Display for QualitySelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Best => f.write_str("best"),
            Self::One(q) => f.write_str(q.as_param()),
        }
    }
}

impl FromStr for QualitySelection {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        if s.trim().eq_ignore_ascii_case("best") {
            Ok(Self::Best)
        } else {
            Ok(Self::One(s.parse()?))
        }
    }
}

pub fn format_size(bytes: u64) -> String {
    if bytes == 0 {
        return "-".into();
    }
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1}G", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1}M", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1}K", bytes as f64 / 1024.0)
    }
}

/// 解析 `/v1/get_union_vip` 响应 `data` 为账号会员状态（兼容 `busi_vip` 为数组或 map）。
pub fn parse_account_vip(payload_data: &Value, logged_in: bool) -> AccountVipStatus {
    let obj = payload_data.as_object();
    let has_any = obj
        .map(|o| {
            o.contains_key("vip_type") || o.contains_key("user_type") || o.contains_key("busi_vip")
        })
        .unwrap_or(false);
    if !has_any {
        return AccountVipStatus {
            logged_in,
            ..AccountVipStatus::default()
        };
    }
    let user_type = loose_i64(obj.and_then(|o| o.get("user_type")));
    let vip_type = loose_i64(obj.and_then(|o| o.get("vip_type")));
    let mut products = Vec::new();
    if let Some(bv) = obj.and_then(|o| o.get("busi_vip")) {
        match bv {
            Value::Array(arr) => products.extend(arr.iter()),
            Value::Object(map) => {
                for v in map.values() {
                    match v {
                        Value::Array(arr) => products.extend(arr.iter()),
                        Value::Object(_) => products.push(v),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let active_product = |kind: &str| {
        products.iter().any(|p| {
            let ptype = loose_str(p.get("product_type").or_else(|| p.get("product")));
            ptype.eq_ignore_ascii_case(kind) && loose_i64(p.get("is_vip")) == 1
        })
    };
    // user_type 是身份码（0 非会员、13 普通/豪华、21 豪华/超级、149 双卡超级），不是位掩码；
    // vip_type=6 为超级 VIP；busi_vip 中 svip=概念版主会员、tvip=副会员/畅听权益。
    AccountVipStatus {
        logged_in,
        super_vip: vip_type == 6 || user_type == 149,
        deluxe_vip: matches!(user_type, 13 | 21),
        concept_vip: active_product("svip"),
        music_vip: active_product("tvip"),
    }
}

pub(crate) fn normalize_bitrate(value: u32) -> u32 {
    if value < 1000 { value * 1000 } else { value }
}

pub fn format_bitrate(bps: u32) -> String {
    if bps == 0 {
        "-".into()
    } else {
        format!("{}kbps", bps / 1000)
    }
}

/// 上游 `privilege` 请求参数 body（resource 中不带 `album_audio_id`，避免上游省略部分音质条目）。
pub fn privilege_body(song: &Song) -> Value {
    json!({
        "appid": 0, // 由 API 客户端填充平台 appid
        "area_code": 1,
        "behavior": "play",
        "clientver": 0, // 由 API 客户端填充平台 clientver
        "need_hash_offset": 1,
        "relate": 1,
        "support_verify": 1,
        "resource": [{
            "type": "audio",
            "page_id": 0,
            "hash": song.hash.to_ascii_lowercase(),
            "album_id": song.album_id,
        }],
        "qualities": ["128", "320", "flac", "high", "viper_atmos", "viper_tape", "viper_clear", "super", "multitrack"],
    })
}

fn pick_relate_entry<'a>(goods: &[&'a Value], q: Quality, prefer_mp3: bool) -> Option<&'a Value> {
    let by_q: Vec<&Value> = goods
        .iter()
        .copied()
        .filter(|g| loose_str(g.get("quality")) == q.as_param())
        .collect();
    if by_q.is_empty() {
        return None;
    }
    if prefer_mp3
        && let Some(hit) = by_q.iter().copied().find(|g| {
            let ext = loose_str(
                g.get("info")
                    .and_then(|i| i.get("extname"))
                    .or_else(|| g.get("extname")),
            );
            ext.eq_ignore_ascii_case("mp3") || loose_i64(g.get("level")) == 2
        })
    {
        return Some(hit);
    }
    for lv in q.privilege_levels() {
        if let Some(hit) = by_q
            .iter()
            .copied()
            .find(|g| loose_i64(g.get("level")) == *lv)
        {
            return Some(hit);
        }
    }
    by_q.first().copied()
}

pub fn parse_privilege(
    resp: &Value,
    song: &Song,
    membership: Option<&AccountVipStatus>,
) -> Vec<QualityAccess> {
    let data_arr = resp.get("data").and_then(Value::as_array);
    let resource = data_arr.and_then(|arr| {
        arr.iter()
            .find(|item| loose_str(item.get("hash")).eq_ignore_ascii_case(&song.hash))
            .or_else(|| arr.first())
    });
    let goods_values: Vec<Value> = resource
        .and_then(|r| r.get("relate_goods"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let goods_refs: Vec<&Value> = goods_values.iter().collect();
    let trans_param = resource.and_then(|r| r.get("trans_param"));

    Quality::ALL
        .into_iter()
        .map(|q| {
            let prefer_mp3 = matches!(q, Quality::K128 | Quality::K320);
            let entry = pick_relate_entry(&goods_refs, q, prefer_mp3);
            let entry_hash = entry.map(|e| loose_str(e.get("hash"))).unwrap_or_default();
            let info = entry.and_then(|e| e.get("info"));
            let extname = info
                .map(|i| loose_str(i.get("extname")))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if prefer_mp3 {
                        "mp3".to_string()
                    } else if q == Quality::Flac {
                        "flac".to_string()
                    } else {
                        String::new()
                    }
                });

            let mp3_search_hash = song.hash_for(q.as_param()).unwrap_or("").to_string();
            let (hash, alt_hash) = match q {
                Quality::K128 => {
                    let primary = if !mp3_search_hash.is_empty() {
                        mp3_search_hash.clone()
                    } else if !entry_hash.is_empty() {
                        entry_hash.clone()
                    } else {
                        String::new()
                    };
                    let ogg = trans_param
                        .map(|t| loose_str(t.get("ogg_128_hash")))
                        .unwrap_or_default();
                    let ogg_alt = if !ogg.is_empty() {
                        Some(ogg)
                    } else {
                        let l1 = goods_refs.iter().find(|g| {
                            loose_str(g.get("quality")) == "128" && loose_i64(g.get("level")) == 1
                        });
                        l1.map(|g| loose_str(g.get("hash")))
                            .filter(|h| !h.is_empty() && h != &primary)
                    };
                    let ogg_alt = ogg_alt.filter(|h| h != &primary);
                    (primary, ogg_alt)
                }
                Quality::K320 => {
                    let primary = if !mp3_search_hash.is_empty() {
                        mp3_search_hash.clone()
                    } else {
                        entry_hash.clone()
                    };
                    let ogg = trans_param
                        .map(|t| loose_str(t.get("ogg_320_hash")))
                        .unwrap_or_default();
                    (primary, if ogg.is_empty() { None } else { Some(ogg) })
                }
                _ => {
                    let primary = if !entry_hash.is_empty() {
                        entry_hash.clone()
                    } else {
                        mp3_search_hash.clone()
                    };
                    (primary, None)
                }
            };

            let exists = !hash.is_empty() || alt_hash.is_some();
            let privilege = entry.map(|e| loose_i64(e.get("privilege"))).unwrap_or(-1);
            let status = entry.map(|e| loose_i64(e.get("status"))).unwrap_or(0);
            let pay_type = entry.map(|e| loose_i64(e.get("pay_type"))).unwrap_or(-1);
            let price = entry.map(|e| loose_u64(e.get("price"))).unwrap_or(0);
            let fail_process = entry.map(|e| loose_i64(e.get("fail_process"))).unwrap_or(0);
            let level = entry.map(|e| loose_i64(e.get("level"))).unwrap_or(0);
            let bitrate = info
                .map(|i| loose_u64(i.get("bitrate")) as u32)
                .filter(|b| *b > 0)
                .map(normalize_bitrate)
                .unwrap_or_else(|| song.bitrate_hint.get(q.as_param()).copied().unwrap_or(0));
            let filesize = info
                .map(|i| loose_u64(i.get("filesize")))
                .filter(|s| *s > 0)
                .unwrap_or_else(|| song.sizes.get(q.as_param()).copied().unwrap_or(0));

            let need_vip_hint = entry.is_some() && privilege != 0;
            let require_vip_type = if need_vip_hint {
                match q {
                    Quality::ViperTape | Quality::ViperClear | Quality::ViperAtmos => "suvip",
                    _ => "concept",
                }
            } else {
                ""
            };
            let account_can_hint = if !exists {
                Some(false)
            } else if !need_vip_hint {
                // 预检免费不代表一定可下，反之亦然；这里只表达会员预检维度。
                None
            } else {
                membership.map(|m| match require_vip_type {
                    "suvip" => m.super_vip,
                    _ => m.concept_access(),
                })
            };

            let note = if !exists {
                t!("quality.note.unavailable")
            } else if need_vip_hint {
                match require_vip_type {
                    "suvip" => t!("quality.note.suvip"),
                    _ => t!("quality.note.vip"),
                }
            } else {
                t!("quality.note.free")
            };

            QualityAccess {
                quality: q,
                exists,
                hash,
                alt_hash,
                extname: if entry.is_some() {
                    extname
                } else if q == Quality::Flac {
                    "flac".into()
                } else {
                    extname
                },
                filesize,
                bitrate,
                level,
                privilege,
                status,
                pay_type,
                price,
                fail_process,
                need_vip_hint,
                require_vip_type: require_vip_type.to_string(),
                size_text: format_size(filesize),
                account_can_hint,
                note,
            }
        })
        .collect()
}

/// 根据用户选择的音质与 `--fallback` / `--strict` 计算尝试顺序。
/// - `best`：按 `best_chain`（默认 flac -> high -> 320 -> 128）依次尝试；
/// - 指定音质：默认只尝试该音质（绝不静默换成 128）；只有显式开启 `fallback` 且非 `strict` 时，
///   才在该音质取链失败/未授权后依次尝试更低的档位。
pub fn candidate_qualities(selection: QualitySelection, cfg: &AppConfig) -> Vec<Quality> {
    let chain: Vec<Quality> = cfg
        .best_chain
        .iter()
        .filter_map(|s| s.parse::<Quality>().ok())
        .collect();
    let chain = if chain.is_empty() {
        vec![Quality::Flac, Quality::High, Quality::K320, Quality::K128]
    } else {
        chain
    };
    match selection {
        QualitySelection::Best => chain,
        QualitySelection::One(q) => {
            let mut out = vec![q];
            if cfg.fallback && !cfg.strict {
                let mut lower: Vec<Quality> = chain
                    .iter()
                    .copied()
                    .filter(|x| x.rank() < q.rank() && *x != q)
                    .collect();
                if !lower.contains(&Quality::K320) && q.rank() > Quality::K320.rank() {
                    lower.push(Quality::K320);
                }
                if q != Quality::K128 && !lower.contains(&Quality::K128) {
                    lower.push(Quality::K128);
                }
                lower.sort_by_key(|x| std::cmp::Reverse(x.rank()));
                lower.dedup();
                out.extend(lower);
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_aliases_parse() {
        assert_eq!("sq".parse::<Quality>().unwrap(), Quality::Flac);
        assert_eq!("hi-res".parse::<Quality>().unwrap(), Quality::High);
        assert_eq!("atmos".parse::<Quality>().unwrap(), Quality::ViperAtmos);
        assert!("999".parse::<Quality>().is_err());
        assert_eq!(
            "best".parse::<QualitySelection>().unwrap(),
            QualitySelection::Best
        );
    }

    #[test]
    fn specific_quality_does_not_silently_fall_back_by_default() {
        let cfg = AppConfig::default();
        assert_eq!(
            candidate_qualities(QualitySelection::One(Quality::Flac), &cfg),
            vec![Quality::Flac]
        );
        let mut fb = cfg.clone();
        fb.fallback = true;
        assert_eq!(
            candidate_qualities(QualitySelection::One(Quality::Flac), &fb),
            vec![Quality::Flac, Quality::K320, Quality::K128]
        );
        fb.strict = true;
        assert_eq!(
            candidate_qualities(QualitySelection::One(Quality::Flac), &fb),
            vec![Quality::Flac]
        );
    }

    #[test]
    fn vip_status_parses_identity_codes_and_products() {
        // vip_type=6 为超级 VIP（上游 docs），busi_vip.product_type=svip 为概念版主会员
        let v = json!({"user_type": 0, "vip_type": 6, "busi_vip": [{"product_type":"svip","is_vip":1}]});
        let st = parse_account_vip(&v, true);
        assert!(st.super_vip && st.concept_vip && st.concept_access());
        assert!(!st.deluxe_vip, "vip_type=6 是超级 VIP，不应标为豪华 VIP");

        // user_type 是身份码而非位掩码：13/21 属会员身份但不等于超级 VIP；非标准码 16 不得按位误判
        let normal = parse_account_vip(
            &json!({"user_type": 13, "vip_type": 0, "busi_vip": []}),
            true,
        );
        assert!(normal.concept_access() && !normal.super_vip);
        let edge = parse_account_vip(
            &json!({"user_type": 16, "vip_type": 0, "busi_vip": []}),
            true,
        );
        assert!(
            !edge.super_vip && !edge.concept_access(),
            "user_type=16 不是超会位掩码"
        );
        let dual = parse_account_vip(&json!({"user_type": 149}), true);
        assert!(
            dual.super_vip && dual.concept_access(),
            "user_type=149 为双卡超级"
        );

        // tvip 是随 svip 附赠的副会员/畅听权益，单独 tvip 不等于 concept 播放权限（上游 privilege_lite.js）
        let tvip_only = parse_account_vip(
            &json!({"user_type": 0, "vip_type": 0, "busi_vip": [{"product_type":"tvip","is_vip":true}]}),
            true,
        );
        assert!(tvip_only.music_vip && !tvip_only.concept_vip && !tvip_only.concept_access());

        // busi_vip 为 map 时同时兼容“成员值为数组”和“成员值为单个对象”
        let map_objects = parse_account_vip(
            &json!({"user_type": 0, "vip_type": 0, "busi_vip": {
                "svip": {"product_type": "svip", "is_vip": 1},
                "tvip": {"product_type": "tvip", "is_vip": "1"}
            }}),
            true,
        );
        assert!(map_objects.concept_vip && map_objects.music_vip);
        let map_arrays = parse_account_vip(
            &json!({"busi_vip": {"svip": [{"product_type": "svip", "is_vip": 1}]}}),
            true,
        );
        assert!(map_arrays.concept_vip && !map_arrays.music_vip);
        assert!(!parse_account_vip(&Value::Null, false).logged_in);
    }
}
