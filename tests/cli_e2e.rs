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

    // 非 TTY 无子命令：应提示并立即退出 0，不启动 TUI 卡死
    let args = global_args(&server, &session, "lite");
    let out = run_neiro(args, envs_for(dir.path(), &session), dir.path()).await;
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("当前非交互式终端，未启动 TUI"));

    // status --offline --json
    let mut sargs = global_args(&server, &session, "lite");
    sargs.extend(["status", "--offline", "--json"].map(str::to_string));
    let sout = run_neiro(sargs, envs_for(dir.path(), &session), dir.path()).await;
    assert!(sout.status.success());
    let sv: Value = serde_json::from_slice(&sout.stdout).unwrap();
    assert_eq!(sv["platform"], "lite");
    assert_eq!(sv["logged_in"], false);

    // init-config 与防误覆盖 --force
    let cfg_path = dir.path().join("custom.toml");
    let mut iargs = global_args(&server, &session, "lite");
    iargs.extend(["init-config", "--path", &cfg_path.display().to_string()].map(str::to_string));
    let iout = run_neiro(iargs.clone(), envs_for(dir.path(), &session), dir.path()).await;
    assert!(iout.status.success() && cfg_path.exists());
    let loaded = neiro::config::AppConfig::load(Some(&cfg_path)).unwrap();
    assert!(loaded.concurrency >= 1);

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
        let dmode = std::fs::metadata(session.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dmode, 0o700, "会话目录权限必须为 0700");
    }

    // 2. 同一 session 文件登录标准版（不污染概念版）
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
