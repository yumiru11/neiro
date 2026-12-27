//! 真实伪终端（PTY）端到端 TUI 测试。
//!
//! 与 `tui_render.rs` 的 `TestBackend` 不同，这里通过 `portable-pty` 创建内核 PTY 并启动
//! 编译后的真实 `neiro` 二进制，再用 `vt100` 终端模拟器解析其真实 ANSI 输出。
//! 验证内容：
//! - raw mode / alternate screen / bracketed paste / 光标隐藏与恢复的真实字节序列；
//! - 中文括号粘贴（`Event::Paste`）+ UTF-8 组合键入 → Enter 搜索 → 防抖预览歌词；
//! - 详情页标签切换（音质权益、封面半块预览）、导出弹窗开关、`d` 入队真实下载与标签落盘；
//! - 鼠标捕获开关、SIGWINCH 窗口缩放、帮助弹窗、`Esc` 不退出应用、`q` 正常退出；
//! - `--nerd-font off` 全屏无私用区字符、TUI 内扫码二维码弹窗、外部 `SIGTERM` 优雅退出；
//! - 退出后 PTY termios（`icanon` / `echo` / `isig` / `icrnl` / `opost`）完全恢复。

mod common;

use common::{
    MockRequest, MockResponse, MockServer, assert_no_temp_files, ffprobe_tags, media_samples,
    sample_song, spawn_mock, standard_mock_router, tag_texts,
};
use lofty::prelude::{Accessor, TaggedFileExt};
use portable_pty::{Child, MasterPty, PtySize, native_pty_system};
use serde_json::json;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const H128: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const H320: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const HFLAC: &str = "cccccccccccccccccccccccccccccccc";

const ENDPOINT_SERVICES: [&str; 7] = [
    "gateway",
    "login",
    "qr_login",
    "user_service",
    "lyrics",
    "vip",
    "cover",
];

async fn spawn_tui_mock() -> MockServer {
    let media = media_samples();
    let mp3_128 = std::fs::read(&media.mp3_128).expect("read mp3_128 sample");
    let mp3_320 = std::fs::read(&media.mp3_320).expect("read mp3_320 sample");
    let flac = std::fs::read(&media.flac).expect("read flac sample");
    let cover = std::fs::read(&media.cover_jpg).expect("read cover_jpg sample");

    let song = sample_song("晴天", "周杰伦", H128, H320, HFLAC, 10_000);
    let lrc =
        "[ti:晴天]\n[ar:周杰伦]\n[00:00.00]故事的小黄花\n[00:05.00]从出生那年就飘着\n".to_string();

    spawn_mock(move |req: &MockRequest| {
        let base = common::req_base_url(req);
        match req.path.as_str() {
            "/v5/url" => {
                let q = req.query_param("quality").unwrap_or("128");
                let req_hash = req.query_param("hash").unwrap_or(H128);
                let (ext, path, size) = match q {
                    "320" => ("mp3", "/media/320.mp3", mp3_320.len()),
                    "flac" => ("flac", "/media/flac.flac", flac.len()),
                    _ => ("mp3", "/media/128.mp3", mp3_128.len()),
                };
                MockResponse::json(&json!({
                    "status": 1,
                    "error_code": 0,
                    "data": {
                        "status": 1,
                        "hash": req_hash,
                        "extName": ext,
                        "url": [format!("{base}{path}")],
                        "fileSize": size,
                    }
                }))
            }
            "/media/128.mp3" => MockResponse::bytes(200, "audio/mpeg", mp3_128.clone()),
            "/media/320.mp3" => MockResponse::bytes(200, "audio/mpeg", mp3_320.clone()),
            "/media/flac.flac" => MockResponse::bytes(200, "audio/flac", flac.clone()),
            "/risk/v3/r_register_dev" => MockResponse::json(&json!({
                "status": 1,
                "data": { "dfid": "dfid-pty-offline-001" }
            })),
            "/v2/qrcode" => MockResponse::json(&json!({
                "status": 1,
                "data": { "qrcode": "pty-qr-key-fixed-001" }
            })),
            "/v2/get_userinfo_qrcode" => MockResponse::json(&json!({
                "status": 1,
                "data": { "status": 1 }
            })),
            _ => standard_mock_router(req, &song, &cover, Some(&lrc))
                .unwrap_or_else(MockResponse::not_found),
        }
    })
    .await
}

struct PtyHarness {
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn Child + Send + Sync>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    parser: Arc<Mutex<vt100::Parser>>,
    raw: Arc<Mutex<Vec<u8>>>,
    target_size: Arc<Mutex<(u16, u16)>>,
    reader: Option<JoinHandle<()>>,
    reaped: Arc<AtomicBool>,
}

impl PtyHarness {
    fn spawn(extra_args: &[String], cwd: &Path, home: &Path, rows: u16, cols: u16) -> Self {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");

        let mut cmd = portable_pty::CommandBuilder::new(env!("CARGO_BIN_EXE_neiro"));
        cmd.args(extra_args.iter().map(String::as_str));
        cmd.cwd(cwd);
        let path_var =
            std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
        cmd.env("PATH", path_var);
        cmd.env("HOME", home);
        cmd.env("XDG_CONFIG_HOME", home.join(".config"));
        for (key, _) in std::env::vars_os() {
            if common::is_test_env_override(&key) {
                cmd.env_remove(key);
            }
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("LANG", "C.UTF-8");
        cmd.env("LC_ALL", "C.UTF-8");

        let child = pair
            .slave
            .spawn_command(cmd)
            .expect("spawn neiro binary inside PTY");
        // 关键：释放 slave 句柄，保证子进程退出后 master 端能收到 EIO/EOF。
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().expect("clone master reader");
        let writer = Arc::new(Mutex::new(
            pair.master.take_writer().expect("take master writer"),
        ));
        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, 0)));
        let raw = Arc::new(Mutex::new(Vec::with_capacity(256 * 1024)));
        let target_size = Arc::new(Mutex::new((rows, cols)));
        let reaped = Arc::new(AtomicBool::new(false));

        let reader_parser = Arc::clone(&parser);
        let reader_raw = Arc::clone(&raw);
        let reader_size = Arc::clone(&target_size);
        let reader_writer = Arc::clone(&writer);
        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let (rows, cols) = *reader_size.lock().unwrap();
                        let needs_dsr = find_subslice(&buf[..n], b"\x1b[6n").is_some();
                        {
                            let mut p = reader_parser.lock().unwrap();
                            if p.screen().size() != (rows, cols) {
                                p.set_size(rows, cols);
                            }
                            p.process(&buf[..n]);
                        }
                        reader_raw.lock().unwrap().extend_from_slice(&buf[..n]);
                        if needs_dsr {
                            let mut w = reader_writer.lock().unwrap();
                            let _ = w.write_all(b"\x1b[1;1R");
                            let _ = w.flush();
                        }
                    }
                    // Linux 下子进程退出关闭 PTY slave 后，master read 返回 EIO，属于正常结束。
                    Err(_) => break,
                }
            }
        });

        Self {
            master: Some(pair.master),
            child,
            writer,
            parser,
            raw,
            target_size,
            reader: Some(handle),
            reaped,
        }
    }

    fn screen(&self) -> String {
        // 逐行逐单元格读取 2D 网格，避免 vt100 `contents()` 在软换行标记行省略换行符导致跨行拼接。
        let p = self.parser.lock().unwrap();
        let screen = p.screen();
        let (rows, cols) = screen.size();
        let mut out = String::new();
        for y in 0..rows {
            let mut line = String::new();
            for x in 0..cols {
                if let Some(cell) = screen.cell(y, x) {
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    if cell.has_contents() {
                        line.push_str(&cell.contents());
                    } else {
                        line.push(' ');
                    }
                }
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    fn raw_bytes(&self) -> Vec<u8> {
        self.raw.lock().unwrap().clone()
    }

    fn assert_no_panic_output(&self) {
        let raw = String::from_utf8_lossy(&self.raw_bytes()).into_owned();
        assert!(
            !raw.contains("panicked at") && !raw.contains("stack backtrace:"),
            "TUI 子进程出现 panic 输出：\n{raw}"
        );
    }

    fn assert_still_running(&mut self) {
        match self.child.try_wait() {
            Ok(Some(st)) => {
                let s = self.screen();
                panic!("TUI 子进程意外退出（{st:?}），当前屏幕：\n{s}");
            }
            Ok(None) => self.assert_no_panic_output(),
            Err(e) => panic!("try_wait 失败：{e}"),
        }
    }

    fn send(&self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        w.write_all(bytes).expect("write to PTY master");
        w.flush().expect("flush PTY master");
    }

    fn send_key(&self, key: &str) {
        self.send(key.as_bytes());
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.master
            .as_ref()
            .expect("master available")
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("resize PTY");
        *self.target_size.lock().unwrap() = (rows, cols);
    }

    fn wait_screen<F>(&mut self, timeout: Duration, label: &str, pred: F) -> String
    where
        F: Fn(&str) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let s = self.screen();
            if pred(&s) {
                self.assert_no_panic_output();
                return s;
            }
            if let Ok(Some(st)) = self.child.try_wait() {
                let tail = String::from_utf8_lossy(&self.raw_bytes()).into_owned();
                panic!(
                    "等待「{label}」时子进程提前退出（{st:?}）。\n=== 屏幕 ===\n{s}\n=== 原始输出尾部 ===\n{}",
                    tail_tail(&tail, 2000)
                );
            }
            if Instant::now() >= deadline {
                let tail = String::from_utf8_lossy(&self.raw_bytes()).into_owned();
                panic!(
                    "等待「{label}」超时（{:?}）。\n=== 屏幕 ===\n{s}\n=== 原始输出尾部 ===\n{}",
                    timeout,
                    tail_tail(&tail, 2000)
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> portable_pty::ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(st)) => {
                    self.reaped.store(true, Ordering::SeqCst);
                    return st;
                }
                Ok(None) => {}
                Err(e) => panic!("try_wait 失败：{e}"),
            }
            if Instant::now() >= deadline {
                panic!(
                    "子进程未在 {:?} 内退出。当前屏幕：\n{}",
                    timeout,
                    self.screen()
                );
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// 子进程退出后调用：join reader 线程会把内核 PTY 缓冲区里残余的字节全部读完再退出。
    fn drain_and_join_reader(&mut self) {
        if let Some(h) = self.reader.take() {
            h.join().expect("reader thread join");
        }
    }

    fn assert_escape_sequences_restored(&self) {
        let raw = self.raw_bytes();
        for (enter, leave, name) in [
            (&b"\x1b[?1049h"[..], &b"\x1b[?1049l"[..], "alternate screen"),
            (&b"\x1b[?2004h"[..], &b"\x1b[?2004l"[..], "bracketed paste"),
            (&b"\x1b[?25l"[..], &b"\x1b[?25h"[..], "cursor visibility"),
        ] {
            let first_enter = find_subslice(&raw, enter);
            let last_enter = find_subslice_last(&raw, enter);
            let last_leave = find_subslice_last(&raw, leave);
            assert!(
                first_enter.is_some() && last_leave.is_some(),
                "{name} 缺少进入或恢复转义序列"
            );
            assert!(
                last_leave.unwrap() > last_enter.unwrap(),
                "{name} 最后一次操作不是恢复（enter@{last_enter:?}, leave@{last_leave:?}）"
            );
        }
    }

    #[cfg(unix)]
    fn assert_termios_restored(&self) {
        use std::os::fd::BorrowedFd;
        let master = self.master.as_ref().expect("master still open");
        let raw_fd = master.as_raw_fd().expect("PTY master raw fd");
        // SAFETY: borrowed fd 的生命周期不超过 self.master（master 在 self 中保持打开），
        // try_clone_to_owned 复制 fd 指向同一个 PTY open file description，不会新建 PTY。
        let borrowed = unsafe { BorrowedFd::borrow_raw(raw_fd) };
        let owned = borrowed.try_clone_to_owned().expect("dup PTY master fd");
        let file = std::fs::File::from(owned);
        let out = std::process::Command::new("stty")
            .arg("-a")
            .stdin(std::process::Stdio::from(file))
            .output()
            .expect("run stty -a");
        assert!(
            out.status.success(),
            "stty 执行失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let tokens: Vec<&str> = stdout
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|t| !t.is_empty())
            .collect();
        for flag in ["icanon", "echo", "isig", "icrnl", "opost"] {
            assert!(
                tokens.contains(&flag) && !tokens.contains(&format!("-{flag}").as_str()),
                "退出后 termios 未恢复 {flag}：\n{stdout}"
            );
        }
    }
}

impl Drop for PtyHarness {
    fn drop(&mut self) {
        if !self.reaped.load(Ordering::SeqCst) {
            let mut killer = self.child.clone_killer();
            let _ = killer.kill();
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    self.reaped.store(true, Ordering::SeqCst);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        self.master.take();
        if self.reaped.load(Ordering::SeqCst)
            && let Some(h) = self.reader.take()
        {
            // 子进程已退出且 slave 已释放，master 读取必返回 EIO/EOF，join 不会永久阻塞。
            let _ = h.join();
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_subslice_last(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .rev()
        .find(|&i| &haystack[i..i + needle.len()] == needle)
}

fn tail_tail(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len() - max_bytes;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

fn is_private_use(c: char) -> bool {
    let u = c as u32;
    (0xE000..=0xF8FF).contains(&u)
        || (0xF0000..=0xFFFFD).contains(&u)
        || (0x100000..=0x10FFFD).contains(&u)
}

fn common_global_args(server: &MockServer, tmp: &Path, nerd_font: &str) -> Vec<String> {
    let mut args = vec![
        "--session-file".into(),
        tmp.join("session.json").to_string_lossy().into_owned(),
        "--platform".into(),
        "lite".into(),
        "--nerd-font".into(),
        nerd_font.into(),
    ];
    for svc in ENDPOINT_SERVICES {
        args.push("--endpoint".into());
        args.push(format!("{svc}={}", server.base_url));
    }
    args
}

fn list_files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    if !dir.exists() {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some(ext))
        .collect();
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pty_full_workflow_export_resize_and_clean_quit() {
    let server = spawn_tui_mock().await;
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let out_dir = tmp.path().join("out");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&out_dir).unwrap();

    let mut args = common_global_args(&server, tmp.path(), "on");
    args.extend([
        "tui".into(),
        "-q".into(),
        "128".into(),
        "-f".into(),
        "mp3".into(),
        "-o".into(),
        out_dir.to_string_lossy().into_owned(),
    ]);

    let cwd = tmp.path().to_path_buf();
    let home_for_spawn = home.clone();

    tokio::task::spawn_blocking(move || {
        let mut pty = PtyHarness::spawn(&args, &cwd, &home_for_spawn, 34, 120);

        // 1. 初始主界面（Nerd Font On 标识 NF，标题可见）
        pty.wait_screen(Duration::from_secs(10), "初始主界面", |s| {
            s.contains("酷狗音质下载终端") && s.contains("NF")
        });

        // 2. `/` 进入搜索输入态 → 括号粘贴中文 → 普通 UTF-8 键入追加
        pty.send_key("/");
        pty.wait_screen(Duration::from_secs(5), "进入搜索输入态", |s| {
            s.contains("搜索输入中")
        });
        pty.send(b"\x1b[200~\xe5\x91\xa8\xe6\x9d\xb0\xe4\xbc\xa6\x1b[201~"); // 粘贴「周杰伦」
        pty.wait_screen(Duration::from_secs(5), "括号粘贴中文", |s| {
            s.contains("周杰伦") && s.contains("搜索输入中")
        });
        pty.send(" 晴天".as_bytes());
        pty.wait_screen(Duration::from_secs(5), "UTF-8 追加输入", |s| {
            s.contains("周杰伦 晴天")
        });

        // 3. Enter 触发搜索并退出输入态，结果列表渲染
        pty.send_key("\r");
        pty.wait_screen(Duration::from_secs(10), "搜索结果列表", |s| {
            s.contains("晴天") && !s.contains("搜索输入中")
        });
        let search_reqs = server.requests_to("/v2/search/song");
        assert!(
            search_reqs
                .iter()
                .any(|r| r.query_param("keyword") == Some("周杰伦 晴天")),
            "mock 未收到带完整中文关键词的搜索请求：{search_reqs:#?}"
        );
        assert!(
            search_reqs
                .iter()
                .all(|r| r.query_param("signature").is_some()),
            "搜索请求缺少签名参数"
        );

        // 4. 高亮 250ms 防抖后自动匹配歌词、权益与封面，歌词 tab 出现歌词正文
        pty.wait_screen(Duration::from_secs(10), "歌词防抖预览", |s| {
            s.contains("故事的小黄花")
        });

        // 5. `t` 切到音质权益 tab → 再按 `t` 切到封面 tab
        pty.send_key("t");
        pty.wait_screen(Duration::from_secs(8), "音质权益预检结果", |s| {
            s.contains("音质资源预检结果")
        });
        pty.send_key("t");
        pty.wait_screen(Duration::from_secs(8), "封面半块预览", |s| {
            s.contains("封面原图")
        });

        // 6. Enter 打开导出参数弹窗，Esc 只关弹窗不退出应用
        pty.send_key("\r");
        pty.wait_screen(Duration::from_secs(5), "导出参数弹窗打开", |s| {
            s.contains("导出参数设置")
        });
        pty.send_key("\x1b");
        pty.wait_screen(Duration::from_secs(5), "Esc 关闭导出弹窗", |s| {
            !s.contains("导出参数设置") && s.contains("酷狗音质下载终端")
        });
        pty.assert_still_running();

        // 7. `d` 直接入队下载并立即按 `2` 切到队列视图（本地回环下载极快，中间提示可能在一帧内被完成态覆盖）
        pty.send_key("d");
        std::thread::sleep(Duration::from_millis(80));
        pty.send_key("2");
        let queue_screen = pty.wait_screen(Duration::from_secs(25), "队列下载完成", |s| {
            s.contains("原编码直出") || s.contains("导出失败")
        });
        assert!(
            !queue_screen.contains("导出失败") && queue_screen.contains("原编码直出"),
            "队列导出失败：\n{queue_screen}"
        );
        assert!(
            queue_screen.contains("导出完成"),
            "队列未完成：\n{queue_screen}"
        );

        // 8. 磁盘校验：仅 1 个 MP3（源 MP3 零二次转码直出）+ 同名 .lrc + 内嵌标签/封面/歌词
        let mp3s = list_files_with_ext(&out_dir, "mp3");
        assert_eq!(mp3s.len(), 1, "期望导出 1 个 MP3，实际：{mp3s:?}");
        let mp3 = &mp3s[0];
        let tagged = lofty::read_from_path(mp3).expect("lofty read exported mp3");
        let tag = tagged.primary_tag().expect("mp3 has id3 tag");
        assert_eq!(tag.title().as_deref(), Some("晴天"));
        assert_eq!(tag.artist().as_deref(), Some("周杰伦"));
        let texts = tag_texts(tag);
        assert!(
            texts.iter().any(|t| t.contains("故事的小黄花")),
            "内嵌歌词缺失：{texts:?}"
        );
        assert!(!tag.pictures().is_empty(), "内嵌封面缺失");
        let ftags = ffprobe_tags(mp3);
        assert!(
            ftags.contains_key("KUGOU_HASH") && ftags.contains_key("AUDIO_QUALITY"),
            "缺少 KUGOU_HASH / AUDIO_QUALITY 标签：{ftags:?}"
        );
        let lrcs = list_files_with_ext(&out_dir, "lrc");
        assert_eq!(lrcs.len(), 1, "期望 1 个同名 .lrc：{lrcs:?}");
        assert!(
            std::fs::read_to_string(&lrcs[0])
                .unwrap()
                .contains("故事的小黄花")
        );
        assert_no_temp_files(&out_dir);

        // 取链合规参数：TUI 下载路径同样固定 IsFreePart=0 且带签名
        let url_reqs = server.requests_to("/v5/url");
        assert!(!url_reqs.is_empty(), "未请求 /v5/url");
        assert!(
            url_reqs
                .iter()
                .all(|r| r.query_param("IsFreePart") == Some("0"))
        );
        assert!(
            url_reqs
                .iter()
                .all(|r| r.query_param("signature").is_some())
        );

        // 9. 回到搜索视图，鼠标捕获开关
        pty.send_key("1");
        pty.wait_screen(Duration::from_secs(5), "切回搜索视图", |s| {
            s.contains("搜索（按 / 或 i 输入）")
        });
        pty.send_key("m");
        pty.wait_screen(Duration::from_secs(5), "开启鼠标捕获", |s| {
            s.contains("鼠标捕获已开启")
        });
        pty.send_key("m");
        pty.wait_screen(Duration::from_secs(5), "关闭鼠标捕获", |s| {
            s.contains("鼠标捕获已关闭")
        });

        // 10. SIGWINCH 缩放到 60×20 窄屏（验证不 panic、不错位崩溃），再放大开帮助弹窗
        pty.resize(20, 60);
        std::thread::sleep(Duration::from_millis(350));
        pty.assert_still_running();
        pty.resize(32, 110);
        std::thread::sleep(Duration::from_millis(200));
        pty.send_key("?");
        pty.wait_screen(Duration::from_secs(5), "帮助弹窗打开", |s| {
            s.contains("键盘快捷键与操作指南")
        });
        pty.send_key("\x1b");
        pty.wait_screen(Duration::from_secs(5), "帮助弹窗关闭", |s| {
            !s.contains("键盘快捷键与操作指南")
        });

        // 11. `q` 无活动任务时直接正常退出（退出码 0），并验证转义序列与 termios 完全恢复
        pty.resize(34, 120);
        std::thread::sleep(Duration::from_millis(120));
        pty.send_key("q");
        let st = pty.wait_exit(Duration::from_secs(5));
        assert!(st.success(), "正常退出码非 0：{st:?}");
        pty.drain_and_join_reader();
        pty.assert_no_panic_output();
        pty.assert_escape_sequences_restored();
        #[cfg(unix)]
        pty.assert_termios_restored();
    })
    .await
    .expect("PTY scenario 1 join");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pty_nerd_font_off_qr_modal_and_sigterm_restores_terminal() {
    let server = spawn_tui_mock().await;
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();

    let mut args = common_global_args(&server, tmp.path(), "off");
    args.push("tui".into());

    let cwd = tmp.path().to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut pty = PtyHarness::spawn(&args, &cwd, &home, 34, 120);

        // 1. Nerd Font Off：右上角显示 ASCII 标识，主屏幕无私用区图标
        let initial = pty.wait_screen(Duration::from_secs(10), "Nerd Off 初始界面", |s| {
            s.contains("酷狗音质下载终端") && s.contains("ASCII")
        });
        assert!(
            !initial.chars().any(is_private_use),
            "Nerd Font Off 主界面出现私用区字符"
        );

        // 2. `u` 打开扫码登录弹窗：离线 mock 下发二维码 key，弹窗绘制真实半块二维码矩阵
        pty.send_key("u");
        pty.wait_screen(
            Duration::from_secs(10),
            "扫码二维码矩阵渲染",
            |s| s.contains('▀') && s.contains("扫码"),
        );
        let qr_screen = pty.screen();
        assert!(
            !qr_screen.chars().any(is_private_use),
            "Nerd Font Off 登录弹窗出现私用区字符"
        );
        assert!(server.requests_to("/v2/qrcode").len() == 1);
        assert!(server.requests_to("/risk/v3/r_register_dev").len() == 1);

        // 3. Esc 关闭登录弹窗并取消轮询（只关弹窗、不退出应用）
        pty.send_key("\x1b");
        pty.wait_screen(Duration::from_secs(5), "关闭登录弹窗", |s| {
            s.contains("已关闭扫码登录窗口") && !s.contains('▀')
        });
        pty.assert_still_running();

        // 4. 外部发送 SIGTERM：应用信号处理器优雅清理并恢复终端后退出
        let pid = pty.child.process_id().expect("child pid");
        #[cfg(unix)]
        {
            let status = std::process::Command::new("kill")
                .arg("-TERM")
                .arg(pid.to_string())
                .status()
                .expect("send SIGTERM");
            assert!(status.success(), "kill -TERM 失败：{status}");
        }
        let st = pty.wait_exit(Duration::from_secs(5));
        assert!(
            st.success(),
            "SIGTERM 优雅退出应返回成功退出码，实际：{st:?}"
        );
        pty.drain_and_join_reader();
        pty.assert_no_panic_output();
        pty.assert_escape_sequences_restored();
        #[cfg(unix)]
        pty.assert_termios_restored();

        // 整个 PTY 原始字节流中不允许出现会话 token 字段泄露
        let raw_text = String::from_utf8_lossy(&pty.raw_bytes()).into_owned();
        assert!(!raw_text.contains("\"token\""), "终端输出出现 token 字段");
    })
    .await
    .expect("PTY scenario 2 join");
}
