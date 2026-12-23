//! 集成测试公共工具：本地离线 HTTP mock 服务、真实 ffmpeg 媒体样本与断言辅助。
//!
//! 全部测试默认不访问外网、不需要真实账号；mock 服务只绑定 `127.0.0.1` 临时端口。

#![allow(dead_code)]

use neiro::api::KugouClient;
use neiro::config::{AppConfig, OutputFormat};
use neiro::model::Song;
use neiro::platform::Platform;
use neiro::session::SessionStore;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct MockRequest {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl MockRequest {
    pub fn query_param(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn json_body(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// 若设置：只写出前 N 字节后挂起（Content-Length 仍为完整长度），用于模拟下载中途卡顿。
    pub stall_after_bytes: Option<usize>,
}

impl MockResponse {
    pub fn json(v: &Value) -> Self {
        Self {
            status: 200,
            headers: vec![(
                "Content-Type".into(),
                "application/json; charset=utf-8".into(),
            )],
            body: serde_json::to_vec(v).unwrap(),
            stall_after_bytes: None,
        }
    }

    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), content_type.to_string())],
            body,
            stall_after_bytes: None,
        }
    }

    pub fn not_found() -> Self {
        Self::json(&json!({"status": 0, "error_code": 404, "error": "not found"}))
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn with_header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_string(), v.to_string()));
        self
    }

    pub fn stalling(mut self, bytes_before_stall: usize) -> Self {
        self.stall_after_bytes = Some(bytes_before_stall);
        self
    }
}

pub struct MockServer {
    pub base_url: String,
    pub requests: Arc<Mutex<Vec<MockRequest>>>,
    shutdown: CancellationToken,
    handle: tokio::task::JoinHandle<()>,
}

impl MockServer {
    pub fn snapshot_requests(&self) -> Vec<MockRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn requests_to(&self, path: &str) -> Vec<MockRequest> {
        self.snapshot_requests()
            .into_iter()
            .filter(|r| r.path == path)
            .collect()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.handle.abort();
    }
}

pub async fn spawn_mock<F>(handler: F) -> MockServer
where
    F: Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock port");
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{}", addr);
    let requests: Arc<Mutex<Vec<MockRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let shutdown = CancellationToken::new();
    let cancel_loop = shutdown.clone();
    let handler = Arc::new(handler);
    let requests_loop = Arc::clone(&requests);

    let handle = tokio::spawn(async move {
        let mut set = JoinSet::new();
        loop {
            tokio::select! {
                _ = cancel_loop.cancelled() => {
                    set.abort_all();
                    break;
                }
                _ = set.join_next(), if !set.is_empty() => {}
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let reqs = requests_loop.clone();
                    let h = handler.clone();
                    set.spawn(async move {
                        handle_conn(stream, reqs, h).await;
                    });
                }
            }
        }
    });

    MockServer {
        base_url,
        requests,
        shutdown,
        handle,
    }
}

async fn handle_conn(
    mut stream: TcpStream,
    requests: Arc<Mutex<Vec<MockRequest>>>,
    handler: Arc<dyn Fn(&MockRequest) -> MockResponse + Send + Sync>,
) {
    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 1024 * 1024 {
            return;
        }
        match tokio::time::timeout(Duration::from_secs(10), stream.read(&mut tmp)).await {
            Ok(Ok(n)) if n > 0 => buf.extend_from_slice(&tmp[..n]),
            _ => return,
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let value = v.trim().to_string();
            if k.eq_ignore_ascii_case("content-length") {
                content_length = value.parse().unwrap_or(0);
            }
            headers.push((k.trim().to_string(), value));
        }
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        match tokio::time::timeout(Duration::from_secs(10), stream.read(&mut tmp)).await {
            Ok(Ok(n)) if n > 0 => body.extend_from_slice(&tmp[..n]),
            _ => return,
        }
    }
    body.truncate(content_length);

    let (path, query) = match url::Url::parse(&format!("http://127.0.0.1{target}")) {
        Ok(u) => (
            u.path().to_string(),
            u.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        ),
        Err(_) => (target.clone(), Vec::new()),
    };

    let req = MockRequest {
        method,
        path,
        query,
        headers,
        body,
    };
    requests.lock().unwrap().push(req.clone());
    let resp = handler(&req);

    let reason = match resp.status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "Status",
    };
    let mut out = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        reason,
        resp.body.len()
    );
    for (k, v) in &resp.headers {
        out.push_str(k);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    if stream.write_all(out.as_bytes()).await.is_err() {
        return;
    }
    let n = resp
        .stall_after_bytes
        .map(|n| n.min(resp.body.len()))
        .unwrap_or(resp.body.len());
    if n > 0 && stream.write_all(&resp.body[..n]).await.is_err() {
        return;
    }
    let _ = stream.flush().await;
    if resp.stall_after_bytes.is_some() {
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    let _ = stream.shutdown().await;
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub fn mock_client_with(
    server: &MockServer,
    dir: &Path,
    platform: Platform,
    format: OutputFormat,
) -> KugouClient {
    let mut cfg = AppConfig {
        platform,
        format,
        output_dir: dir.join("out"),
        connect_timeout_secs: 3,
        api_timeout_secs: 8,
        body_idle_timeout_secs: 5,
        retries: 0,
        concurrency: 2,
        ..AppConfig::default()
    };
    for name in [
        "gateway",
        "login",
        "qr_login",
        "user_service",
        "lyrics",
        "vip",
        "cover",
    ] {
        cfg.endpoints
            .set(name, &server.base_url)
            .expect("valid mock base url");
    }
    let session = Arc::new(SessionStore::open(dir.join("session.json")).expect("session open"));
    KugouClient::new(cfg, platform, session).expect("client build")
}

pub fn mock_client(server: &MockServer, dir: &Path, format: OutputFormat) -> KugouClient {
    mock_client_with(server, dir, Platform::Lite, format)
}

pub struct MediaSamples {
    pub dir: PathBuf,
    pub mp3_128: PathBuf,
    pub mp3_320: PathBuf,
    pub flac: PathBuf,
    pub ogg: PathBuf,
    pub flac_51: PathBuf,
    pub cover_png: PathBuf,
    pub cover_jpg: PathBuf,
    pub cover_webp: PathBuf,
}

impl MediaSamples {
    pub fn bytes(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }
}

pub fn media_samples() -> &'static MediaSamples {
    static SAMPLES: OnceLock<MediaSamples> = OnceLock::new();
    SAMPLES.get_or_init(|| {
        let tmp = tempfile::tempdir().expect("tempdir for samples");
        let dir = tmp.keep();
        let mp3_128 = dir.join("s128.mp3");
        let mp3_320 = dir.join("s320.mp3");
        let flac = dir.join("s.flac");
        let ogg = dir.join("s.ogg");
        let flac_51 = dir.join("s51.flac");
        let cover_png = dir.join("cover.png");
        let cover_jpg = dir.join("cover.jpg");
        let cover_webp = dir.join("cover.webp");

        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=10",
            "-ar",
            "44100",
            "-c:a",
            "libmp3lame",
            "-b:a",
            "128k",
            mp3_128.to_str().unwrap(),
        ]);
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=660:duration=10",
            "-ar",
            "44100",
            "-c:a",
            "libmp3lame",
            "-b:a",
            "320k",
            mp3_320.to_str().unwrap(),
        ]);
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:duration=10",
            "-ar",
            "44100",
            "-c:a",
            "flac",
            flac.to_str().unwrap(),
        ]);
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=550:duration=10",
            "-ar",
            "44100",
            "-c:a",
            "libvorbis",
            "-q:a",
            "5",
            ogg.to_str().unwrap(),
        ]);
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:duration=10",
            "-ac",
            "6",
            "-c:a",
            "flac",
            flac_51.to_str().unwrap(),
        ]);

        let mut img = image::RgbImage::new(120, 80);
        for y in 0..80u32 {
            for x in 0..120u32 {
                img.put_pixel(
                    x,
                    y,
                    image::Rgb([
                        ((x * 2) % 255) as u8,
                        ((y * 3) % 255) as u8,
                        ((x + y) % 255) as u8,
                    ]),
                );
            }
        }
        let mut png_buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png_buf, image::ImageFormat::Png).unwrap();
        std::fs::write(&cover_png, png_buf.into_inner()).unwrap();
        let mut jpg_buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut jpg_buf, image::ImageFormat::Jpeg)
            .unwrap();
        std::fs::write(&cover_jpg, jpg_buf.into_inner()).unwrap();
        run_ffmpeg(&[
            "-i",
            cover_png.to_str().unwrap(),
            "-c:v",
            "libwebp",
            cover_webp.to_str().unwrap(),
        ]);

        MediaSamples {
            dir,
            mp3_128,
            mp3_320,
            flac,
            ogg,
            flac_51,
            cover_png,
            cover_jpg,
            cover_webp,
        }
    })
}

fn run_ffmpeg(args: &[&str]) {
    let out = std::process::Command::new("ffmpeg")
        .arg("-y")
        .arg("-v")
        .arg("error")
        .args(args)
        .output()
        .expect("run ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg {:?} 失败：{}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 构造带有多个音质 hash 的测试曲目（duration_ms 精确指定）。
pub fn sample_song(
    title: &str,
    artist: &str,
    h128: &str,
    h320: &str,
    hflac: &str,
    duration_ms: u64,
) -> Song {
    let mut hashes = BTreeMap::new();
    hashes.insert("128".into(), h128.to_string());
    if !h320.is_empty() {
        hashes.insert("320".into(), h320.to_string());
    }
    if !hflac.is_empty() {
        hashes.insert("flac".into(), hflac.to_string());
    }
    Song {
        hash: h128.to_string(),
        hashes,
        title: title.to_string(),
        artist: artist.to_string(),
        album: "叶惠美".into(),
        album_id: 966846,
        album_audio_id: 32_100_650,
        mix_song_id: 32_100_650,
        duration_ms,
        cover_url: None,
        privilege: Some(0),
        sizes: BTreeMap::new(),
        bitrate_hint: BTreeMap::new(),
    }
}

pub fn song_search_item(s: &Song) -> Value {
    json!({
        "FileHash": s.hashes.get("128").cloned().unwrap_or_else(|| s.hash.clone()),
        "HQFileHash": s.hashes.get("320").cloned().unwrap_or_default(),
        "SQFileHash": s.hashes.get("flac").cloned().unwrap_or_default(),
        "FileSize": s.sizes.get("128").copied().unwrap_or(3_600_000),
        "HQFileSize": s.sizes.get("320").copied().unwrap_or(9_000_000),
        "SQFileSize": s.sizes.get("flac").copied().unwrap_or(28_000_000),
        "Bitrate": 128,
        "HQBitrate": 320,
        "SongName": s.title,
        "SingerName": s.artist,
        "FileName": format!("{} - {}", s.artist, s.title),
        "AlbumName": s.album,
        "AlbumID": s.album_id.to_string(),
        "MixSongID": s.mix_song_id.to_string(),
        "ID": s.mix_song_id.to_string(),
        "Duration": (s.duration_ms / 1000).max(1),
        "Image": s.cover_url.clone().unwrap_or_default(),
        "Privilege": s.privilege.unwrap_or(0),
    })
}

/// 从请求的 Host 头推导 mock server 的基础 URL（便于在闭包内拼媒体地址）。
pub fn req_base_url(req: &MockRequest) -> String {
    let host = req.header("host").unwrap_or("127.0.0.1");
    format!("http://{host}")
}

/// 通用 mock 路由兜底：覆盖歌词选优、封面查询、权益预检等常见响应。
pub fn standard_mock_router(
    req: &MockRequest,
    song: &Song,
    cover_bytes: &[u8],
    lyric_lrc: Option<&str>,
) -> Option<MockResponse> {
    let server_base = req_base_url(req);
    let server_base = server_base.as_str();
    match req.path.as_str() {
        "/v2/search/song" => {
            return Some(MockResponse::json(&json!({
                "status": 1,
                "data": { "lists": [song_search_item(song)], "total": 1 }
            })));
        }
        "/v2/get_res_privilege/lite" => {
            let body = req.json_body();
            let req_hash = body
                .pointer("/resource/0/hash")
                .and_then(Value::as_str)
                .unwrap_or(&song.hash)
                .to_string();
            let mut goods = Vec::new();
            for (q, level, ext, h) in [
                ("128", 1, "mp3", song.hash_for("128")),
                ("320", 4, "mp3", song.hash_for("320")),
                ("flac", 5, "flac", song.hash_for("flac")),
            ] {
                if let Some(h) = h.filter(|s| !s.is_empty()) {
                    goods.push(json!({
                        "quality": q,
                        "level": level,
                        "hash": h,
                        "privilege": 0,
                        "status": 1,
                        "pay_type": 0,
                        "info": {"extname": ext, "filesize": 5_000_000, "bitrate": 320000}
                    }));
                }
            }
            return Some(MockResponse::json(&json!({
                "status": 1,
                "data": [{
                    "hash": req_hash,
                    "name": song.title,
                    "singername": song.artist,
                    "albumname": song.album,
                    "album_id": song.album_id,
                    "album_audio_id": song.album_audio_id,
                    "relate_goods": goods,
                    "trans_param": {"union_cover": format!("{server_base}/cover_img.jpg")},
                    "info": {"image": format!("{server_base}/cover_img.jpg")}
                }]
            })));
        }
        "/v1/search" => {
            if let Some(lrc) = lyric_lrc.filter(|s| !s.trim().is_empty()) {
                let _ = lrc;
                return Some(MockResponse::json(&json!({
                    "status": 200,
                    "candidates": [{
                        "id": "lyric-1",
                        "accesskey": "ak-1",
                        "song": song.title,
                        "singer": song.artist,
                        "duration": song.duration_ms,
                        "contenttype": 1,
                        "score": 100.0
                    }]
                })));
            }
            return Some(MockResponse::json(
                &json!({"status": 200, "candidates": []}),
            ));
        }
        "/download" => {
            if let Some(lrc) = lyric_lrc {
                use base64::Engine as _;
                return Some(MockResponse::json(&json!({
                    "status": 200,
                    "contenttype": 1,
                    "content": base64::engine::general_purpose::STANDARD.encode(lrc.as_bytes())
                })));
            }
            return Some(MockResponse::json(
                &json!({"status": 200, "error_code": 404, "content": ""}),
            ));
        }
        "/container/v2/image" => {
            return Some(MockResponse::json(&json!({
                "status": 1,
                "data": [{"url": format!("{server_base}/cover_img.jpg"), "image": format!("{server_base}/cover_img.jpg")}]
            })));
        }
        _ if req.path.starts_with("/cover") => {
            return Some(MockResponse::bytes(200, "image/jpeg", cover_bytes.to_vec()));
        }
        _ => {}
    }
    None
}

pub fn assert_no_temp_files(dir: &Path) {
    if !dir.exists() {
        return;
    }
    let leftovers: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".neiro-"))
        .collect();
    assert!(leftovers.is_empty(), "发现未清理的临时文件：{leftovers:?}");
}

pub fn tag_texts(tag: &lofty::tag::Tag) -> Vec<&str> {
    tag.items().filter_map(|it| it.value().text()).collect()
}

/// 用独立工具 ffprobe 读取容器/标签层键值，避免自定义键在 lofty 通用 Tag 映射中被折叠到内部余量。
pub fn ffprobe_tags(path: &Path) -> BTreeMap<String, String> {
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags:stream_tags",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .expect("run ffprobe tags");
    assert!(
        out.status.success(),
        "ffprobe tags failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut map = BTreeMap::new();
    for obj in [
        v.pointer("/format/tags").and_then(Value::as_object),
        v.get("streams")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|s| s.get("tags"))
            .and_then(Value::as_object),
    ]
    .into_iter()
    .flatten()
    {
        for (k, val) in obj {
            if let Some(s) = val.as_str() {
                map.insert(k.to_ascii_uppercase(), s.to_string());
            }
        }
    }
    map
}

pub fn strip_id3v2_len(bytes: &[u8]) -> &[u8] {
    if bytes.len() > 10 && &bytes[..3] == b"ID3" {
        let size = ((bytes[6] as usize & 0x7f) << 21)
            | ((bytes[7] as usize & 0x7f) << 14)
            | ((bytes[8] as usize & 0x7f) << 7)
            | (bytes[9] as usize & 0x7f);
        let footer = if bytes[5] & 0x10 != 0 { 10 } else { 0 };
        return &bytes[(10 + size + footer).min(bytes.len())..];
    }
    bytes
}
