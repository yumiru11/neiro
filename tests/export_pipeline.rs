//! 下载与导出流水线的离线全链路集成测试。
//!
//! 使用真实 `ffmpeg` 生成的 MP3/FLAC/OGG/5.1 FLAC 与 JPEG/PNG/WebP 封面、本地回环 HTTP mock
//! 服务，以及真实的 `download_one`（含 `ffprobe` 探测、导出规则校验、`ffmpeg` 转码与 `lofty` 写标签）。

mod common;

use common::{
    MediaSamples, MockRequest, MockResponse, MockServer, assert_no_temp_files, ffprobe_tags,
    media_samples, mock_client, req_base_url, sample_song, song_search_item, standard_mock_router,
    strip_id3v2_len, tag_texts,
};
use lofty::prelude::{Accessor, TaggedFileExt};
use neiro::config::{ChannelMode, OutputFormat};
use neiro::downloader::{JobOverrides, download_one};
use neiro::error::Error;
use neiro::export::{build_export_plan, probe_audio};
use neiro::model::MediaProbeInfo;
use neiro::quality::{Quality, QualitySelection};
use serde_json::{Value, json};

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const H128: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const H320: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const HFLAC: &str = "cccccccccccccccccccccccccccccccc";

#[derive(Clone)]
struct PlaySpec {
    ext: &'static str,
    paths: Vec<&'static str>,
    resp_hash: Option<&'static str>,
    has_offset: bool,
}

impl PlaySpec {
    fn ok(ext: &'static str, path: &'static str) -> Self {
        Self {
            ext,
            paths: vec![path],
            resp_hash: None,
            has_offset: false,
        }
    }

    fn with_backup(mut self, backup: &'static str) -> Self {
        self.paths.push(backup);
        self
    }
}

#[derive(Default)]
struct MockOpts {
    rules: HashMap<String, PlaySpec>,
    media: HashMap<String, MockResponse>,
    lrc: Option<String>,
    cover: Vec<u8>,
    fail_cover_image_api: bool,
    lyric_override: Option<Value>,
}

async fn spawn_pipeline_mock(song: &Song, opts: MockOpts) -> MockServer {
    let song = song.clone();
    let cover = if opts.cover.is_empty() {
        MediaSamples::bytes(&media_samples().cover_png)
    } else {
        opts.cover
    };
    common::spawn_mock(move |req: &MockRequest| {
        if req.path == "/v5/url" {
            let q = req.query_param("quality").unwrap_or("");
            let req_hash = req.query_param("hash").unwrap_or("");
            let base = req_base_url(req);
            let body = if let Some(spec) = opts.rules.get(q) {
                let urls: Vec<String> = spec.paths.iter().map(|p| format!("{base}{p}")).collect();
                let mut data = json!({
                    "status": 1,
                    "hash": spec.resp_hash.unwrap_or(req_hash),
                    "extName": spec.ext,
                    "url": urls,
                    "fileSize": 163_840,
                });
                if spec.has_offset {
                    data["hash_offset"] = json!({"start_ms": 0, "end_ms": 60_000});
                }
                json!({"status": 1, "error_code": 0, "data": data})
            } else {
                json!({
                    "status": 1,
                    "error_code": 0,
                    "data": {"status": 0, "url": [], "hash": req_hash}
                })
            };
            return MockResponse::json(&body);
        }
        if let Some(m) = opts.media.get(&req.path) {
            return m.clone();
        }
        if req.path == "/container/v2/image" && opts.fail_cover_image_api {
            return MockResponse::json(&json!({"status": 1, "data": []}));
        }
        if let Some(custom_lrc) = &opts.lyric_override
            && req.path == "/v1/search"
        {
            return MockResponse::json(custom_lrc);
        }
        if let Some(r) = standard_mock_router(req, &song, &cover, opts.lrc.as_deref()) {
            return r;
        }
        MockResponse::not_found()
    })
    .await
}

use neiro::model::Song;

fn lrc_text(title: &str, artist: &str) -> String {
    format!("[ti:{title}]\n[ar:{artist}]\n[00:00.00]故事的小黄花\n[00:02.50]从出生那年就飘着\n")
}

fn good_song() -> Song {
    sample_song("晴天", "周杰伦", H128, H320, HFLAC, 10_000)
}

fn song_128_only() -> Song {
    sample_song("晴天", "周杰伦", H128, "", "", 10_000)
}

fn audio_response(bytes: &[u8], content_type: &str) -> MockResponse {
    MockResponse::bytes(200, content_type, bytes.to_vec())
}

fn list_files(dir: &Path) -> Vec<std::path::PathBuf> {
    if !dir.exists() {
        return Vec::new();
    }
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect()
}

fn media_gets(server: &MockServer) -> usize {
    server
        .snapshot_requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/media/"))
        .count()
}

fn assert_v5_urls_never_free_part(server: &MockServer) {
    let v5 = server.requests_to("/v5/url");
    assert!(!v5.is_empty(), "预期应调用过 /v5/url");
    for r in v5 {
        assert_eq!(
            r.query_param("IsFreePart"),
            Some("0"),
            "/v5/url 必须固定 IsFreePart=0，禁止请求试听片段"
        );
        assert!(r.query_param("key").is_some_and(|k| !k.is_empty()));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mp3_to_mp3_direct_keeps_audio_frames_byte_identical_and_embeds_metadata() {
    let samples = media_samples();
    let dir = TempDir::new().unwrap();
    let song = good_song();
    let src_mp3 = MediaSamples::bytes(&samples.mp3_128);

    let mut media = HashMap::new();
    media.insert(
        "/media/128.mp3".to_string(),
        audio_response(&src_mp3, "audio/mpeg"),
    );
    let mut rules = HashMap::new();
    rules.insert("128".into(), PlaySpec::ok("mp3", "/media/128.mp3"));
    let server = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules,
            media,
            lrc: Some(lrc_text("晴天", "周杰伦")),
            ..MockOpts::default()
        },
    )
    .await;

    let client = mock_client(&server, dir.path(), OutputFormat::Mp3);
    let mut ov = JobOverrides::from_config(&client.cfg);
    ov.selection = QualitySelection::One(Quality::K128);
    ov.format = OutputFormat::Mp3;
    ov.save_cover = true;

    let cancel = CancellationToken::new();
    let out = download_one(&client, &song, &ov, &|_| {}, &cancel)
        .await
        .expect("MP3 直出应成功");

    assert!(!out.transcoded, "MP3 源导出 MP3 不应转码");
    assert_eq!(out.codec, "mp3");
    assert_eq!(out.container, "mp3");
    assert!(out.tags_written);
    assert!(out.lyrics_embedded);
    assert!(out.cover_embedded);
    assert!(out.path.extension().is_some_and(|e| e == "mp3"));
    assert_v5_urls_never_free_part(&server);
    // 未登录时不请求 Auth 播放链
    assert!(server.requests_to("/tracker/v5/url").is_empty());

    // 剥离新生成的 ID3v2 头后，MPEG 音频帧必须与源文件逐字节一致（零二次转码证明）。
    let exported_bytes = std::fs::read(&out.path).unwrap();
    assert!(
        exported_bytes.starts_with(b"ID3"),
        "导出 MP3 应带 ID3v2 标签"
    );
    assert_eq!(
        strip_id3v2_len(&exported_bytes),
        strip_id3v2_len(&src_mp3),
        "MP3 直出不得改动任何音频帧字节"
    );

    let tagged = lofty::read_from_path(&out.path).unwrap();
    let tag = tagged.primary_tag().expect("MP3 应有 ID3v2 标签");
    assert_eq!(tag.title().as_deref(), Some("晴天"));
    assert_eq!(tag.artist().as_deref(), Some("周杰伦"));
    assert_eq!(tag.album().as_deref(), Some("叶惠美"));
    assert_eq!(tag.pictures().len(), 1);
    assert_eq!(
        tag.pictures()[0].mime_type(),
        Some(&lofty::picture::MimeType::Png)
    );
    let texts = tag_texts(tag);
    let raw_tags = ffprobe_tags(&out.path);
    assert_eq!(
        raw_tags.get("KUGOU_HASH").map(String::as_str),
        Some(H128),
        "应写入 KUGOU_HASH TXXX：{raw_tags:?}"
    );
    assert!(
        raw_tags
            .get("AUDIO_QUALITY")
            .is_some_and(|q| q.contains("MP3") && !q.contains("无损")),
        "AUDIO_QUALITY 应如实标注 MP3 有损：{raw_tags:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("故事的小黄花")),
        "USLT 应内嵌歌词文本"
    );

    let lrc_path = out.lrc_path.expect("应返回外挂 lrc 路径");
    assert!(lrc_path.exists());
    let lrc_disk = std::fs::read_to_string(&lrc_path).unwrap();
    assert!(lrc_disk.contains("[ti:晴天]") && lrc_disk.contains("故事的小黄花"));
    // save_cover=true 额外保存封面文件
    let cover_files: Vec<_> = list_files(out.path.parent().unwrap())
        .into_iter()
        .filter(|p| matches!(p.extension().and_then(|s| s.to_str()), Some("jpg" | "png")))
        .collect();
    assert_eq!(cover_files.len(), 1, "save_cover 应额外落盘一张封面");
    assert_no_temp_files(out.path.parent().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flac_to_flac_direct_lossless_and_flac_to_mp3_transcode_labelled_honestly() {
    let samples = media_samples();
    let flac_bytes = MediaSamples::bytes(&samples.flac);

    // 1. FLAC -> FLAC 直出
    {
        let dir = TempDir::new().unwrap();
        let mut song = good_song();
        song.hash = HFLAC.into();
        song.hashes.retain(|k, _| k == "flac");

        let mut media = HashMap::new();
        media.insert(
            "/media/flac.flac".to_string(),
            audio_response(&flac_bytes, "audio/flac"),
        );
        let mut rules = HashMap::new();
        rules.insert("flac".into(), PlaySpec::ok("flac", "/media/flac.flac"));
        let server = spawn_pipeline_mock(
            &song.clone(),
            MockOpts {
                rules,
                media,
                lrc: Some(lrc_text("晴天", "周杰伦")),
                ..MockOpts::default()
            },
        )
        .await;
        let client = mock_client(&server, dir.path(), OutputFormat::Flac);
        let mut ov = JobOverrides::from_config(&client.cfg);
        ov.selection = QualitySelection::One(Quality::Flac);
        ov.format = OutputFormat::Flac;
        let out = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
            .await
            .expect("FLAC 直出成功");
        assert!(!out.transcoded);
        assert_eq!(out.codec, "flac");
        assert_eq!(out.container, "flac");
        assert!(out.tags_written && out.lyrics_embedded && out.cover_embedded);
        assert!(
            out.actual_quality_label.contains("FLAC") && out.actual_quality_label.contains("无损")
        );
        let tagged = lofty::read_from_path(&out.path).unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(tag.title().as_deref(), Some("晴天"));
        let raw_tags = ffprobe_tags(&out.path);
        assert_eq!(raw_tags.get("KUGOU_HASH").map(String::as_str), Some(HFLAC));
        assert!(
            raw_tags
                .get("LYRICS")
                .is_some_and(|l| l.contains("故事的小黄花")),
            "Vorbis LYRICS 字段应含歌词：{raw_tags:?}"
        );
        assert_no_temp_files(out.path.parent().unwrap());
    }

    // 2. FLAC -> MP3 转码，如实标注有损编码
    {
        let dir = TempDir::new().unwrap();
        let song = good_song();
        let mut media = HashMap::new();
        media.insert(
            "/media/flac.flac".to_string(),
            audio_response(&flac_bytes, "audio/flac"),
        );
        let mut rules = HashMap::new();
        rules.insert("flac".into(), PlaySpec::ok("flac", "/media/flac.flac"));
        let server = spawn_pipeline_mock(
            &song.clone(),
            MockOpts {
                rules,
                media,
                lrc: Some(lrc_text("晴天", "周杰伦")),
                ..MockOpts::default()
            },
        )
        .await;
        let client = mock_client(&server, dir.path(), OutputFormat::Mp3);
        let mut ov = JobOverrides::from_config(&client.cfg);
        ov.selection = QualitySelection::One(Quality::Flac);
        ov.format = OutputFormat::Mp3;
        ov.bitrate = "256k".into();
        let out = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
            .await
            .expect("FLAC 转 MP3 成功");
        assert!(out.transcoded, "FLAC 源转 MP3 应标记 transcoded");
        assert_eq!(out.codec, "mp3");
        assert!(out.path.extension().is_some_and(|e| e == "mp3"));
        assert!(
            !out.path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains("FLAC")
        );
        assert!(
            out.actual_quality_label.contains("MP3") && !out.actual_quality_label.contains("无损"),
            "有损 MP3 不得冒充无损：{}",
            out.actual_quality_label
        );
        assert!(
            out.warnings
                .iter()
                .any(|w| w.contains("有损") || w.contains("MP3"))
        );
        let raw_tags = ffprobe_tags(&out.path);
        assert!(
            raw_tags
                .get("AUDIO_QUALITY")
                .is_some_and(|q| q.contains("MP3 有损"))
        );
        assert_no_temp_files(out.path.parent().unwrap());
    }
}

#[test]
fn build_export_plan_blocks_fake_lossless_and_trial_duration_typed_errors() {
    let mut cfg = neiro::config::AppConfig {
        format: OutputFormat::Flac,
        ..neiro::config::AppConfig::default()
    };
    let mut song = good_song();
    let mp3_probe = MediaProbeInfo {
        codec: "mp3".into(),
        container: "mp3".into(),
        sample_rate: 44_100,
        channels: 2,
        duration_secs: 10.0,
        bitrate: 128_000,
    };
    let err = build_export_plan(&song, Quality::K128, &mp3_probe, &cfg).unwrap_err();
    assert!(
        matches!(err, Error::FakeLossless(_)),
        "非无损音质请求 FLAC 应报 FakeLossless：{err}"
    );

    let err = build_export_plan(&song, Quality::Flac, &mp3_probe, &cfg).unwrap_err();
    assert!(
        matches!(err, Error::QualityDowngrade(_)),
        "FLAC 音质拿到 MP3 编码应报静默降级：{err}"
    );

    cfg.format = OutputFormat::Mp3;
    song.duration_ms = 269_000;
    let err = build_export_plan(&song, Quality::K128, &mp3_probe, &cfg).unwrap_err();
    assert!(matches!(err, Error::Verification(m) if m.contains("试听片段")));

    song.duration_ms = 10_000;
    let mut fake320 = mp3_probe.clone();
    fake320.bitrate = 128_000;
    let err = build_export_plan(&song, Quality::K320, &fake320, &cfg).unwrap_err();
    assert!(matches!(err, Error::QualityDowngrade(m) if m.contains("128kbps")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fake_lossless_declared_flac_but_mp3_bytes_rejected_end_to_end() {
    let samples = media_samples();
    let dir = TempDir::new().unwrap();
    let mut song = good_song();
    song.hash = HFLAC.into();
    song.hashes.retain(|k, _| k == "flac");

    let mut media = HashMap::new();
    media.insert(
        "/media/fake.flac".to_string(),
        audio_response(&MediaSamples::bytes(&samples.mp3_128), "audio/flac"),
    );
    let mut rules = HashMap::new();
    rules.insert("flac".into(), PlaySpec::ok("flac", "/media/fake.flac"));
    let server = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules,
            media,
            lrc: None,
            ..MockOpts::default()
        },
    )
    .await;

    let client = mock_client(&server, dir.path(), OutputFormat::Flac);
    let mut ov = JobOverrides::from_config(&client.cfg);
    ov.selection = QualitySelection::One(Quality::Flac);
    ov.format = OutputFormat::Flac;
    let out_dir = ov.output_dir.clone();

    let err = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect_err("伪装成 flac 扩展名的 MP3 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("有损") || msg.contains("降级") || msg.contains("无损"),
        "错误信息应解释拦截原因：{msg}"
    );
    let files = list_files(&out_dir);
    assert!(
        files
            .iter()
            .all(|p| p.extension().is_none_or(|e| e != "flac")),
        "输出目录不得留下 .flac 假无损文件：{files:?}"
    );
    assert_no_temp_files(&out_dir);

    // 接口直接声明 extName=mp3 时，在 validate_playback 阶段即拒绝，根本不下载音频
    let server2 = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([("flac".into(), PlaySpec::ok("mp3", "/media/fake.flac"))]),
            ..MockOpts::default()
        },
    )
    .await;
    let client2 = mock_client(&server2, dir.path(), OutputFormat::Flac);
    let err2 = download_one(&client2, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect_err("声明 mp3 扩展名的无损请求应在取链阶段被拒");
    assert!(matches!(err2, Error::QualityDowngrade(_)));
    assert_eq!(media_gets(&server2), 0, "取链校验失败不得下载媒体字节");
    assert_no_temp_files(&out_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hash_offset_preview_and_short_duration_trial_blocked() {
    // 1. hash_offset 非空：拒绝且不发起任何媒体 GET
    let dir = TempDir::new().unwrap();
    let song = song_128_only();
    let server = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([(
                "128".into(),
                PlaySpec {
                    has_offset: true,
                    ..PlaySpec::ok("mp3", "/media/part.mp3")
                },
            )]),
            ..MockOpts::default()
        },
    )
    .await;
    let client = mock_client(&server, dir.path(), OutputFormat::Mp3);
    let mut ov = JobOverrides::from_config(&client.cfg);
    ov.selection = QualitySelection::One(Quality::K128);
    ov.format = OutputFormat::Mp3;
    let err = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect_err("带 hash_offset 的响应必须拒绝");
    assert!(err.to_string().contains("hash_offset"), "{err}");
    assert_eq!(media_gets(&server), 0, "试听区间响应不得触发音频下载");
    assert_v5_urls_never_free_part(&server);
    assert_no_temp_files(&ov.output_dir);

    // 2. 无 hash_offset 但只有 10 秒音频、曲目预期 269 秒：ffprobe 时长校验拦截
    let samples = media_samples();
    let dir2 = TempDir::new().unwrap();
    let long_song = song_128_only();
    let mut long_song = long_song;
    long_song.duration_ms = 269_000;
    let server2 = spawn_pipeline_mock(
        &long_song,
        MockOpts {
            rules: HashMap::from([("128".into(), PlaySpec::ok("mp3", "/media/trial.mp3"))]),
            media: HashMap::from([(
                "/media/trial.mp3".into(),
                audio_response(&MediaSamples::bytes(&samples.mp3_128), "audio/mpeg"),
            )]),
            lrc: None,
            ..MockOpts::default()
        },
    )
    .await;
    let client2 = mock_client(&server2, dir2.path(), OutputFormat::Mp3);
    let mut ov2 = JobOverrides::from_config(&client2.cfg);
    ov2.selection = QualitySelection::One(Quality::K128);
    ov2.format = OutputFormat::Mp3;
    let err2 = download_one(
        &client2,
        &long_song,
        &ov2,
        &|_| {},
        &CancellationToken::new(),
    )
    .await
    .expect_err("10s 音频冒充 269s 完整曲必须被时长校验拦截");
    assert!(err2.to_string().contains("试听片段"), "{err2}");
    assert!(
        list_files(&ov2.output_dir)
            .iter()
            .all(|p| p.extension().is_none_or(|e| e != "mp3")),
        "试听拦截后不得留下 MP3"
    );
    assert_v5_urls_never_free_part(&server2);
    assert_no_temp_files(&ov2.output_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn silent_hash_switch_and_low_bitrate_320_blocked() {
    let samples = media_samples();
    // 1. 接口返回不同 hash
    let dir = TempDir::new().unwrap();
    let song = song_128_only();
    let server = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([(
                "128".into(),
                PlaySpec {
                    resp_hash: Some("ffffffffffffffffffffffffffffffff"),
                    ..PlaySpec::ok("mp3", "/media/other.mp3")
                },
            )]),
            ..MockOpts::default()
        },
    )
    .await;
    let client = mock_client(&server, dir.path(), OutputFormat::Mp3);
    let mut ov = JobOverrides::from_config(&client.cfg);
    ov.selection = QualitySelection::One(Quality::K128);
    ov.format = OutputFormat::Mp3;
    let err = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect_err("返回 hash 与请求不一致必须拒绝");
    assert!(err.to_string().contains("静默回落"), "{err}");
    assert_eq!(media_gets(&server), 0);

    // 2. 请求 320，hash 匹配但实测是 128k MP3 码率
    let dir2 = TempDir::new().unwrap();
    let song320 = sample_song("晴天", "周杰伦", H128, H320, "", 10_000);
    let mut s320_only = song320.clone();
    s320_only.hashes.retain(|k, _| k == "320");
    let server2 = spawn_pipeline_mock(
        &s320_only,
        MockOpts {
            rules: HashMap::from([("320".into(), PlaySpec::ok("mp3", "/media/fake320.mp3"))]),
            media: HashMap::from([(
                "/media/fake320.mp3".into(),
                audio_response(&MediaSamples::bytes(&samples.mp3_128), "audio/mpeg"),
            )]),
            lrc: None,
            ..MockOpts::default()
        },
    )
    .await;
    let client2 = mock_client(&server2, dir2.path(), OutputFormat::Mp3);
    let mut ov2 = JobOverrides::from_config(&client2.cfg);
    ov2.selection = QualitySelection::One(Quality::K320);
    ov2.format = OutputFormat::Mp3;
    let err2 = download_one(
        &client2,
        &s320_only,
        &ov2,
        &|_| {},
        &CancellationToken::new(),
    )
    .await
    .expect_err("128k 码率冒充 320 必须被拒绝");
    assert!(err2.to_string().contains("128kbps"), "{err2}");
    assert_no_temp_files(&ov2.output_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_url_fallback_and_html_response_rejected() {
    let samples = media_samples();
    let dir = TempDir::new().unwrap();
    let song = song_128_only();
    let mut rules = HashMap::new();
    rules.insert(
        "128".into(),
        PlaySpec::ok("mp3", "/media/broken.mp3").with_backup("/media/ok.mp3"),
    );
    let mut media = HashMap::new();
    media.insert(
        "/media/broken.mp3".into(),
        MockResponse::not_found().with_status(404),
    );
    media.insert(
        "/media/ok.mp3".into(),
        audio_response(&MediaSamples::bytes(&samples.mp3_320), "audio/mpeg"),
    );
    let server = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules,
            media,
            lrc: Some(lrc_text("晴天", "周杰伦")),
            ..MockOpts::default()
        },
    )
    .await;
    let client = mock_client(&server, dir.path(), OutputFormat::Mp3);
    let mut ov = JobOverrides::from_config(&client.cfg);
    ov.selection = QualitySelection::One(Quality::K128);
    ov.format = OutputFormat::Mp3;
    // song.hash 是 H128，即使请求 URL 对应资源是 320 样本，只要请求音质是 K128 就按 K128 规则导出；
    // 此处 song.hash_for("128") 为 H128，接口回显请求 hash，符合直链语义。
    let out = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect("主 URL 失败后应从备用 URL 成功下载");
    assert_eq!(server.requests_to("/media/broken.mp3").len(), 1);
    assert_eq!(server.requests_to("/media/ok.mp3").len(), 1);
    assert!(out.path.exists());
    assert_no_temp_files(&ov.output_dir);

    // HTTP 200 但返回 HTML 错误页
    let dir2 = TempDir::new().unwrap();
    // 累计 13 字节时应返回 Verification，不能在生成错误摘要时越界。
    let html_body = b"<html>broken!".to_vec();
    let server2 = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([("128".into(), PlaySpec::ok("mp3", "/media/html.mp3"))]),
            media: HashMap::from([(
                "/media/html.mp3".into(),
                MockResponse::bytes(200, "text/html", html_body),
            )]),
            lrc: None,
            ..MockOpts::default()
        },
    )
    .await;
    let client2 = mock_client(&server2, dir2.path(), OutputFormat::Mp3);
    let mut ov2 = JobOverrides::from_config(&client2.cfg);
    ov2.selection = QualitySelection::One(Quality::K128);
    ov2.format = OutputFormat::Mp3;
    let err = download_one(&client2, &song, &ov2, &|_| {}, &CancellationToken::new())
        .await
        .expect_err("HTML 响应必须被文件头 magic 拦截");
    assert!(err.to_string().contains("文件头不是已知音频格式"), "{err}");
    assert_no_temp_files(&ov2.output_dir);
    assert!(list_files(&ov2.output_dir).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stalling_download_cancelled_promptly_without_temp_leftovers() {
    let samples = media_samples();
    let dir = TempDir::new().unwrap();
    let song = song_128_only();
    let full = MediaSamples::bytes(&samples.mp3_320);
    let server = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([("128".into(), PlaySpec::ok("mp3", "/media/stall.mp3"))]),
            media: HashMap::from([(
                "/media/stall.mp3".into(),
                MockResponse::bytes(200, "audio/mpeg", full).stalling(2048),
            )]),
            lrc: None,
            ..MockOpts::default()
        },
    )
    .await;
    let client = mock_client(&server, dir.path(), OutputFormat::Mp3);
    let mut ov = JobOverrides::from_config(&client.cfg);
    ov.selection = QualitySelection::One(Quality::K128);
    ov.format = OutputFormat::Mp3;
    let out_dir = ov.output_dir.clone();

    let cancel = CancellationToken::new();
    let cancel_timer = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        cancel_timer.cancel();
    });

    let res = tokio::time::timeout(
        Duration::from_secs(3),
        download_one(&client, &song, &ov, &|_| {}, &cancel),
    )
    .await
    .expect("取消后应在 3 秒内立即返回（而不是等满 5 秒空闲超时）");
    assert!(
        matches!(res, Err(Error::Cancelled)),
        "应返回 Cancelled：{res:?}"
    );
    assert_no_temp_files(&out_dir);
    assert!(
        list_files(&out_dir)
            .iter()
            .all(|p| p.extension().is_none_or(|e| e != "mp3")),
        "取消后不得残留半成品 MP3"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lyric_and_cover_failures_are_non_fatal_and_never_write_wrong_lyrics() {
    let samples = media_samples();
    let dir = TempDir::new().unwrap();
    let song = song_128_only();
    let server = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([("128".into(), PlaySpec::ok("mp3", "/media/ok.mp3"))]),
            media: HashMap::from([(
                "/media/ok.mp3".into(),
                audio_response(&MediaSamples::bytes(&samples.mp3_128), "audio/mpeg"),
            )]),
            lrc: None,
            fail_cover_image_api: true,
            ..MockOpts::default()
        },
    )
    .await;
    let client = mock_client(&server, dir.path(), OutputFormat::Mp3);
    let mut ov = JobOverrides::from_config(&client.cfg);
    ov.selection = QualitySelection::One(Quality::K128);
    ov.format = OutputFormat::Mp3;
    let out = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect("歌词与封面失败不应影响音频导出");
    assert!(out.path.exists() && out.tags_written);
    assert!(!out.lyrics_embedded && out.lrc_path.is_none());
    assert!(!out.cover_embedded);
    assert!(!out.warnings.is_empty(), "应有歌词/封面缺失的非致命告警");
    let tagged = lofty::read_from_path(&out.path).unwrap();
    let tag = tagged.primary_tag().unwrap();
    assert_eq!(tag.title().as_deref(), Some("晴天"));
    assert!(tag.pictures().is_empty());
    assert_no_temp_files(&ov.output_dir);

    // 候选歌名/时长不匹配
    let dir2 = TempDir::new().unwrap();
    let wrong_cands = json!({
        "status": 200,
        "candidates": [{
            "id": "bad-1", "accesskey": "ak-bad", "song": "夜曲",
            "singer": "他人", "duration": 199_000, "contenttype": 1
        }]
    });
    let server2 = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([("128".into(), PlaySpec::ok("mp3", "/media/ok.mp3"))]),
            media: HashMap::from([(
                "/media/ok.mp3".into(),
                audio_response(&MediaSamples::bytes(&samples.mp3_128), "audio/mpeg"),
            )]),
            lrc: Some(lrc_text("夜曲", "他人")),
            lyric_override: Some(wrong_cands),
            ..MockOpts::default()
        },
    )
    .await;
    let client2 = mock_client(&server2, dir2.path(), OutputFormat::Mp3);
    let out2 = download_one(&client2, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect("错词候选被过滤后仍导出音频");
    assert!(!out2.lyrics_embedded);
    assert!(out2.lrc_path.is_none());

    // 候选摘要匹配但 LRC 内 [ti:] 指向另一首歌 -> verify_lrc_identity 拦截
    let dir3 = TempDir::new().unwrap();
    let server3 = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([("128".into(), PlaySpec::ok("mp3", "/media/ok.mp3"))]),
            media: HashMap::from([(
                "/media/ok.mp3".into(),
                audio_response(&MediaSamples::bytes(&samples.mp3_128), "audio/mpeg"),
            )]),
            lrc: Some(lrc_text("夜曲", "周杰伦")),
            ..MockOpts::default()
        },
    )
    .await;
    let client3 = mock_client(&server3, dir3.path(), OutputFormat::Mp3);
    let out3 = download_one(&client3, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect("LRC 头部不符被拒绝后仍导出音频");
    assert!(!out3.lyrics_embedded, "不得写入歌名不匹配的 LRC");
    assert!(out3.lrc_path.is_none());
    assert_no_temp_files(&ov.output_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_quality_never_falls_back_unless_enabled() {
    let samples = media_samples();
    // song 只有 128 hash，同时 mock 权益也只给 128；请求 FLAC 且导出 MP3。
    // 1) fallback=false：不允许请求 quality=128 的 /v5/url。
    let dir = TempDir::new().unwrap();
    let mut song = song_128_only();
    song.hashes.insert("flac".into(), HFLAC.into());
    let server = spawn_pipeline_mock(
        &song.clone(),
        MockOpts {
            rules: HashMap::from([("128".into(), PlaySpec::ok("mp3", "/media/128.mp3"))]),
            media: HashMap::from([(
                "/media/128.mp3".into(),
                audio_response(&MediaSamples::bytes(&samples.mp3_128), "audio/mpeg"),
            )]),
            lrc: None,
            ..MockOpts::default()
        },
    )
    .await;
    let client = mock_client(&server, dir.path(), OutputFormat::Mp3);
    let mut ov = JobOverrides::from_config(&client.cfg);
    ov.selection = QualitySelection::One(Quality::Flac);
    ov.format = OutputFormat::Mp3;
    ov.fallback = false;

    let err = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect_err("默认不允许从指定 FLAC 音质静默降档到 128");
    assert!(matches!(err, Error::NotAuthorized(_)));
    let v5 = server.requests_to("/v5/url");
    assert!(!v5.is_empty());
    assert!(
        v5.iter().all(|r| r.query_param("quality") == Some("flac")),
        "未开 fallback 时所有取链请求都只能是 flac：{v5:?}"
    );
    assert_eq!(media_gets(&server), 0, "flac 未取到直链时不应下载 128 音频");

    // 2) fallback=true（非 strict）且 format=mp3：允许按规则回退到 128 并明确告警。
    ov.fallback = true;
    let out = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
        .await
        .expect("开启 fallback 后应可回退到可用音质导出 MP3");
    assert_eq!(out.quality_param, "128");
    assert_eq!(out.codec, "mp3");
    assert!(
        out.warnings
            .iter()
            .any(|w| w.contains("回退") || w.contains("实际导出音质")),
        "回退导出必须给出显式告警：{:?}",
        out.warnings
    );
    assert!(
        server
            .requests_to("/v5/url")
            .iter()
            .any(|r| r.query_param("quality") == Some("128"))
    );
    assert_v5_urls_never_free_part(&server);
    assert_no_temp_files(&ov.output_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flac_51_downmix_and_webp_cover_normalized_to_png() {
    let samples = media_samples();
    let flac51 = MediaSamples::bytes(&samples.flac_51);
    let webp = MediaSamples::bytes(&samples.cover_webp);

    for (mode, expected_ch, expect_transcode) in [
        (ChannelMode::Stereo, 2, true),
        (ChannelMode::Source, 6, false),
    ] {
        let dir = TempDir::new().unwrap();
        let mut song = sample_song("全景声测试", "周杰伦", H128, "", HFLAC, 10_000);
        song.hash = HFLAC.into();
        song.hashes.retain(|k, _| k == "flac");
        let server = spawn_pipeline_mock(
            &song.clone(),
            MockOpts {
                rules: HashMap::from([("flac".into(), PlaySpec::ok("flac", "/media/51.flac"))]),
                media: HashMap::from([(
                    "/media/51.flac".into(),
                    audio_response(&flac51, "audio/flac"),
                )]),
                lrc: Some(lrc_text("全景声测试", "周杰伦")),
                cover: webp.clone(),
                ..MockOpts::default()
            },
        )
        .await;
        let client = mock_client(&server, dir.path(), OutputFormat::Flac);
        let mut ov = JobOverrides::from_config(&client.cfg);
        ov.selection = QualitySelection::One(Quality::Flac);
        ov.format = OutputFormat::Flac;
        ov.channels = mode;
        let out = download_one(&client, &song, &ov, &|_| {}, &CancellationToken::new())
            .await
            .expect("5.1 FLAC 导出应成功");
        assert_eq!(out.channels, expected_ch, "声道数不符合预期");
        assert_eq!(out.channels_downmixed, expect_transcode);
        assert_eq!(out.transcoded, expect_transcode);
        assert_eq!(out.codec, "flac");
        assert!(out.cover_embedded, "WebP 封面应转为 PNG 后成功内嵌");
        let tagged = lofty::read_from_path(&out.path).unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(tag.pictures().len(), 1);
        assert!(tag.pictures()[0].data().starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_no_temp_files(out.path.parent().unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_parsing_and_probe_helpers_consistent() {
    // 确保公共测试夹具的搜索 JSON 与实际 Song 解析器兼容（防止 mock 字段名与生产解析漂移）。
    let song = good_song();
    let v = song_search_item(&song);
    let parsed = Song::from_search_value(&v).expect("song_search_item 应能被生产解析器解析");
    assert_eq!(parsed.title, "晴天");
    assert_eq!(parsed.artist, "周杰伦");
    assert_eq!(parsed.hash, H128);
    assert_eq!(parsed.hash_for("flac"), Some(HFLAC));
    assert_eq!(parsed.duration_ms, 10_000);
    let p = probe_audio(&media_samples().flac).await.unwrap();
    assert_eq!(p.codec, "flac");
}
