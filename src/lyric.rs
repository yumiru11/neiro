//! 歌词解码、KRC→LRC 转换、候选打分与错配拦截。
//!
//! 线上实测教训（不可盲信服务端 `score` 第一名）：
//! - 用纯音乐「下雨声」的 hash 搜歌词，唯一候选可能是长达 320s 的钢琴曲；
//! - 用 `周杰伦 晴天` 关键词搜索，第一名可能是 116 秒的 DJ 翻唱版；
//! - 加入「时长差阈值 + 歌名归一化相似度 + 歌手匹配 + 版本词惩罚 + 下载后 ti/ar 头复核」后，
//!   能稳定选出 269 秒周杰伦原曲；仍低于阈值时宁可不内嵌歌词，也绝不塞错词。

use crate::api::KugouClient;
use crate::api::LyricCandidate;
use crate::error::{Error, Result};
use crate::model::{ResolvedLyrics, Song};

pub fn krc_to_lrc(text: &str) -> String {
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            let close = line.find(']').unwrap_or(line.len());
            let head = &line[1..close];
            if head
                .chars()
                .next()
                .map(|c| !c.is_ascii_digit())
                .unwrap_or(true)
            {
                // [ti:..] [ar:..] [offset:..] 等元信息直接保留
                out.push(line.to_string());
                continue;
            }
            if let Some((start_ms, rest)) = parse_krc_line_head(line) {
                let content = extract_krc_words(rest);
                let lyric = content.trim();
                if lyric.is_empty() {
                    continue;
                }
                let minute = start_ms / 60_000;
                let sec = (start_ms / 1_000) % 60;
                let ms = start_ms % 1_000;
                out.push(format!("[{minute:02}:{sec:02}.{ms:03}]{lyric}"));
            }
            continue;
        }
        // 非标签纯文本行兜底保留
        if !line.starts_with('{') {
            out.push(line.to_string());
        }
    }
    out.join("\n")
}

fn parse_krc_line_head(line: &str) -> Option<(u64, &str)> {
    let close = line.find(']')?;
    let inside = &line[1..close];
    let mut parts = inside.split(',');
    let start: u64 = parts.next()?.trim().parse().ok()?;
    Some((start, &line[close + 1..]))
}

fn extract_krc_words(rest: &str) -> String {
    let mut out = String::new();
    let mut saw_tag = false;
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut tag = String::new();
            for c in chars.by_ref() {
                if c == '>' {
                    break;
                }
                tag.push(c);
            }
            // 简单校验像 `<off,dur,0>` 这样的逐字时间标签
            let is_time_tag = tag.split(',').count() >= 2
                && tag.split(',').all(|p| p.trim().parse::<i64>().is_ok());
            if is_time_tag {
                saw_tag = true;
            } else {
                // 不是时间标签则原样保留（含尖括号文本）
                out.push('<');
                out.push_str(&tag);
                out.push('>');
            }
        } else {
            out.push(ch);
        }
    }
    if saw_tag { out } else { rest.to_string() }
}

pub fn strip_lrc_timestamps(lrc: &str) -> String {
    let mut out = Vec::new();
    for line in lrc.lines() {
        let mut rest = line.trim();
        if rest.is_empty() {
            continue;
        }
        // 去掉所有行首时间戳 [mm:ss.xx]，跳过 [ti:..] 等元数据标签
        loop {
            if !rest.starts_with('[') {
                break;
            }
            let Some(close) = rest.find(']') else { break };
            let tag = &rest[1..close];
            if tag.contains(':')
                && tag
                    .split_once(':')
                    .map(|(a, b)| {
                        !a.is_empty()
                            && a.chars().all(|c| c.is_ascii_digit())
                            && !b.is_empty()
                            && b.chars()
                                .next()
                                .map(|c| c.is_ascii_digit())
                                .unwrap_or(false)
                    })
                    .unwrap_or(false)
            {
                rest = rest[close + 1..].trim_start();
            } else {
                // 元数据头不写入纯文本
                rest = "";
                break;
            }
        }
        if !rest.is_empty() {
            out.push(rest);
        }
    }
    out.join("\n")
}

pub fn normalize_text(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !is_punct(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

fn is_punct(c: char) -> bool {
    matches!(
        c,
        '-' | '_'
            | '('
            | ')'
            | '（'
            | '）'
            | '['
            | ']'
            | '【'
            | '】'
            | '·'
            | '.'
            | ','
            | '，'
            | '。'
            | '!'
            | '！'
            | '?'
            | '？'
            | '\''
            | '"'
            | '’'
            | '“'
            | '”'
            | '、'
            | '/'
            | '\\'
            | '|'
            | ':'
            | '：'
            | '&'
            | '＋'
            | '+'
            | '~'
            | '～'
    )
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (curr[j] + 1).min(prev[j + 1] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

pub fn text_similarity(a: &str, b: &str) -> f64 {
    let na = normalize_text(a);
    let nb = normalize_text(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    let ca: Vec<char> = na.chars().collect();
    let cb: Vec<char> = nb.chars().collect();
    let max_len = ca.len().max(cb.len()).max(1) as f64;
    let min_len = ca.len().min(cb.len()) as f64;
    let lev = 1.0 - (levenshtein(&ca, &cb) as f64 / max_len);
    let contains = na.contains(&nb) || nb.contains(&na);
    if contains {
        (0.5 * lev + 0.5 * (min_len / max_len)).clamp(0.0, 1.0)
    } else {
        (0.75 * lev + 0.25 * (min_len / max_len)).clamp(0.0, 1.0)
    }
}

const VERSION_MARKERS: &[&str] = &[
    "dj",
    "remix",
    "live",
    "现场",
    "伴奏",
    "karaoke",
    "instrumental",
    "翻唱",
    "cover",
    "剪辑",
    "铃声",
    "片段",
    "慢速",
    "加速",
    "sped",
    "remake",
    "demo",
    "清唱",
    "合唱版",
];

fn has_extra_version_marker(target: &str, candidate: &str) -> bool {
    let nt = normalize_text(target);
    let nc = normalize_text(candidate);
    VERSION_MARKERS
        .iter()
        .any(|m| nc.contains(m) && !nt.contains(m))
}

pub fn artist_similarity(target_artist: &str, cand_singer: &str) -> f64 {
    let cs = normalize_text(cand_singer);
    if cs.is_empty() {
        return 0.55; // 上游未标歌手时给中性分
    }
    let targets: Vec<&str> = target_artist
        .split(['、', '/', ',', '，', '&'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if targets.is_empty() {
        return 0.55;
    }
    let mut best: f64 = 0.0;
    for t in targets {
        let nt = normalize_text(t);
        if nt.is_empty() {
            continue;
        }
        if cs.contains(&nt) || nt.contains(&cs) {
            // 完全或包含关系但串太长（如多人群唱版）小幅折损
            best = best.max(if cs == nt { 1.0 } else { 0.88 });
        } else {
            best = best.max(text_similarity(t, cand_singer));
        }
    }
    best
}

pub fn score_candidate(
    cand: &LyricCandidate,
    title: &str,
    artist: &str,
    duration_ms: u64,
) -> Option<f64> {
    let d_diff = if duration_ms > 0 && cand.duration_ms > 0 {
        duration_ms.abs_diff(cand.duration_ms)
    } else {
        0
    };

    let mut t_score = text_similarity(title, &cand.song);
    if has_extra_version_marker(title, &cand.song) {
        t_score -= 0.35;
    }
    t_score = t_score.max(0.0);
    let a_score = artist_similarity(artist, &cand.singer);

    let pass = if duration_ms > 0 {
        let duration_ok = d_diff <= 8_000 || (d_diff <= 3_000 && a_score >= 0.5);
        let text_ok = (t_score >= 0.55 && a_score >= 0.5)
            || (d_diff <= 2_500 && t_score >= 0.40 && a_score >= 0.72);
        duration_ok && text_ok
    } else {
        t_score >= 0.85 && a_score >= 0.85 && !has_extra_version_marker(title, &cand.song)
    };
    if !pass {
        return None;
    }

    let dur_bonus = if duration_ms > 0 {
        (1.0 - (d_diff as f64 / 12_000.0).min(1.0)) * 15.0
    } else {
        7.5
    };
    Some(t_score * 60.0 + a_score * 25.0 + dur_bonus)
}

/// 下载后检查 LRC 内嵌的 `[ti:]` / `[ar:]` 是否与目标曲目冲突，防止上游候选元数据伪造/错挂。
pub fn verify_lrc_identity(lrc: &str, song: &Song) -> bool {
    let mut ti: Option<String> = None;
    let mut ar: Option<String> = None;
    for line in lrc.lines().take(40) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("[ti:").and_then(|r| r.strip_suffix(']')) {
            if !rest.trim().is_empty() {
                ti = Some(rest.trim().to_string());
            }
        } else if let Some(rest) = t.strip_prefix("[ar:").and_then(|r| r.strip_suffix(']'))
            && !rest.trim().is_empty()
        {
            ar = Some(rest.trim().to_string());
        }
    }
    if let Some(ti) = ti {
        let ts = text_similarity(&song.title, &ti);
        if ts < 0.4 || has_extra_version_marker(&song.title, &ti) && ts < 0.7 {
            return false;
        }
    }
    if let Some(ar) = ar
        && artist_similarity(&song.artist, &ar) < 0.42
    {
        return false;
    }
    true
}

pub fn rank_candidates<'a>(
    cands: &'a [LyricCandidate],
    song: &Song,
) -> Vec<(f64, &'a LyricCandidate)> {
    let mut scored: Vec<(f64, &LyricCandidate)> = cands
        .iter()
        .filter_map(|c| {
            if c.id.is_empty() || c.accesskey.is_empty() || c.song.trim().is_empty() {
                return None;
            }
            score_candidate(c, &song.title, &song.artist, song.duration_ms).map(|s| (s, c))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.duration_ms.cmp(&b.1.duration_ms))
    });
    scored
}

/// 为曲目获取可信歌词：先 hash + man=yes，失败后回退关键词搜索；候选逐个下载并用
/// `[ti:]/[ar:]` 头复核。无法确认匹配时返回 `Ok(None)`，由调用方决定跳过并告警。
pub async fn fetch_lyrics_for_song(
    client: &KugouClient,
    song: &Song,
    need_krc: bool,
) -> Result<Option<ResolvedLyrics>> {
    let mut tried_keys = std::collections::HashSet::new();
    let mut pools: Vec<(String, Vec<LyricCandidate>)> = Vec::new();

    // 1. 精确 hash 搜索
    match client
        .lyric_search(&song.hash, song.duration_ms, "", song.album_audio_id, "yes")
        .await
    {
        Ok(cands) => pools.push(("hash".to_string(), cands)),
        Err(e) => {
            pools.push(("hash-error".to_string(), Vec::new()));
            // 不立即失败，下面还有关键词回退；把错误信息留作诊断
            let _ = e;
        }
    }

    // 2. 关键词回退（不带 hash，避免服务端只按 hash 返回不匹配候选）
    let artist_first = song
        .artist
        .split(['、', '/', ',', '，'])
        .next()
        .unwrap_or(&song.artist)
        .trim();
    let keyword = format!("{artist_first} {}", song.title).trim().to_string();
    if !keyword.is_empty()
        && let Ok(cands) = client
            .lyric_search("", song.duration_ms, &keyword, song.album_audio_id, "no")
            .await
    {
        pools.push(("keyword".to_string(), cands));
    }

    let mut attempts = 0usize;
    for (source_label, cands) in &pools {
        let ranked = rank_candidates(cands, song);
        for (score, cand) in ranked.into_iter().take(4) {
            if attempts >= 6 {
                break;
            }
            let key = format!("{}:{}", cand.id, cand.accesskey);
            if !tried_keys.insert(key) {
                continue;
            }
            attempts += 1;
            // 优先请求服务端转换好的 LRC；失败再请求原始 KRC 本地解码
            let dl = match client
                .lyric_download(&cand.id, &cand.accesskey, "lrc")
                .await
            {
                Ok(d) => d,
                Err(_) => match client
                    .lyric_download(&cand.id, &cand.accesskey, "krc")
                    .await
                {
                    Ok(d) => d,
                    Err(_) => continue,
                },
            };
            let lrc = dl.lrc.trim().to_string();
            if lrc.is_empty() {
                continue;
            }
            if !verify_lrc_identity(&lrc, song) {
                continue;
            }
            let plain_text = if dl.is_krc {
                strip_lrc_timestamps(&lrc)
            } else {
                let stripped = strip_lrc_timestamps(&lrc);
                if stripped.is_empty() {
                    lrc.clone()
                } else {
                    stripped
                }
            };
            let raw_krc = if need_krc {
                if let Some(k) = dl.raw_krc {
                    Some(k)
                } else if !dl.is_krc {
                    client
                        .lyric_download(&cand.id, &cand.accesskey, "krc")
                        .await
                        .ok()
                        .and_then(|d| d.raw_krc)
                } else {
                    None
                }
            } else {
                None
            };
            let matched_duration_ms = if cand.duration_ms > 0 {
                cand.duration_ms
            } else {
                song.duration_ms
            };
            return Ok(Some(ResolvedLyrics {
                lrc,
                plain_text,
                raw_krc,
                matched_song: cand.song.clone(),
                matched_singer: cand.singer.clone(),
                matched_duration_ms,
                source_label: source_label.clone(),
                score,
            }));
        }
    }

    Ok(None)
}

pub fn lrc_parse_time_tag_ms(tag: &str) -> Option<u64> {
    let (m, rest) = tag.trim().split_once(':')?;
    let min: u64 = m.parse().ok()?;
    let (s, frac) = rest.split_once('.').unwrap_or((rest, "0"));
    let sec: u64 = s.parse().ok()?;
    let mut f = frac.to_string();
    while f.len() < 3 {
        f.push('0');
    }
    f.truncate(3);
    let ms: u64 = f.parse().ok()?;
    Some(min * 60_000 + sec * 1_000 + ms)
}

/// 将 KRC 文本编码为酷狗客户端通用的二进制 `.krc` 文件内容（`krc1` + 循环异或 + zlib）。
pub fn encode_krc(krc_text: &str) -> Result<Vec<u8>> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(krc_text.as_bytes())
        .map_err(|e| Error::Crypto(format!("KRC 压缩失败：{e}")))?;
    let compressed = enc
        .finish()
        .map_err(|e| Error::Crypto(format!("KRC 压缩收尾失败：{e}")))?;
    let mut out = Vec::with_capacity(4 + compressed.len());
    out.extend_from_slice(b"krc1");
    for (i, b) in compressed.iter().enumerate() {
        out.push(b ^ crate::crypto::KRC_KEY[i % 16]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    fn cand(song: &str, singer: &str, dur_ms: u64) -> LyricCandidate {
        LyricCandidate {
            id: "1".into(),
            accesskey: "k".into(),
            song: song.into(),
            singer: singer.into(),
            duration_ms: dur_ms,
            score: 999.0,
            contenttype: 0,
        }
    }

    #[test]
    fn krc_conversion_handles_words_and_metadata() {
        let krc = "[ti:晴天]\n[ar:周杰伦]\n[offset:0]\n[1000,1500]<0,400,0>晴<400,400,0>天<800,700,0>了\n[30000,1000]<0,1000,0>你好";
        let lrc = krc_to_lrc(krc);
        assert!(lrc.contains("[ti:晴天]"));
        assert!(lrc.contains("[00:01.000]晴天了"), "got: {lrc}");
        assert!(lrc.contains("[00:30.000]你好"));
        assert_eq!(strip_lrc_timestamps(&lrc), "晴天了\n你好");
    }

    #[test]
    fn krc_base64_decode_pipeline() {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all("[0,100]<0,50,0>测<50,50,0>试".as_bytes())
            .unwrap();
        let mut raw = b"krc1".to_vec();
        for (i, b) in enc.finish().unwrap().iter().enumerate() {
            raw.push(b ^ crate::crypto::KRC_KEY[i % 16]);
        }
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let text = crate::crypto::decode_krc_payload(&bytes).unwrap();
        assert_eq!(krc_to_lrc(&text), "[00:00.000]测试");
    }

    #[test]
    fn rejects_dj_short_version_and_wrong_song() {
        // 实测案例：目标 269s 晴天/周杰伦，候选第一名 116s DJ 阿若版
        let dj = cand("晴天 (DJ 阿若版)", "DJ 阿若", 116_000);
        assert!(score_candidate(&dj, "晴天", "周杰伦", 269_000).is_none());

        // 实测案例：纯音乐 132s 搜出 320s 钢琴曲
        let piano = cand(
            "The Seasons Op. 37b: June - Barcarole",
            "柴可夫斯基",
            320_317,
        );
        assert!(score_candidate(&piano, "下雨声", "", 132_000).is_none());

        // 原曲候选
        let orig = cand("晴天", "周杰伦", 269_792);
        assert!(score_candidate(&orig, "晴天", "周杰伦", 269_000).unwrap() > 70.0);
    }

    #[test]
    fn verify_lrc_identity_catches_mismatch() {
        let song = Song::from_search_value(&serde_json::json!({
            "FileHash": "ABC", "SongName": "晴天", "SingerName": "周杰伦", "Duration": 269
        }))
        .unwrap();
        assert!(verify_lrc_identity(
            "[ti:晴天]\n[ar:周杰伦]\n[00:01.00]故事的小黄花",
            &song
        ));
        assert!(!verify_lrc_identity(
            "[ti:The Seasons Op. 37b: June]\n[ar:柴可夫斯基]",
            &song
        ));
        assert!(verify_lrc_identity("没有头部标签的纯歌词\n第二行", &song));
        let _ = Error::InvalidArgument("x".to_string());
    }

    #[test]
    fn lyric_time_parser() {
        assert_eq!(lrc_parse_time_tag_ms("01:02.34"), Some(62_340));
        assert_eq!(lrc_parse_time_tag_ms("00:05.006"), Some(5_006));
    }
}
