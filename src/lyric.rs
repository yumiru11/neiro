//! 歌词解码、KRC→LRC 转换、候选打分与错配拦截。
//!
//! 候选匹配使用版本、标题、歌手和已知时长，并在下载后检查已有的 LRC 标头。

use crate::api::KugouClient;
use crate::api::LyricCandidate;
use crate::error::{Error, Result};
use crate::model::{ResolvedLyrics, Song};
use crate::tf;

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
        // 剥除行首时间戳与 [ti:..] 等字母键元数据标签，保留 [副歌] 等结构标记及后续正文
        loop {
            if !rest.starts_with('[') {
                break;
            }
            let Some(close) = rest.find(']') else { break };
            let tag = &rest[1..close];
            let is_metadata = tag.split_once(':').is_some_and(|(key, _)| {
                !key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic())
            });
            if lrc_parse_time_tag_ms(tag).is_some() || is_metadata {
                rest = rest[close + 1..].trim_start();
            } else {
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

// 同组视为同一版本标记；不同组之间同时出现差异才判为版本冲突
const VERSION_MARKER_GROUPS: &[&[&str]] = &[
    &["dj"],
    &["remix"],
    &["live", "现场"],
    &["伴奏", "karaoke", "instrumental"],
    &["翻唱", "cover"],
    &["剪辑"],
    &["铃声"],
    &["片段"],
    &["慢速"],
    &["加速", "sped"],
    &["remake"],
    &["demo"],
    &["清唱"],
    &["合唱版"],
];

fn has_extra_version_marker(target: &str, candidate: &str) -> bool {
    let contains = |text: &str, marker: &str| {
        let text = text.to_lowercase();
        if marker.is_ascii() {
            text.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word == marker)
        } else {
            text.contains(marker)
        }
    };
    VERSION_MARKER_GROUPS.iter().any(|group| {
        let target_has = group.iter().any(|m| contains(target, m));
        let cand_has = group.iter().any(|m| contains(candidate, m));
        target_has != cand_has
    })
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
    if has_extra_version_marker(title, &cand.song) {
        return None;
    }
    let duration_difference =
        (duration_ms > 0 && cand.duration_ms > 0).then(|| duration_ms.abs_diff(cand.duration_ms));
    let title_score = text_similarity(title, &cand.song);
    let artist_score = artist_similarity(artist, &cand.singer);
    let bonus = match duration_difference {
        Some(diff) if diff <= 8000 && title_score >= 0.55 && artist_score >= 0.5 => {
            (1.0 - diff as f64 / 12_000.0) * 15.0
        }
        None if title_score >= 0.85 && artist_score >= 0.85 => 0.0,
        _ => return None,
    };
    Some(title_score * 60.0 + artist_score * 25.0 + bonus)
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
        if ts < 0.4 || has_extra_version_marker(&song.title, &ti) {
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
    let artist = song
        .artist
        .split(['、', '/', ',', '，'])
        .next()
        .unwrap_or("")
        .trim();
    let keyword = format!("{artist} {}", song.title);
    let mut tried = std::collections::HashSet::new();
    let mut last_error = None;
    for (label, hash, term, man) in [
        ("hash", song.hash.as_str(), "", "yes"),
        ("keyword", "", keyword.trim(), "no"),
    ] {
        if label == "keyword" && term.is_empty() {
            continue;
        }
        let candidates = match client
            .lyric_search(hash, song.duration_ms, term, song.album_audio_id, man)
            .await
        {
            Ok(candidates) => candidates,
            Err(e @ Error::SsaRequired(_)) => return Err(e),
            Err(e) => {
                last_error = Some(e);
                continue;
            }
        };
        for (score, candidate) in rank_candidates(&candidates, song).into_iter().take(4) {
            if tried.len() >= 6
                || !tried.insert((candidate.id.clone(), candidate.accesskey.clone()))
            {
                continue;
            }
            let mut chosen = None;
            for format in ["lrc", "krc"] {
                match client
                    .lyric_download(&candidate.id, &candidate.accesskey, format)
                    .await
                {
                    Ok(dl)
                        if !strip_lrc_timestamps(&dl.lrc).trim().is_empty()
                            && verify_lrc_identity(&dl.lrc, song) =>
                    {
                        chosen = Some(dl);
                        break;
                    }
                    Ok(_) => {}
                    Err(e @ Error::SsaRequired(_)) => return Err(e),
                    Err(e) => last_error = Some(e),
                }
            }
            let Some(dl) = chosen else {
                continue;
            };
            let lrc = dl.lrc.trim().to_owned();
            let plain_text = strip_lrc_timestamps(&lrc);
            let raw_krc = if !need_krc {
                None
            } else if dl.raw_krc.is_some() {
                dl.raw_krc
            } else {
                match client
                    .lyric_download(&candidate.id, &candidate.accesskey, "krc")
                    .await
                {
                    Ok(krc)
                        if verify_lrc_identity(&krc.lrc, song)
                            && normalize_text(&strip_lrc_timestamps(&krc.lrc))
                                == normalize_text(&plain_text) =>
                    {
                        krc.raw_krc
                    }
                    Err(e @ Error::SsaRequired(_)) => return Err(e),
                    _ => None,
                }
            };
            return Ok(Some(ResolvedLyrics {
                lrc,
                plain_text,
                raw_krc,
                matched_song: candidate.song.clone(),
                matched_singer: candidate.singer.clone(),
                matched_duration_ms: candidate.duration_ms,
                source_label: label.to_owned(),
                score,
            }));
        }
    }
    match last_error {
        Some(e) => Err(e),
        None => Ok(None),
    }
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
    if sec >= 60 {
        return None;
    }
    min.checked_mul(60_000)?.checked_add(sec * 1_000 + ms)
}

/// 将 KRC 文本编码为酷狗客户端通用的二进制 `.krc` 文件内容（`krc1` + 循环异或 + zlib）。
pub fn encode_krc(krc_text: &str) -> Result<Vec<u8>> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(krc_text.as_bytes())
        .map_err(|e| Error::Crypto(tf!("domain.lyric.krc_compress_failed", "error" => e)))?;
    let compressed = enc
        .finish()
        .map_err(|e| Error::Crypto(tf!("domain.lyric.krc_compress_finish_failed", "error" => e)))?;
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
    }

    #[test]
    fn missing_candidate_duration_has_no_match_bonus() {
        let known = cand("Paper Sky", "Fixture Band", 100_000);
        let unknown = cand("Paper Sky", "Fixture Band", 0);
        let score = |item: &LyricCandidate| {
            score_candidate(item, "Paper Sky", "Fixture Band", 100_000).unwrap()
        };
        assert!(score(&known) > score(&unknown));
        assert!(score_candidate(&known, "Paper Sky (Live)", "Fixture Band", 100_000).is_none());
        assert!(!has_extra_version_marker("Deliver", "Deliver (2020)"));
    }

    #[test]
    fn lyric_time_parser() {
        assert_eq!(lrc_parse_time_tag_ms("01:02.34"), Some(62_340));
        assert_eq!(lrc_parse_time_tag_ms("00:05.006"), Some(5_006));
    }

    #[test]
    fn strip_lrc_timestamps_keeps_section_tags_and_lyric_body() {
        let lrc = "[ti:晴天]\n[ar:周杰伦]\n[offset:0]\n[00:01.00][副歌]故事的小黄花\n\
                   [00:02.50][Verse 2]从出生那年就飘着\n[00:03.00][01:02.00]前奏后第一句\n纯文本行\n";
        assert_eq!(
            strip_lrc_timestamps(lrc),
            "[副歌]故事的小黄花\n[Verse 2]从出生那年就飘着\n前奏后第一句\n纯文本行"
        );
    }

    #[test]
    fn version_marker_synonyms_share_group_but_distinct_versions_differ() {
        for (a, b) in [
            ("晴天 (Live)", "晴天 (现场)"),
            ("晴天 (现场)", "晴天 (Live)"),
            ("晴天 (翻唱)", "晴天 (Cover)"),
            ("晴天 (Cover)", "晴天 (翻唱)"),
            ("晴天 (伴奏)", "晴天 (Karaoke)"),
            ("晴天 (Instrumental)", "晴天 (伴奏)"),
            ("晴天 (加速)", "晴天 (Sped Up)"),
        ] {
            assert!(
                !has_extra_version_marker(a, b),
                "同义版本标记不应互斥：{a} vs {b}"
            );
        }
        for (a, b) in [
            ("晴天", "晴天 (Live)"),
            ("晴天 (Live)", "晴天 (翻唱)"),
            ("晴天 (Live)", "晴天 (DJ)"),
            ("晴天 (加速)", "晴天 (慢速)"),
        ] {
            assert!(
                has_extra_version_marker(a, b),
                "不同版本标记仍应拦截：{a} vs {b}"
            );
        }
    }

    #[test]
    fn score_candidate_rejects_low_title_score_despite_small_duration_diff() {
        let low_title = cand("bbbbbbb1111", "周杰伦", 99_000);
        let ts = text_similarity("aaaa1111111", &low_title.song);
        assert!(
            (0.40..0.55).contains(&ts),
            "测试构造的标题相似度应落在 [0.40, 0.55)：{ts}"
        );
        assert!(
            score_candidate(&low_title, "aaaa1111111", "周杰伦", 100_000).is_none(),
            "标题相似度不足 0.55 不应因时长差小而放行"
        );
        let close = cand("晴天", "周杰伦", 99_500);
        assert!(score_candidate(&close, "晴天", "周杰伦", 100_000).is_some());
    }
}
