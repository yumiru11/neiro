//! CLI 二进制端到端测试：通过 `CARGO_BIN_EXE_neiro` 启动真实子进程，对接本地离线 mock 服务。

mod common;

use common::{
    MediaSamples, MockRequest, MockResponse, MockServer, assert_no_temp_files, ffprobe_tags,
    media_samples, sample_song, song_search_item, standard_mock_router,
};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

const H128: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const H320: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const HFLAC: &str = "cccccccccccccccccccccccccccccccc";
const LRC: &str = "[ti:晴天]\n[ar:周杰伦]\n[00:00.00]故事的小黄花\n[00:02.50]从出生那年就飘着\n";

fn two_songs() -> Vec<neiro::model::Song> {
    let s1 = sample_song("晴天", "周杰伦", H128, H320, HFLAC, 10_000);
    let mut s2 = sample_song(
        "稻香",
        "周杰伦",
        "dddddddddddddddddddddddddddddddd",
        "",
        "",
        10_000,
    );
    s2.album_audio_id = 32_100_651;
    s2.mix_song_id = 32_100_651;
    vec![s1, s2]
}

async fn spawn_cli_mock(songs: Vec<neiro::model::Song>) -> MockServer {
    let samples = media_samples();
    let mp3_128 = MediaSamples::bytes(&samples.mp3_128);
    let flac_bytes = MediaSamples::bytes(&samples.flac);
    let cover = MediaSamples::bytes(&samples.cover_jpg);
    let default_song = songs[0].clone();

    common::spawn_mock(move |req: &MockRequest| {
        let base = common::req_base_url(req);
        match req.path.as_str() {
            "/v2/search/song" => {
                let items: Vec<Value> = songs.iter().map(song_search_item).collect();
                return MockResponse::json(&json!({
                    "status": 1,
                    "data": {"lists": items, "total": items.len()}
                }));
            }
            "/v5/url" => {
                let q = req.query_param("quality").unwrap_or("");
                let h = req.query_param("hash").unwrap_or("");
                let (ext, path) = match q {
                    "flac" => ("flac", "/media/flac.flac"),
                    "320" => ("mp3", "/media/320.mp3"),
                    _ => ("mp3", "/media/128.mp3"),
                };
                let _ = h;
                return MockResponse::json(&json!({
                    "status": 1,
                    "error_code": 0,
                    "data": {"status": 1, "hash": h, "extName": ext, "url": [format!("{base}{path}")]}
                }));
            }
            "/media/128.mp3" | "/media/320.mp3" => {
                return MockResponse::bytes(200, "audio/mpeg", mp3_128.clone());
            }
            "/media/flac.flac" => {
                return MockResponse::bytes(200, "audio/flac", flac_bytes.clone());
            }
            _ => {}
        }
        if let Some(r) = standard_mock_router(req, &default_song, &cover, Some(LRC)) {
            return r;
        }
        MockResponse::not_found()
    })
    .await
}

fn global_args(server: &MockServer, session_file: &Path, platform: &str) -> Vec<String> {
    let mut v = vec![
        "--platform".into(),
        platform.into(),
        "--session-file".into(),
        session_file.display().to_string(),
    ];
    for ep in [
        "gateway",
        "login",
        "qr_login",
        "user_service",
        "lyrics",
        "vip",
        "cover",
    ] {
        v.push("--endpoint".into());
        v.push(format!("{ep}={}", server.base_url));
    }
    v
}

async fn run_neiro(
    args: Vec<String>,
    extra_env: Vec<(String, String)>,
    cwd: &Path,
) -> std::process::Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_neiro"));
    cmd.kill_on_drop(true)
        .args(&args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (key, _) in std::env::vars_os() {
        if common::is_test_env_override(&key) {
            cmd.env_remove(key);
        }
    }
    cmd.envs(extra_env);
    tokio::time::timeout(std::time::Duration::from_secs(45), cmd.output())
        .await
        .expect("neiro 子进程超时")
        .expect("执行 neiro 子进程")
}

fn envs_for(dir: &Path, session: &Path) -> Vec<(String, String)> {
    vec![
        ("HOME".to_string(), dir.display().to_string()),
        (
            "XDG_CONFIG_HOME".to_string(),
            dir.join(".config").display().to_string(),
        ),
        (
            "NEIRO_SESSION_FILE".to_string(),
            session.display().to_string(),
        ),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn search_json_includes_hashes_and_signed_requests_use_platform_appid() {
    let server = spawn_cli_mock(two_songs()).await;
    let dir = TempDir::new().unwrap();
    let session = dir.path().join("sess/session.json");
    let mut args = global_args(&server, &session, "lite");
    args.extend(["search", "晴天", "-n", "5", "--json"].map(str::to_string));
    let out = run_neiro(args, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        out.status.success(),
        "search 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: Value = serde_json::from_str(&stdout).expect("search --json stdout 应为纯 JSON 数组");
    let arr = v.as_array().expect("JSON 数组");
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["title"], "晴天");
    assert_eq!(arr[0]["artist"], "周杰伦");
    assert_eq!(arr[0]["hashes"]["flac"], HFLAC);

    let reqs = server.requests_to("/v2/search/song");
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert_eq!(
        r.query_param("appid"),
        Some("3116"),
        "概念版搜索应使用 appid=3116"
    );
    assert_eq!(r.query_param("keyword"), Some("晴天"));
    assert!(
        r.query_param("signature").is_some_and(|s| !s.is_empty()),
        "必须带签名"
    );

    // 标准版平台 appid=1005
    let mut args_std = global_args(&server, &session, "standard");
    args_std.extend(["search", "晴天", "--json"].map(str::to_string));
    let out_std = run_neiro(args_std, envs_for(dir.path(), &session), dir.path()).await;
    assert!(out_std.status.success());
    assert_eq!(
        server
            .requests_to("/v2/search/song")
            .last()
            .unwrap()
            .query_param("appid"),
        Some("1005")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_by_query_index_and_by_hash_and_dry_run_and_privilege() {
    let server = spawn_cli_mock(two_songs()).await;
    let dir = TempDir::new().unwrap();
    let session = dir.path().join("session.json");
    let out_dir = dir.path().join("downloads");

    // 1. 关键词 + --index 1 + 128 MP3 直出，内嵌封面/歌词/标签并写同名 lrc 和额外封面
    let mut args = global_args(&server, &session, "lite");
    args.extend(
        [
            "download",
            "晴天",
            "--index",
            "1",
            "--quality",
            "128",
            "--format",
            "mp3",
            "-o",
            &out_dir.display().to_string(),
            "--save-cover",
            "--template",
            "{artist} - {title}",
        ]
        .map(str::to_string),
    );
    let out = run_neiro(args, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        out.status.success(),
        "download 失败：\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("原编码直出") && stdout.contains("汇总：成功 1"),
        "{stdout}"
    );
    let mp3_path = out_dir.join("周杰伦 - 晴天.mp3");
    assert!(mp3_path.exists());
    assert!(out_dir.join("周杰伦 - 晴天.lrc").exists());
    assert!(
        out_dir.join("周杰伦 - 晴天.jpg").exists(),
        "--save-cover 应落盘封面"
    );
    let tags = ffprobe_tags(&mp3_path);
    assert_eq!(tags.get("TITLE").map(String::as_str), Some("晴天"));
    assert_eq!(tags.get("ARTIST").map(String::as_str), Some("周杰伦"));
    assert_eq!(tags.get("KUGOU_HASH").map(String::as_str), Some(H128));
    assert_no_temp_files(&out_dir);

    // 2. --hash 直接下载（不经过搜索）
    let hash_dir = dir.path().join("by_hash");
    let mut args2 = global_args(&server, &session, "lite");
    args2.extend(
        [
            "download",
            "--hash",
            H128,
            "--quality",
            "128",
            "--format",
            "mp3",
            "--no-cover",
            "--no-lrc",
            "-o",
            &hash_dir.display().to_string(),
        ]
        .map(str::to_string),
    );
    let out2 = run_neiro(args2, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        out2.status.success(),
        "按 hash 下载失败：{}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        server.requests_to("/v2/search/song").len(),
        1,
        "--hash 不应触发新搜索"
    );
    assert_eq!(
        std::fs::read_dir(&hash_dir).unwrap().count(),
        1,
        "关闭 lrc/封面后只应产出 1 个 MP3"
    );

    // 3. --dry-run 只解析直链，不下载媒体
    let before_media = server
        .snapshot_requests()
        .iter()
        .filter(|r| r.path.starts_with("/media/"))
        .count();
    let mut args3 = global_args(&server, &session, "lite");
    args3.extend(
        [
            "download",
            "晴天",
            "--dry-run",
            "--quality",
            "flac",
            "--format",
            "flac",
        ]
        .map(str::to_string),
    );
    let out3 = run_neiro(args3, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        out3.status.success(),
        "dry-run 失败：{}",
        String::from_utf8_lossy(&out3.stderr)
    );
    assert!(String::from_utf8_lossy(&out3.stdout).contains("[可解析]"));
    assert!(
        !String::from_utf8_lossy(&out3.stdout).contains("signature="),
        "dry-run 打印不得泄露完整带签名 URL"
    );
    let after_media = server
        .snapshot_requests()
        .iter()
        .filter(|r| r.path.starts_with("/media/"))
        .count();
    assert_eq!(before_media, after_media, "dry-run 不得下载任何媒体字节");

    // 4. privilege --hash --json
    let mut args4 = global_args(&server, &session, "lite");
    args4.extend(["privilege", "--hash", H128, "--json"].map(str::to_string));
    let out4 = run_neiro(args4, envs_for(dir.path(), &session), dir.path()).await;
    assert!(out4.status.success());
    let pv: Value = serde_json::from_slice(&out4.stdout).unwrap();
    assert!(pv["qualities"].as_array().is_some_and(|a| !a.is_empty()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn status_init_config_logout_and_non_tty_fallback() {
    let server = spawn_cli_mock(two_songs()).await;
    let dir = TempDir::new().unwrap();
    let session = dir.path().join("session.json");

    // 非 TTY 无子命令：应提示并以非零退出码结束，不启动 TUI 卡死也不假装成功
    let args = global_args(&server, &session, "lite");
    let out = run_neiro(args, envs_for(dir.path(), &session), dir.path()).await;
    assert_eq!(
        out.status.code(),
        Some(1),
        "非 TTY 无子命令应返回退出码 1：stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("当前非交互式终端，未启动 TUI"));

    // status --offline --json
    let mut sargs = global_args(&server, &session, "lite");
    sargs.extend(["status", "--offline", "--json"].map(str::to_string));
    let sout = run_neiro(sargs, envs_for(dir.path(), &session), dir.path()).await;
    assert!(sout.status.success());
    let sv: Value = serde_json::from_slice(&sout.stdout).unwrap();
    assert_eq!(sv["platform"], "lite");
    assert_eq!(sv["logged_in"], false);

    // init-config 应写入 --platform 指定的平台，并支持防误覆盖 --force
    let cfg_path = dir.path().join("custom.toml");
    let mut iargs = global_args(&server, &session, "lite");
    iargs.extend(["init-config", "--path", &cfg_path.display().to_string()].map(str::to_string));
    let iout = run_neiro(iargs.clone(), envs_for(dir.path(), &session), dir.path()).await;
    assert!(iout.status.success() && cfg_path.exists());
    let loaded = neiro::config::AppConfig::load(Some(&cfg_path)).unwrap();
    assert!(loaded.concurrency >= 1);
    assert_eq!(
        loaded.platform,
        neiro::platform::Platform::Lite,
        "init-config 应写入命令行指定的 --platform lite"
    );

    let iout2 = run_neiro(iargs.clone(), envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        !iout2.status.success(),
        "不加 --force 重复 init-config 应报错"
    );
    let mut iforce = iargs;
    iforce.push("--force".into());
    let iout3 = run_neiro(iforce, envs_for(dir.path(), &session), dir.path()).await;
    assert!(iout3.status.success(), "--force 应允许覆盖配置");

    // logout 未登录提示
    let mut largs = global_args(&server, &session, "lite");
    largs.push("logout".into());
    let lout = run_neiro(largs, envs_for(dir.path(), &session), dir.path()).await;
    assert!(lout.status.success());
    assert!(String::from_utf8_lossy(&lout.stdout).contains("本来就没有登录凭证"));
}

#[test]
fn channel_mode_toml_and_cli_parse_are_consistent() {
    use neiro::config::{AppConfig, ChannelMode};
    use std::str::FromStr;

    let cfg = AppConfig {
        channels: ChannelMode::Stereo,
        ..AppConfig::default()
    };
    let text = toml::to_string(&cfg).unwrap();
    assert!(
        text.contains("channels = \"stereo\""),
        "序列化使用规范名 stereo：{text}"
    );
    let roundtrip: AppConfig = toml::from_str(&text).unwrap();
    assert_eq!(roundtrip.channels, ChannelMode::Stereo);

    for (alias, expected) in [
        ("source", ChannelMode::Source),
        ("stereo", ChannelMode::Stereo),
        ("2", ChannelMode::Stereo),
        ("src", ChannelMode::Source),
        ("2ch", ChannelMode::Stereo),
    ] {
        assert_eq!(ChannelMode::from_str(alias).unwrap(), expected);
        let toml_text = text.replace("channels = \"stereo\"", &format!("channels = \"{alias}\""));
        let parsed: AppConfig = toml::from_str(&toml_text).unwrap_or_else(|e| {
            panic!("配置文件也应接受声道值 {alias}（与 --channels 一致）：{e}")
        });
        assert_eq!(parsed.channels, expected, "配置值 {alias} 解析结果不符");
    }
    let err = ChannelMode::from_str("bogus").unwrap_err();
    assert!(
        err.contains("source") && err.contains("stereo"),
        "错误提示应列出规范可选值：{err}"
    );
}

#[test]
fn proxy_blank_overrides_and_env_are_consistent_direct() {
    let mut cfg = neiro::config::AppConfig::default();
    cfg.apply_env_and_overrides(&[], Some("   ")).unwrap();
    assert_eq!(
        cfg.proxy.as_deref(),
        Some(""),
        "--proxy 空白串应归一化为显式直连 Some(\"\")"
    );
    let mut cfg2 = neiro::config::AppConfig {
        proxy: Some("http://127.0.0.1:7890".into()),
        ..Default::default()
    };
    cfg2.apply_env_and_overrides(&[], Some("")).unwrap();
    assert_eq!(
        cfg2.proxy.as_deref(),
        Some(""),
        "--proxy \"\" 应覆盖已有代理并强制直连"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn proxy_env_empty_overrides_system_proxy_in_child_process() {
    let server = spawn_cli_mock(two_songs()).await;
    let dir = TempDir::new().unwrap();
    let session = dir.path().join("session.json");

    for env_val in ["", "   "] {
        let mut args = global_args(&server, &session, "lite");
        args.extend(["search", "晴天", "-n", "1"].map(str::to_string));
        let mut envs = envs_for(dir.path(), &session);
        for k in ["HTTP_PROXY", "http_proxy"] {
            envs.push((k.to_string(), "http://127.0.0.1:1".to_string()));
        }
        for k in ["NO_PROXY", "no_proxy"] {
            envs.push((k.to_string(), String::new()));
        }
        envs.push(("NEIRO_PROXY".to_string(), env_val.to_string()));
        let out = run_neiro(args, envs, dir.path()).await;
        assert!(
            out.status.success(),
            "NEIRO_PROXY={env_val:?}（空白串）应表示强制直连并绕过 HTTP_PROXY：{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn send_json_non_json_response_reports_real_endpoint() {
    let server = common::spawn_mock(|req: &MockRequest| {
        if req.path == "/v2/search/song" {
            return MockResponse::bytes(200, "application/json", b"not a json body".to_vec());
        }
        MockResponse::not_found()
    })
    .await;
    let dir = TempDir::new().unwrap();
    let session = dir.path().join("session.json");
    let mut args = global_args(&server, &session, "lite");
    args.extend(["search", "晴天", "-n", "1"].map(str::to_string));
    let out = run_neiro(args, envs_for(dir.path(), &session), dir.path()).await;
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("/v2/search/song") && !stderr.contains("response:"),
        "JSON 解析错误应报告真实请求端点而非笼统 response：{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_timeout_is_honored_without_silent_minimum_ten_seconds() {
    let server = common::spawn_mock(|req: &MockRequest| match req.path.as_str() {
        "/risk/v3/r_register_dev" => {
            MockResponse::json(&json!({"status": 1, "error_code": 0, "data": {"dfid": "mock-df"}}))
        }
        "/v2/qrcode" => MockResponse::json(
            &json!({"status": 1, "error_code": 0, "data": {"qrcode": "tiny-timeout-key"}}),
        ),
        "/v2/get_userinfo_qrcode" => {
            MockResponse::json(&json!({"status": 1, "error_code": 0, "data": {"status": 2}}))
        }
        _ => MockResponse::not_found(),
    })
    .await;
    let dir = TempDir::new().unwrap();
    let session = dir.path().join("session.json");

    let mut zero_args = global_args(&server, &session, "lite");
    zero_args.extend(["login", "--timeout", "0"].map(str::to_string));
    let zout = run_neiro(zero_args, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        !zout.status.success(),
        "--timeout 0 应明确报错而不是静默改值"
    );
    assert!(
        String::from_utf8_lossy(&zout.stderr).contains("必须大于 0"),
        "超时不合法错误信息应说明必须大于 0：{}",
        String::from_utf8_lossy(&zout.stderr)
    );
    assert!(
        server.requests_to("/v2/qrcode").is_empty(),
        "--timeout 0 不应创建二维码"
    );

    let mut one_args = global_args(&server, &session, "lite");
    one_args.extend(["login", "--timeout", "1"].map(str::to_string));
    let started = std::time::Instant::now();
    let out = run_neiro(one_args, envs_for(dir.path(), &session), dir.path()).await;
    let elapsed = started.elapsed();
    assert!(!out.status.success(), "1 秒内未确认扫码应按超时失败退出");
    assert!(
        elapsed < std::time::Duration::from_secs(6),
        "--timeout 1 实际等待了 {elapsed:?}（疑似被静默抬升到 10s）"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("超时"),
        "stderr 应提示扫码超时：{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_qr_login_isolates_platforms_sets_0600_and_never_leaks_token() {
    let lite_token = "LITE_SUPER_SECRET_TOKEN_9f8e7d6c5b";
    let std_token = "STD_SUPER_SECRET_TOKEN_1a2b3c4d5e";
    let qr_seq = AtomicUsize::new(0);
    let lite_polls = AtomicUsize::new(0);
    let std_polls = AtomicUsize::new(0);

    let server = common::spawn_mock(move |req: &MockRequest| {
        match req.path.as_str() {
            "/risk/v3/r_register_dev" => {
                assert_eq!(req.method, "POST");
                MockResponse::json(&json!({
                    "status": 1, "error_code": 0, "data": {"dfid": "mock-dfid-12345"}
                }))
            }
            "/v2/qrcode" => {
                assert_eq!(req.query_param("appid"), Some("1001"));
                assert_eq!(req.query_param("type"), Some("1"));
                assert_eq!(req.query_param("plat"), Some("4"));
                assert!(req.query_param("signature").is_some_and(|s| !s.is_empty()));
                let qt = req.query_param("qrcode_txt").unwrap_or("");
                let key = if qt.contains("appid=3116") {
                    "qr-key-lite"
                } else if qt.contains("appid=1005") {
                    "qr-key-std"
                } else {
                    panic!("qrcode_txt 平台 appid 异常：{qt}");
                };
                let _ = qr_seq.fetch_add(1, Ordering::SeqCst);
                MockResponse::json(&json!({
                    "status": 1, "error_code": 0, "data": {"qrcode": key}
                }))
            }
            "/v2/get_userinfo_qrcode" => {
                let key = req.query_param("qrcode").unwrap_or("");
                let expected_appid = match key {
                    "qr-key-lite" => "3116",
                    "qr-key-std" => "1005",
                    _ => panic!("扫码轮询使用了未知的测试二维码"),
                };
                assert_eq!(req.query_param("appid"), Some(expected_appid));
                assert!(req.query_param("signature").is_some_and(|s| !s.is_empty()));
                assert!(req.query_param("dev").is_some_and(|s| !s.is_empty()));
                let n = if key == "qr-key-lite" {
                    lite_polls.fetch_add(1, Ordering::SeqCst)
                } else {
                    std_polls.fetch_add(1, Ordering::SeqCst)
                };
                if key == "qr-key-lite" {
                    if n == 0 {
                        return MockResponse::json(&json!({"status": 1, "data": {"status": 2}}));
                    }
                    return MockResponse::json(&json!({
                        "status": 1,
                        "data": {"status": 4, "token": lite_token, "userid": 424242, "t1": "lite-t1-secret"}
                    }));
                }
                MockResponse::json(&json!({
                    "status": 1,
                    "data": {"status": 4, "token": std_token, "userid": 888888}
                }))
            }
            "/v1/get_union_vip" => {
                if req.query_param("appid") == Some("3116") {
                    assert_eq!(req.query_param("token"), Some(lite_token));
                    assert_eq!(req.query_param("userid"), Some("424242"));
                    return MockResponse::json(&json!({"status": 0, "error_code": 20017}));
                }
                assert_eq!(req.query_param("appid"), Some("1005"));
                assert_eq!(req.query_param("token"), Some(std_token));
                MockResponse::json(&json!({
                    "status": 1, "data": {"vip_type": 1, "busi_vip": []}
                }))
            }
            _ => MockResponse::not_found(),
        }
    })
    .await;

    let dir = TempDir::new().unwrap();
    let session = dir.path().join("nested/session.json");
    let qr_png = dir.path().join("lite-qr.png");

    // 1. 概念版扫码登录
    let mut args = global_args(&server, &session, "lite");
    args.extend(
        [
            "login",
            "--timeout",
            "20",
            "--qr-png",
            &qr_png.display().to_string(),
        ]
        .map(str::to_string),
    );
    let out = run_neiro(args, envs_for(dir.path(), &session), dir.path()).await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "Lite 登录失败：\n{stdout}\n{stderr}");
    assert!(
        stdout.contains("登录成功") && stdout.contains("424242"),
        "{stdout}"
    );
    assert!(
        stderr.contains("会话已保存，会员状态查询失败")
            && stderr.contains("/v1/get_union_vip")
            && stderr.contains("20017"),
        "{stderr}"
    );
    assert!(qr_png.exists() && std::fs::read(&qr_png).unwrap().starts_with(b"\x89PNG"));

    for leaked in [lite_token, std_token, "lite-t1-secret"] {
        assert!(!stdout.contains(leaked), "stdout 泄露了 token/t1");
        assert!(!stderr.contains(leaked), "stderr 泄露了 token/t1");
    }

    #[cfg(unix)]
    {
        let mode = std::fs::metadata(&session).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "会话文件权限必须为 0600");
        let qmode = std::fs::metadata(&qr_png).unwrap().permissions().mode() & 0o777;
        assert_eq!(qmode, 0o600, "扫码登录保存的二维码 PNG 权限必须为 0600");
        let dmode = std::fs::metadata(session.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dmode, 0o700, "会话目录权限必须为 0700");
    }

    // 2. 同一 session 文件登录标准版（不污染概念版）；子进程 stdout 为管道（非 TTY）时输出无 ANSI 的纯文本二维码
    let mut sargs = global_args(&server, &session, "standard");
    sargs.extend(["login", "--timeout", "20"].map(str::to_string));
    let sout = run_neiro(sargs, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        sout.status.success(),
        "Standard 登录失败：{}",
        String::from_utf8_lossy(&sout.stderr)
    );
    let std_stdout = String::from_utf8_lossy(&sout.stdout);
    assert!(std_stdout.contains("会员状态："));
    assert!(
        std_stdout.contains("██") && !std_stdout.contains("\x1b["),
        "非 TTY 输出二维码不应带 ANSI 转义序列，而应使用纯文本块字符：{std_stdout}"
    );
    assert!(!std_stdout.contains(std_token));

    let raw: Value = serde_json::from_str(&std::fs::read_to_string(&session).unwrap()).unwrap();
    assert_eq!(
        raw.pointer("/platforms/lite/token").and_then(Value::as_str),
        Some(lite_token)
    );
    assert_eq!(
        raw.pointer("/platforms/standard/token")
            .and_then(Value::as_str),
        Some(std_token)
    );
    assert_eq!(
        raw.pointer("/platforms/lite/dfid").and_then(Value::as_str),
        Some("mock-dfid-12345")
    );
    assert_ne!(
        raw.pointer("/platforms/lite/guid").and_then(Value::as_str),
        raw.pointer("/platforms/standard/guid")
            .and_then(Value::as_str),
        "两平台设备 guid 应隔离"
    );

    // 3. status --offline 对 standard 显示已登录且不泄露 token；对 lite 退出登录后不影响 standard
    let mut st = global_args(&server, &session, "standard");
    st.extend(["status", "--offline", "--json"].map(str::to_string));
    let sto = run_neiro(st, envs_for(dir.path(), &session), dir.path()).await;
    assert!(sto.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&sto.stdout).unwrap()["logged_in"],
        true
    );
    assert!(!String::from_utf8_lossy(&sto.stdout).contains(std_token));

    let mut lg = global_args(&server, &session, "lite");
    lg.push("logout".into());
    let lgo = run_neiro(lg, envs_for(dir.path(), &session), dir.path()).await;
    assert!(lgo.status.success());
    let raw2: Value = serde_json::from_str(&std::fs::read_to_string(&session).unwrap()).unwrap();
    assert_eq!(
        raw2.pointer("/platforms/lite/token")
            .and_then(Value::as_str),
        Some("")
    );
    assert_eq!(
        raw2.pointer("/platforms/standard/token")
            .and_then(Value::as_str),
        Some(std_token)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_overwrite_transcode_never_deletes_existing_good_file() {
    let server = spawn_cli_mock(two_songs()).await;
    let dir = TempDir::new().unwrap();
    let session = dir.path().join("session.json");
    let out_dir = dir.path().join("out");

    let base_args = |extra: &[&str]| {
        let mut v = global_args(&server, &session, "lite");
        let mut common_args: Vec<String> = [
            "download",
            "晴天",
            "--quality",
            "flac",
            "--format",
            "mp3",
            "--overwrite",
            "--template",
            "{title}",
            "--no-lyrics",
            "--no-lrc",
            "--no-cover",
            "-o",
            &out_dir.display().to_string(),
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        common_args.extend(extra.iter().map(|s| (*s).to_string()));
        v.append(&mut common_args);
        v
    };

    // 第一次正常 FLAC -> MP3 转码成功，生成好的目标文件
    let first = run_neiro(base_args(&[]), envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        first.status.success(),
        "首次转码应成功：{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let target = out_dir.join("晴天.mp3");
    assert!(target.exists());
    let good_bytes = std::fs::read(&target).unwrap();

    // 构造失败的假 ffmpeg 可执行脚本，通过 NEIRO_FFMPEG 传给第二次子进程（不影响测试进程全局环境）
    let fake_bin = dir.path().join("fake-ffmpeg.sh");
    std::fs::write(
        &fake_bin,
        b"#!/bin/sh\necho 'simulated encoder crash' >&2\nexit 7\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut envs = envs_for(dir.path(), &session);
    envs.push(("NEIRO_FFMPEG".to_string(), fake_bin.display().to_string()));
    let second = run_neiro(base_args(&[]), envs, dir.path()).await;
    assert_eq!(
        second.status.code(),
        Some(1),
        "转码失败子进程退出码应为 1：{}",
        String::from_utf8_lossy(&second.stdout)
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        good_bytes,
        "overwrite=true 下转码失败绝不能删除或覆盖用户原有的好文件！"
    );
    assert_no_temp_files(&out_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qr_check_preserves_cookie_or_existing_t1_unless_nonempty_body_t1_given() {
    use neiro::api::QrStatus;
    use neiro::platform::Platform;

    let dir = TempDir::new().unwrap();

    // 场景 1：Set-Cookie 下发了 t1，但 JSON data.t1 为 null -> 必须保留 Set-Cookie 写入的 t1
    let s1 = common::spawn_mock(|_req: &MockRequest| {
        MockResponse::json(&json!({
            "status": 1, "error_code": 0,
            "data": {"status": 4, "token": "tok-scene-1", "userid": 1001, "t1": null}
        }))
        .with_header(
            "Set-Cookie",
            "t1=t1_from_cookie_header_abc; Path=/; HttpOnly",
        )
    })
    .await;
    let client1 = common::mock_client(&s1, dir.path(), neiro::config::OutputFormat::Mp3);
    let st1 = client1.qr_check("key-1").await.expect("场景1 qr_check");
    assert_eq!(st1, QrStatus::Success { userid: 1001 });
    let sess1 = client1.session.existing(Platform::Lite).unwrap().unwrap();
    assert_eq!(
        sess1.t1, "t1_from_cookie_header_abc",
        "qr_check 不得擦掉同一响应 Set-Cookie 刚写入的 t1"
    );

    // 场景 2：会话已有 t1，响应既无 Set-Cookie t1，JSON data.t1 为 0（标准版占位整数）或缺省 -> 保留旧 t1
    let s2 = common::spawn_mock(|_req: &MockRequest| {
        MockResponse::json(&json!({
            "status": 1, "error_code": 0,
            "data": {"status": 4, "token": "tok-scene-2", "userid": 1002, "t1": 0}
        }))
    })
    .await;
    let dir2 = TempDir::new().unwrap();
    let client2 = common::mock_client(&s2, dir2.path(), neiro::config::OutputFormat::Mp3);
    client2
        .session
        .update(Platform::Lite, |s| s.t1 = "preexisting_t1_keep_me".into())
        .unwrap();
    client2.qr_check("key-2").await.expect("场景2 qr_check");
    let sess2 = client2.session.existing(Platform::Lite).unwrap().unwrap();
    assert_eq!(
        sess2.t1, "preexisting_t1_keep_me",
        "data.t1 为数字 0 时不得覆盖有效 t1"
    );

    // 场景 2b：字符串 "0" 也视为占位值，不得覆盖有效 t1
    let s2b = common::spawn_mock(|_req: &MockRequest| {
        MockResponse::json(&json!({
            "status": 1, "error_code": 0,
            "data": {"status": 4, "token": "tok-scene-2b", "userid": 1004, "t1": "0"}
        }))
    })
    .await;
    let dir2b = TempDir::new().unwrap();
    let client2b = common::mock_client(&s2b, dir2b.path(), neiro::config::OutputFormat::Mp3);
    client2b
        .session
        .update(Platform::Lite, |s| s.t1 = "preexisting_t1_keep_me".into())
        .unwrap();
    client2b.qr_check("key-2b").await.expect("场景2b qr_check");
    let sess2b = client2b.session.existing(Platform::Lite).unwrap().unwrap();
    assert_eq!(
        sess2b.t1, "preexisting_t1_keep_me",
        "data.t1 为字符串 \"0\" 时不得覆盖有效 t1"
    );

    // 场景 3：JSON data.t1 给出非空字符串 -> 正常更新为新 t1
    let s3 = common::spawn_mock(|_req: &MockRequest| {
        MockResponse::json(&json!({
            "status": 1, "error_code": 0,
            "data": {"status": 4, "token": "tok-scene-3", "userid": 1003, "t1": "fresh_body_t1"}
        }))
    })
    .await;
    let dir3 = TempDir::new().unwrap();
    let client3 = common::mock_client(&s3, dir3.path(), neiro::config::OutputFormat::Mp3);
    client3.qr_check("key-3").await.expect("场景3 qr_check");
    assert_eq!(
        client3
            .session
            .existing(Platform::Lite)
            .unwrap()
            .unwrap()
            .t1,
        "fresh_body_t1"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn online_status_survives_membership_query_failure_and_privilege_propagates_ssa() {
    use neiro::platform::Platform;

    let union_mode = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mode_cb = union_mode.clone();
    let server = common::spawn_mock(move |req: &MockRequest| match req.path.as_str() {
        "/v1/get_union_vip" => {
            if mode_cb.load(Ordering::SeqCst) == 0 {
                MockResponse::json(&json!({"status": 0, "error_code": 20017}))
            } else {
                MockResponse::json(&json!({"status": 0, "error_code": 20028}))
            }
        }
        _ => standard_mock_router(req, &two_songs()[0], b"", Some(LRC))
            .unwrap_or_else(MockResponse::not_found),
    })
    .await;

    let dir = TempDir::new().unwrap();
    let session_path = dir.path().join("session.json");
    let store = neiro::session::SessionStore::open(&session_path).unwrap();
    let secret_token = "SECRET_EXPIRED_TOKEN_SHOULD_NOT_LEAK";
    store
        .update(Platform::Lite, |s| {
            s.token = secret_token.into();
            s.userid = 424242;
        })
        .unwrap();

    // 在线 status --json：会员接口 20017 时应正常输出 JSON 并说明会员查询失败，而非退出码 2 + 空 stdout
    let mut args = global_args(&server, &session_path, "lite");
    args.extend(["status", "--json"].map(str::to_string));
    let out = run_neiro(args, envs_for(dir.path(), &session_path), dir.path()).await;
    assert!(
        out.status.success(),
        "在线 status 遇到 20017 不应硬失败退出：code={:?} stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).expect("stdout 必须为合法 JSON");
    assert_eq!(v["logged_in"], true);
    assert_eq!(v["userid"], 424242);
    assert!(
        v["membership"].is_null(),
        "查询失败时 membership 不得伪装为无会员"
    );
    assert!(
        v.get("membership_error").is_some_and(|e| e.is_string()),
        "应提供 membership_error 说明失败原因：{v}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(secret_token));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(secret_token));

    // 人类可读 status：明示会员状态查询失败而非只字不提
    let mut hargs = global_args(&server, &session_path, "lite");
    hargs.push("status".into());
    let hout = run_neiro(hargs, envs_for(dir.path(), &session_path), dir.path()).await;
    assert!(hout.status.success());
    assert!(String::from_utf8_lossy(&hout.stdout).contains("查询失败"));

    // privilege 遇到会员接口 SSA（20028）不得用 .ok() 静默吞掉继续按“无会员”预检
    union_mode.store(1, Ordering::SeqCst);
    let mut pargs = global_args(&server, &session_path, "lite");
    pargs.extend(["privilege", "--hash", H128, "--json"].map(str::to_string));
    let pout = run_neiro(pargs, envs_for(dir.path(), &session_path), dir.path()).await;
    assert_eq!(
        pout.status.code(),
        Some(4),
        "SSA 风控错误必须终止并返回退出码 4，不得吞掉：stdout={}",
        String::from_utf8_lossy(&pout.stdout)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logout_recovers_corrupt_session_file_and_preserves_backup() {
    let server = spawn_cli_mock(two_songs()).await;
    let dir = TempDir::new().unwrap();
    let session = dir.path().join("session.json");
    std::fs::write(&session, b"{broken session json").unwrap();

    let mut args = global_args(&server, &session, "lite");
    args.push("logout".into());
    let out = run_neiro(args, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        out.status.success(),
        "损坏会话执行 logout 应能恢复成功：stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw_after = std::fs::read_to_string(&session).unwrap();
    let parsed: Value = serde_json::from_str(&raw_after).expect("logout 后会话文件应为合法 JSON");
    assert!(
        parsed
            .pointer("/platforms/lite/token")
            .and_then(Value::as_str)
            .is_none()
    );

    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .map(|n| {
                    n.to_string_lossy().starts_with("session.json.")
                        && n.to_string_lossy().ends_with(".bak")
                })
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(
        backups.len(),
        1,
        "损坏会话应备份保留而不是直接丢弃：{backups:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&backups[0]).unwrap(),
        "{broken session json"
    );

    // 恢复后 status --offline 正常可用
    let mut sargs = global_args(&server, &session, "lite");
    sargs.extend(["status", "--offline", "--json"].map(str::to_string));
    let sout = run_neiro(sargs, envs_for(dir.path(), &session), dir.path()).await;
    assert!(sout.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&sout.stdout).unwrap()["logged_in"],
        false
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hash_download_pins_exact_resource_hash_and_quality() {
    let samples = media_samples();
    let mp3_128 = MediaSamples::bytes(&samples.mp3_128);
    let mp3_320 = MediaSamples::bytes(&samples.mp3_320);
    let flac_bytes = MediaSamples::bytes(&samples.flac);
    let song = two_songs().remove(0);

    let server = common::spawn_mock(move |req: &MockRequest| {
        let base = common::req_base_url(req);
        match req.path.as_str() {
            "/v5/url" => {
                let q = req.query_param("quality").unwrap_or("");
                let h = req.query_param("hash").unwrap_or("").to_ascii_lowercase();
                // 严格模拟上游：quality 参数必须与资源 hash 对应档位匹配，否则不返回可用直链
                let (expected_q, ext, path) = if h == H128 {
                    ("128", "mp3", "/media/128.mp3")
                } else if h == H320 {
                    ("320", "mp3", "/media/320.mp3")
                } else if h == HFLAC {
                    ("flac", "flac", "/media/flac.flac")
                } else {
                    ("", "mp3", "")
                };
                if q != expected_q || path.is_empty() {
                    return MockResponse::json(&json!({
                        "status": 1, "error_code": 0,
                        "data": {"status": 0, "hash": h, "url": []}
                    }));
                }
                return MockResponse::json(&json!({
                    "status": 1, "error_code": 0,
                    "data": {"status": 1, "hash": h, "extName": ext, "url": [format!("{base}{path}")]}
                }));
            }
            "/media/128.mp3" => return MockResponse::bytes(200, "audio/mpeg", mp3_128.clone()),
            "/media/320.mp3" => return MockResponse::bytes(200, "audio/mpeg", mp3_320.clone()),
            "/media/flac.flac" => return MockResponse::bytes(200, "audio/flac", flac_bytes.clone()),
            "/v2/get_res_privilege/lite" => {
                let body = req.json_body();
                let req_hash = body
                    .pointer("/resource/0/hash")
                    .and_then(Value::as_str)
                    .unwrap_or(H128)
                    .to_string();
                let goods = json!([
                    {"quality": "128", "level": 2, "hash": H128, "privilege": 0, "status": 1, "info": {"extname": "mp3", "filesize": 5_000_000, "bitrate": 128000}},
                    {"quality": "320", "level": 4, "hash": H320, "privilege": 0, "status": 1, "info": {"extname": "mp3", "filesize": 9_000_000, "bitrate": 320000}},
                    {"quality": "flac", "level": 5, "hash": HFLAC, "privilege": 0, "status": 1, "info": {"extname": "flac", "filesize": 28_000_000, "bitrate": 900000}}
                ]);
                return MockResponse::json(&json!({
                    "status": 1,
                    "data": [{
                        "hash": req_hash,
                        "name": song.title, "singername": song.artist, "albumname": song.album,
                        "album_id": song.album_id, "duration_ms": 10_000,
                        "relate_goods": goods
                    }]
                }));
            }
            "/container/v2/image" => {
                return MockResponse::json(&json!({"status": 1, "data": []}));
            }
            _ => {}
        }
        MockResponse::not_found()
    })
    .await;

    let dir = TempDir::new().unwrap();
    let session = dir.path().join("session.json");

    // A. --hash <320 hash> 不传 -q（默认 best）：只能请求 H320 且 quality=320，不得改拿 FLAC hash
    let dir_a = dir.path().join("by_hash_320_best");
    let mut args = global_args(&server, &session, "lite");
    args.extend(
        [
            "download",
            "--hash",
            H320,
            "--format",
            "mp3",
            "--no-lyrics",
            "--no-lrc",
            "--no-cover",
            "--template",
            "{title}",
            "-o",
            &dir_a.display().to_string(),
        ]
        .map(str::to_string),
    );
    let out = run_neiro(args, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        out.status.success(),
        "--hash 320 + 默认 best 下载失败：\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let v5: Vec<_> = server
        .requests_to("/v5/url")
        .into_iter()
        .filter(|r| r.query_param("hash").is_some())
        .collect();
    assert!(!v5.is_empty());
    assert!(
        v5.iter().all(|r| {
            r.query_param("hash")
                .is_some_and(|h| h.eq_ignore_ascii_case(H320))
                && r.query_param("quality") == Some("320")
        }),
        "--hash 锁定 320 资源时不得请求其它音质 hash：{v5:?}"
    );
    let mp3_out = std::fs::read_dir(&dir_a)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|e| e == "mp3"))
        .expect("应产出 MP3 文件");
    assert_eq!(
        ffprobe_tags(&mp3_out).get("KUGOU_HASH").map(String::as_str),
        Some(H320)
    );

    // B. --hash <FLAC hash> 搭配不匹配的 -q 128 与 --format flac：仍锁定 HFLAC 而非发 quality=128&hash=HFLAC
    let dir_b = dir.path().join("by_hash_flac_q128");
    let mut args_b = global_args(&server, &session, "lite");
    args_b.extend(
        [
            "download",
            "--hash",
            HFLAC,
            "--quality",
            "128",
            "--format",
            "flac",
            "--no-lyrics",
            "--no-lrc",
            "--no-cover",
            "--template",
            "{title}",
            "-o",
            &dir_b.display().to_string(),
        ]
        .map(str::to_string),
    );
    let v5_before_b = server.requests_to("/v5/url").len();
    let out_b = run_neiro(args_b, envs_for(dir.path(), &session), dir.path()).await;
    assert!(
        out_b.status.success(),
        "--hash FLAC + -q 128 下载失败：\n{}\n{}",
        String::from_utf8_lossy(&out_b.stdout),
        String::from_utf8_lossy(&out_b.stderr)
    );
    let v5_b: Vec<_> = server
        .requests_to("/v5/url")
        .into_iter()
        .skip(v5_before_b)
        .collect();
    assert!(!v5_b.is_empty(), "--hash FLAC 应发起取链请求");
    assert!(
        v5_b.iter().all(|r| {
            r.query_param("hash")
                .is_some_and(|h| h.eq_ignore_ascii_case(HFLAC))
                && r.query_param("quality") == Some("flac")
        }),
        "--hash 锁定 HFLAC 时应仅以 quality=flac 请求 HFLAC：{v5_b:?}"
    );

    // C. privilege --hash H320：hashes 中各音质应对应真实 hash，而非把 H320 塞入 128
    let mut args_c = global_args(&server, &session, "lite");
    args_c.extend(["privilege", "--hash", H320, "--json"].map(str::to_string));
    let out_c = run_neiro(args_c, envs_for(dir.path(), &session), dir.path()).await;
    assert!(out_c.status.success());
    let pv: Value = serde_json::from_slice(&out_c.stdout).unwrap();
    assert_eq!(pv["song"]["hashes"]["320"], H320);
    assert_eq!(pv["song"]["hashes"]["flac"], HFLAC);
    assert_eq!(pv["song"]["hashes"]["128"], H128);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn union_vip_queries_only_busi_type_without_claim_params() {
    use neiro::platform::Platform;

    let server = common::spawn_mock(|req: &MockRequest| match req.path.as_str() {
        "/v1/get_union_vip" => MockResponse::json(&json!({
            "status": 1,
            "data": {"vip_type": 0, "user_type": 0, "busi_vip": [{"product_type": "svip", "is_vip": 1}]}
        })),
        _ => MockResponse::not_found(),
    })
    .await;
    let dir = TempDir::new().unwrap();
    let client = common::mock_client(&server, dir.path(), neiro::config::OutputFormat::Mp3);
    client
        .session
        .update(Platform::Lite, |s| {
            s.token = "valid-token".into();
            s.userid = 42;
        })
        .unwrap();

    let vip = client.union_vip().await.expect("会员查询成功");
    assert!(vip.concept_vip && vip.concept_access());
    let reqs = server.requests_to("/v1/get_union_vip");
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].query_param("busi_type"), Some("concept"));
    assert_eq!(
        reqs[0].query_param("product_type"),
        None,
        "会员详情查询不得携带领 VIP 接口的 product_type=svip 参数"
    );
    assert_eq!(
        reqs[0].query_param("opt_product_types"),
        None,
        "会员详情查询不得携带领 VIP 接口的 opt_product_types 参数"
    );
}
