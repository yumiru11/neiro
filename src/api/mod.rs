//! 原生 Rust 酷狗协议客户端（不依赖 Node.js / KuGouMusicApi 服务进程）。
//!
//! - 所有端点基础 URL 均可覆盖，方便离线 mock 集成测试与用户自建反代；
//! - 所有签名参数与线上 URL query 值字符串同源；
//! - `SessionStore` 每次请求短暂快照，响应后短临界区更新 `dfid`/`token`/`t1`，绝不跨 `.await` 持锁；
//! - 不生成伪造滑块 `sid/edt`，遇到 SSA 或 `error_code=20028` 明确提示用户在官方 App 验证。

use crate::config::AppConfig;
use crate::crypto::{
    Params, SessionAes, aes_encrypt_pkcs7, decrypt_register_response, encode_query,
    fixed_aes256_encrypt_hex, playlist_aes_encrypt, rsa_pkcs1_hex, rsa_raw_hex, sign_android,
    sign_track_key, sign_web, value_to_param_string,
};
use crate::error::{Error, Result, safe_endpoint, summarize_api_json, truncate_chars};
use crate::lyric::krc_to_lrc;
use crate::model::{AccountVipStatus, QualityAccess, Song, loose_i64, loose_str, loose_u64};
use crate::platform::{Platform, SRCAPPID, USER_AGENT};
use crate::qr::qr_login_url;
use crate::quality::{parse_account_vip, parse_privilege, privilege_body};
use crate::session::{PlatformSession, SessionStore};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, USER_AGENT as HEADER_UA};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Service {
    Gateway,
    Login,
    QrLogin,
    UserService,
    Lyrics,
    Vip,
    Cover,
}

impl Service {
    pub const ALL: [Service; 7] = [
        Service::Gateway,
        Service::Login,
        Service::QrLogin,
        Service::UserService,
        Service::Lyrics,
        Service::Vip,
        Service::Cover,
    ];

    pub const fn default_base(self) -> &'static str {
        match self {
            Self::Gateway => "https://gateway.kugou.com",
            Self::Login => "https://login.user.kugou.com",
            Self::QrLogin => "https://login-user.kugou.com",
            Self::UserService => "https://userservice.kugou.com",
            Self::Lyrics => "https://lyrics.kugou.com",
            Self::Vip => "https://kugouvip.kugou.com",
            Self::Cover => "https://expendablekmr.kugou.com",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignKind {
    Android,
    Web,
    None,
}

pub struct ApiRequest {
    pub service: Service,
    pub method: Method,
    pub path: String,
    pub params: Params,
    pub body: Vec<u8>,
    pub content_type: Option<String>,
    pub sign: SignKind,
    pub use_default_params: bool,
    pub router: Option<String>,
    pub extra_headers: Vec<(String, String)>,
    pub check_business: bool,
}

impl ApiRequest {
    pub fn get(service: Service, path: &str) -> Self {
        Self {
            service,
            method: Method::GET,
            path: path.to_string(),
            params: Params::new(),
            body: Vec::new(),
            content_type: None,
            sign: SignKind::Android,
            use_default_params: true,
            router: None,
            extra_headers: Vec::new(),
            check_business: true,
        }
    }

    pub fn post(service: Service, path: &str) -> Self {
        Self {
            method: Method::POST,
            ..Self::get(service, path)
        }
    }

    pub fn param(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.params.insert(key.to_string(), value.into());
        self
    }

    pub fn params_object(mut self, value: &Value) -> Self {
        if let Some(map) = value.as_object() {
            for (k, v) in map {
                self.params.insert(k.clone(), v.clone());
            }
        }
        self
    }

    pub fn json_body(mut self, value: &Value) -> Result<Self> {
        self.body = serde_json::to_vec(value)
            .map_err(|e| Error::InvalidArgument(format!("请求体 JSON 序列化失败：{e}")))?;
        self.content_type = Some("application/json; charset=utf-8".to_string());
        Ok(self)
    }

    pub fn raw_body(mut self, body: impl Into<Vec<u8>>, content_type: &str) -> Self {
        self.body = body.into();
        self.content_type = Some(content_type.to_string());
        self
    }

    pub fn sign(mut self, sign: SignKind) -> Self {
        self.sign = sign;
        self
    }

    pub fn default_params(mut self, yes: bool) -> Self {
        self.use_default_params = yes;
        self
    }

    pub fn router(mut self, router: &str) -> Self {
        self.router = Some(router.to_string());
        self
    }

    pub fn header(mut self, key: &str, value: &str) -> Self {
        self.extra_headers
            .push((key.to_string(), value.to_string()));
        self
    }

    pub fn check_business(mut self, yes: bool) -> Self {
        self.check_business = yes;
        self
    }
}

pub struct RawResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub bytes: Vec<u8>,
}

impl RawResponse {
    pub fn json(&self) -> Result<Value> {
        serde_json::from_slice(&self.bytes).map_err(|_| Error::Api {
            endpoint: "response".into(),
            status: self.status,
            message: format!(
                "响应非有效 JSON：{}",
                truncate_chars(&safe_text_preview(&self.bytes), 160)
            ),
        })
    }
}

#[derive(Debug, Clone)]
pub struct LyricCandidate {
    pub id: String,
    pub accesskey: String,
    pub song: String,
    pub singer: String,
    pub duration_ms: u64,
    pub score: f64,
    pub contenttype: i64,
}

#[derive(Debug, Clone)]
pub struct LyricDownload {
    pub lrc: String,
    pub is_krc: bool,
    pub raw_krc: Option<String>,
    pub contenttype: i64,
}

#[derive(Debug, Clone)]
pub struct QrKeyInfo {
    pub key: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrStatus {
    Expired,
    Waiting,
    Scanned,
    Success { token: String, userid: u64 },
}

#[derive(Debug, Clone)]
pub enum QrEvent {
    Created { key: String, url: String },
    Status { status: QrStatus, message: String },
    PollWarning(String),
}

#[derive(Debug, Clone)]
pub struct PlaybackResponse {
    pub urls: Vec<String>,
    pub hash: String,
    pub extname: String,
    pub file_size: u64,
    pub status: i64,
    pub has_offset: bool,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub urls: Vec<String>,
    pub requested_hash: String,
    pub quality: crate::quality::Quality,
    pub route: &'static str,
    pub ext_hint: String,
    pub file_size_hint: u64,
}

pub struct KugouClient {
    platform: Platform,
    pub cfg: AppConfig,
    pub session: Arc<SessionStore>,
    bases: BTreeMap<Service, String>,
    api_http: reqwest::Client,
    media_http: reqwest::Client,
    dfid_lock: AsyncMutex<()>,
    refresh_lock: AsyncMutex<()>,
    user_auth_cache: Mutex<Option<String>>,
}

impl KugouClient {
    pub fn new(cfg: AppConfig, platform: Platform, session: Arc<SessionStore>) -> Result<Self> {
        let mut bases = BTreeMap::new();
        for s in Service::ALL {
            bases.insert(s, s.default_base().to_string());
        }
        let ov = &cfg.endpoints;
        let map = [
            (Service::Gateway, &ov.gateway, "NEIRO_ENDPOINT_GATEWAY"),
            (Service::Login, &ov.login, "NEIRO_ENDPOINT_LOGIN"),
            (Service::QrLogin, &ov.qr_login, "NEIRO_ENDPOINT_QR_LOGIN"),
            (
                Service::UserService,
                &ov.user_service,
                "NEIRO_ENDPOINT_USER_SERVICE",
            ),
            (Service::Lyrics, &ov.lyrics, "NEIRO_ENDPOINT_LYRICS"),
            (Service::Vip, &ov.vip, "NEIRO_ENDPOINT_VIP"),
            (Service::Cover, &ov.cover, "NEIRO_ENDPOINT_COVER"),
        ];
        for (service, opt, env_key) in map {
            if let Some(url) = opt {
                bases.insert(service, url.trim_end_matches('/').to_string());
            } else if let Ok(url) = std::env::var(env_key)
                && !url.trim().is_empty()
            {
                bases.insert(service, url.trim_end_matches('/').to_string());
            }
        }
        // 初始化一次会话快照（确保设备身份已持久化）
        let _ = session.snapshot(platform)?;

        let mut api_builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(cfg.connect_timeout_secs.max(3)))
            .user_agent(USER_AGENT)
            .gzip(true);
        let mut media_builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(cfg.connect_timeout_secs.max(3)))
            .user_agent(USER_AGENT)
            .gzip(false);
        if let Some(proxy) = cfg.proxy.as_deref().filter(|p| !p.trim().is_empty()) {
            let p = reqwest::Proxy::all(proxy)
                .map_err(|e| Error::Config(format!("代理地址 {proxy} 无效：{e}")))?;
            api_builder = api_builder.proxy(p.clone());
            media_builder = media_builder.proxy(p);
        }
        let api_http = api_builder
            .build()
            .map_err(|e| Error::Config(format!("初始化 HTTP 客户端失败：{e}")))?;
        let media_http = media_builder
            .build()
            .map_err(|e| Error::Config(format!("初始化下载客户端失败：{e}")))?;

        Ok(Self {
            platform,
            cfg,
            session,
            bases,
            api_http,
            media_http,
            dfid_lock: AsyncMutex::new(()),
            refresh_lock: AsyncMutex::new(()),
            user_auth_cache: Mutex::new(None),
        })
    }

    pub fn platform(&self) -> Platform {
        self.platform
    }

    pub fn media_client(&self) -> &reqwest::Client {
        &self.media_http
    }

    pub fn base_url(&self, service: Service) -> &str {
        self.bases
            .get(&service)
            .map(String::as_str)
            .unwrap_or(service.default_base())
    }

    pub fn body_idle_timeout(&self) -> Duration {
        Duration::from_secs(self.cfg.body_idle_timeout_secs.max(3))
    }

    fn default_params(&self, sess: &PlatformSession) -> Params {
        let mut p = Params::new();
        p.insert("dfid".into(), json!(sess.dfid_or_dash()));
        p.insert("mid".into(), json!(sess.mid));
        p.insert("uuid".into(), json!("-"));
        p.insert("appid".into(), json!(self.platform.appid()));
        p.insert("clientver".into(), json!(self.platform.clientver()));
        let now = now_secs();
        p.insert("clienttime".into(), json!(now));
        if !sess.token.is_empty() {
            p.insert("token".into(), json!(sess.token));
        }
        if sess.userid != 0 {
            p.insert("userid".into(), json!(sess.userid));
        }
        p
    }

    pub async fn send(&self, req: ApiRequest) -> Result<RawResponse> {
        let sess = self.session.snapshot(self.platform)?;
        let mut params = if req.use_default_params {
            self.default_params(&sess)
        } else {
            Params::new()
        };
        for (k, v) in &req.params {
            params.insert(k.clone(), v.clone());
        }

        match req.sign {
            SignKind::Android => {
                let sig = sign_android(&params, &req.body, self.platform.android_salt());
                params.insert("signature".into(), json!(sig));
            }
            SignKind::Web => {
                let sig = sign_web(&params, &req.body);
                params.insert("signature".into(), json!(sig));
            }
            SignKind::None => {}
        }

        let base = self.base_url(req.service).trim_end_matches('/');
        let path = if req.path.starts_with('/') {
            req.path.clone()
        } else {
            format!("/{}", req.path)
        };
        let query = encode_query(&params);
        let full_url = if query.is_empty() {
            format!("{base}{path}")
        } else {
            format!("{base}{path}?{query}")
        };
        let endpoint_label = format!("{} {}", req.method, safe_endpoint(&full_url));

        let mut builder = self.api_http.request(req.method.clone(), &full_url);
        let mut headers = HeaderMap::new();
        headers.insert(HEADER_UA, HeaderValue::from_static(USER_AGENT));
        let dfid = sess.dfid_or_dash().to_string();
        headers.insert("dfid", header_value(&dfid)?);
        let ct_header = params
            .get("clienttime")
            .map(value_to_param_string)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| now_secs().to_string());
        headers.insert("clienttime", header_value(&ct_header)?);
        headers.insert("mid", header_value(&sess.mid)?);
        headers.insert("kg-rc", HeaderValue::from_static("1"));
        headers.insert("kg-thash", HeaderValue::from_static("5d816a0"));
        headers.insert("kg-rec", HeaderValue::from_static("1"));
        headers.insert(
            "kg-rf",
            HeaderValue::from_static("B9EDA08A64250DEFFBCADDEE00F8F25F"),
        );
        if let Some(router) = req.router.as_deref() {
            headers.insert("x-router", header_value(router)?);
        }
        if !req.body.is_empty() {
            let ct = req
                .content_type
                .as_deref()
                .unwrap_or("application/json; charset=utf-8");
            headers.insert(CONTENT_TYPE, header_value(ct)?);
        }
        let mut cookie = format!(
            "dfid={dfid}; KUGOU_API_GUID={}; KUGOU_API_DEV={}; KUGOU_API_MID={}",
            sess.guid, sess.dev, sess.mid
        );
        if !sess.token.is_empty() {
            cookie.push_str(&format!("; token={}; userid={}", sess.token, sess.userid));
        }
        headers.insert("cookie", header_value(&cookie)?);

        builder = builder.headers(headers);
        for (k, v) in &req.extra_headers {
            builder = builder.header(
                HeaderName::from_bytes(k.as_bytes())
                    .map_err(|_| Error::InvalidArgument(format!("非法请求头名称：{k}")))?,
                header_value(v)?,
            );
        }
        if !req.body.is_empty() {
            builder = builder.body(req.body.clone());
        }
        builder = builder.timeout(Duration::from_secs(self.cfg.api_timeout_secs.max(3)));

        let resp = builder
            .send()
            .await
            .map_err(|e| Error::http(&endpoint_label, e))?;
        let status = resp.status();
        let headers = resp.headers().clone();

        if let Some(ssa) = headers
            .get("ssa-code")
            .or_else(|| headers.get("SSA-CODE"))
            .and_then(|v| v.to_str().ok())
        {
            return Err(Error::SsaRequired(format!(
                "端点 {endpoint_label} 返回 ssa-code={ssa}"
            )));
        }

        // 短临界区合并 Set-Cookie 中的 dfid / t1，不覆盖另一平台字段
        let mut cookie_dfid: Option<String> = None;
        let mut cookie_t1: Option<String> = None;
        for val in headers.get_all("set-cookie").iter() {
            if let Ok(s) = val.to_str()
                && let Some(first) = s.split(';').next()
                && let Some((k, v)) = first.trim().split_once('=')
            {
                if k == "dfid" && v.len() >= 6 && v != "-" {
                    cookie_dfid = Some(v.to_string());
                } else if k == "t1" && !v.is_empty() {
                    cookie_t1 = Some(v.to_string());
                }
            }
        }
        if cookie_dfid.is_some() || cookie_t1.is_some() {
            let _ = self.session.update(self.platform, |s| {
                if let Some(d) = &cookie_dfid {
                    s.dfid = d.clone();
                }
                if let Some(t1) = &cookie_t1 {
                    s.t1 = t1.clone();
                }
            });
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::http(&endpoint_label, e))?
            .to_vec();

        if !status.is_success() {
            let message = if bytes.first() == Some(&b'{') {
                serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .map(|v| summarize_api_json(&v))
                    .unwrap_or_else(|| truncate_chars(&safe_text_preview(&bytes), 160))
            } else {
                let preview = safe_text_preview(&bytes);
                if preview.trim().is_empty() {
                    status.canonical_reason().unwrap_or("HTTP 错误").to_string()
                } else if preview.contains("<html") || preview.contains("<HTML") {
                    "上游返回 HTML 错误页（网关路由或目标服务异常）".to_string()
                } else {
                    truncate_chars(&preview, 160)
                }
            };
            return Err(Error::Api {
                endpoint: endpoint_label,
                status: status.as_u16(),
                message,
            });
        }

        let _ = (status, bytes.len());
        let raw = RawResponse {
            status: status.as_u16(),
            headers,
            bytes,
        };
        if req.check_business {
            let val = raw.json().map_err(|e| Error::Api {
                endpoint: endpoint_label.clone(),
                status: raw.status,
                message: e.to_string(),
            })?;
            check_business_json(&endpoint_label, raw.status, &val)?;
        }
        Ok(raw)
    }

    pub async fn send_json(&self, req: ApiRequest) -> Result<Value> {
        let check = req.check_business;
        let raw = self.send(req).await?;
        let val = raw.json()?;
        if check {
            check_business_json("business", raw.status, &val)?;
        }
        Ok(val)
    }

    // -------------------- 设备注册 --------------------

    pub async fn ensure_dfid(&self, force: bool) -> Result<String> {
        let cur = self.session.snapshot(self.platform)?;
        if !force && !cur.dfid.is_empty() {
            return Ok(cur.dfid);
        }
        let _guard = self.dfid_lock.lock().await;
        let cur = self.session.snapshot(self.platform)?;
        if !force && !cur.dfid.is_empty() {
            return Ok(cur.dfid);
        }

        let fp = json!({
            "availableRamSize": 4983533568u64,
            "availableRomSize": 48114719u64,
            "availableSDSize": 48114717u64,
            "basebandVer": "",
            "batteryLevel": 100,
            "batteryStatus": 3,
            "brand": "Redmi",
            "buildSerial": "unknown",
            "device": "marble",
            "imei": cur.guid,
            "imsi": "",
            "manufacturer": "Xiaomi",
            "uuid": cur.guid,
            "accelerometer": false,
            "accelerometerValue": "",
            "gravity": false,
            "gravityValue": "",
            "gyroscope": false,
            "gyroscopeValue": "",
            "light": false,
            "lightValue": "",
            "magnetic": false,
            "magneticValue": "",
            "orientation": false,
            "orientationValue": "",
            "pressure": false,
            "pressureValue": "",
            "step_counter": false,
            "step_counterValue": "",
            "temperature": false,
            "temperatureValue": ""
        });
        let plain = serde_json::to_vec(&fp).map_err(|e| Error::Crypto(e.to_string()))?;
        let (short_key, body_b64) = playlist_aes_encrypt(&plain);
        let p_plain = format!(
            "{{\"aes\":\"{}\",\"uid\":{},\"token\":{}}}",
            short_key,
            cur.userid,
            serde_json::to_string(&cur.token).unwrap_or_else(|_| "\"\"".into())
        );
        let p_hex = rsa_pkcs1_hex(self.platform.rsa_pem(), p_plain.as_bytes())?;

        let req = ApiRequest::post(Service::UserService, "/risk/v3/r_register_dev")
            .param("part", 1)
            .param("platid", 1)
            .param("p", p_hex)
            .raw_body(body_b64.into_bytes(), "application/json; charset=utf-8")
            .check_business(false);
        let raw = self.send(req).await?;
        if raw.bytes.iter().take(32).all(|b| b.is_ascii())
            && let Ok(v) = serde_json::from_slice::<Value>(&raw.bytes)
        {
            let ec = v.get("error_code").map(|v| loose_i64(Some(v))).unwrap_or(0);
            if ec == 20028 {
                return Err(Error::SsaRequired(
                    "设备注册接口返回需要安全验证（20028）".into(),
                ));
            }
        }
        let dec = decrypt_register_response(&raw.bytes, &short_key).map_err(|e| {
            Error::Crypto(format!("设备注册响应解密失败（HTTP {}）：{e}", raw.status))
        })?;
        let val: Value = serde_json::from_slice(&dec).map_err(|_| {
            Error::Crypto(format!(
                "设备注册解密结果不是 JSON：{}",
                truncate_chars(&safe_text_preview(&dec), 120)
            ))
        })?;
        if let Some(ec) = val
            .get("error_code")
            .map(|v| loose_i64(Some(v)))
            .filter(|&ec| ec != 0)
            && ec == 20028
        {
            return Err(Error::SsaRequired("设备注册返回 error_code=20028".into()));
        }
        let dfid = val
            .pointer("/data/dfid")
            .map(|v| loose_str(Some(v)))
            .unwrap_or_default();
        if dfid.is_empty() {
            return Err(Error::Api {
                endpoint: "register_dev".into(),
                status: raw.status,
                message: summarize_api_json(&val),
            });
        }
        self.session
            .update(self.platform, |s| s.dfid = dfid.clone())?;
        Ok(dfid)
    }

    // -------------------- 登录、扫码、续期 --------------------

    pub async fn qr_create(&self) -> Result<QrKeyInfo> {
        let qrcode_txt = format!(
            "https://h5.kugou.com/apps/loginQRCode/html/index.html?appid={}&",
            self.platform.appid()
        );
        let req = ApiRequest::get(Service::QrLogin, "/v2/qrcode")
            .param("appid", 1001)
            .param("type", 1)
            .param("plat", 4)
            .param("qrcode_txt", qrcode_txt)
            .param("srcappid", SRCAPPID)
            .sign(SignKind::Web);
        let val = self.send_json(req).await?;
        let key = val
            .pointer("/data/qrcode")
            .map(|v| loose_str(Some(v)))
            .unwrap_or_default();
        if key.is_empty() {
            return Err(Error::Api {
                endpoint: "qr_create".into(),
                status: 200,
                message: format!("未返回二维码 key：{}", summarize_api_json(&val)),
            });
        }
        let url = qr_login_url(&key);
        Ok(QrKeyInfo { key, url })
    }

    pub async fn qr_check(&self, key: &str) -> Result<QrStatus> {
        let req = ApiRequest::get(Service::QrLogin, "/v2/get_userinfo_qrcode")
            .param("plat", 4)
            .param("appid", 1001)
            .param("srcappid", SRCAPPID)
            .param("qrcode", key.to_string())
            .param("dev", self.session.snapshot(self.platform)?.dev)
            .sign(SignKind::Web);
        let val = self.send_json(req).await?;
        let data = val.get("data").cloned().unwrap_or_else(|| json!({}));
        let status = loose_i64(data.get("status"));
        Ok(match status {
            0 => QrStatus::Expired,
            2 => QrStatus::Scanned,
            4 => {
                let token = loose_str(data.get("token"));
                let userid = loose_u64(data.get("userid"));
                if token.is_empty() || userid == 0 {
                    return Err(Error::Api {
                        endpoint: "qr_check".into(),
                        status: 200,
                        message: "二维码已授权但响应缺少 token/userid".into(),
                    });
                }
                self.session.update(self.platform, |s| {
                    s.token = token.clone();
                    s.userid = userid;
                    if let Some(t1) = data.get("t1") {
                        let t1s = loose_str(Some(t1));
                        if !t1s.is_empty() {
                            s.t1 = t1s;
                        }
                    }
                })?;
                QrStatus::Success { token, userid }
            }
            _ => QrStatus::Waiting,
        })
    }

    pub async fn login_qr(
        &self,
        timeout: Duration,
        mut on_event: impl FnMut(QrEvent) + Send,
    ) -> Result<PlatformSession> {
        // 注册 dfid 失败不阻断扫码创建（例如服务离线或已有限流）
        if let Err(e) = self.ensure_dfid(false).await {
            on_event(QrEvent::PollWarning(format!(
                "设备指纹预注册未完成（不影响尝试扫码）：{e}"
            )));
        }
        let qr = self.qr_create().await?;
        on_event(QrEvent::Created {
            key: qr.key.clone(),
            url: qr.url.clone(),
        });

        let deadline = std::time::Instant::now() + timeout;
        let mut last_state: Option<QrStatus> = None;
        let mut consecutive_errors = 0usize;
        while std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(1800)).await;
            match self.qr_check(&qr.key).await {
                Ok(st) => {
                    consecutive_errors = 0;
                    let changed =
                        last_state.as_ref() != Some(&st) || matches!(st, QrStatus::Success { .. });
                    if changed {
                        let msg = match &st {
                            QrStatus::Expired => "二维码已过期",
                            QrStatus::Waiting => "等待扫码（请使用对应平台 App 扫码）",
                            QrStatus::Scanned => "已扫码，请在手机上确认登录",
                            QrStatus::Success { .. } => "登录成功",
                        };
                        on_event(QrEvent::Status {
                            status: st.clone(),
                            message: msg.to_string(),
                        });
                        last_state = Some(st.clone());
                    }
                    match st {
                        QrStatus::Expired => {
                            return Err(Error::Qr(
                                "二维码已过期，请重新执行 login 或在 TUI 中重新发起登录".into(),
                            ));
                        }
                        QrStatus::Success { userid, .. } => {
                            let sess = self.session.snapshot(self.platform)?;
                            on_event(QrEvent::Status {
                                status: QrStatus::Success {
                                    token: String::new(),
                                    userid,
                                },
                                message: format!("登录成功，userid={userid}"),
                            });
                            return Ok(sess);
                        }
                        _ => {}
                    }
                }
                Err(e) => {
                    consecutive_errors += 1;
                    on_event(QrEvent::PollWarning(truncate_chars(&e.to_string(), 160)));
                    if consecutive_errors >= 12 {
                        return Err(Error::Qr(format!(
                            "连续多次轮询二维码状态失败，最后错误：{e}"
                        )));
                    }
                }
            }
        }
        Err(Error::Timeout(
            "扫码登录超时，请重新发起并在二维码有效期内确认".into(),
        ))
    }

    pub async fn refresh_token(&self) -> Result<PlatformSession> {
        let _guard = self.refresh_lock.lock().await;
        let sess = self.session.snapshot(self.platform)?;
        if !sess.is_logged_in() {
            return Err(Error::AuthRequired("刷新 token 需要先扫码登录".into()));
        }
        let now_ms = now_millis();
        let now_s = now_ms / 1000;
        let aes = SessionAes::random();
        let p3_plain = format!(
            "{{\"clienttime\":{now_s},\"token\":{}}}",
            serde_json::to_string(&sess.token).unwrap_or_default()
        );
        let (p3_key, p3_iv) = self.platform.p3_aes();
        let p3 = fixed_aes256_encrypt_hex(p3_plain.as_bytes(), p3_key, p3_iv)?;
        let params_ct = aes.encrypt_hex(b"{}")?;
        let pk_plain = format!(
            "{{\"clienttime_ms\":{now_ms},\"key\":\"{}\"}}",
            aes.temp_key
        );
        let pk = rsa_raw_hex(self.platform.rsa_pem(), pk_plain.as_bytes())?;

        let mut body = json!({
            "dfid": sess.dfid_or_dash(),
            "p3": p3,
            "plat": 1,
            "pk": pk,
            "params": params_ct,
            "userid": sess.userid,
            "clienttime_ms": now_ms,
            "t3": "MCwwLDAsMCwwLDAsMCwwLDA=",
        });
        if self.platform == Platform::Lite {
            let (t1k, t1iv) = ("5e4ef500e9597fe004bd09a46d8add98", "04bd09a46d8add98");
            let (t2k, t2iv) = ("fd14b35e3f81af3817a20ae7adae7020", "17a20ae7adae7020");
            let t1_plain = format!("{}|{now_ms}", sess.t1);
            let t2_plain = format!(
                "{}|0f607264fc6318a92b9e13c65db7cd3c|{}|{}|{now_ms}",
                sess.guid, sess.mac, sess.dev
            );
            let t1 = hex_encrypt_ascii_key(&t1_plain, t1k, t1iv)?;
            let t2 = hex_encrypt_ascii_key(&t2_plain, t2k, t2iv)?;
            if let Some(obj) = body.as_object_mut() {
                obj.insert("t1".into(), json!(t1));
                obj.insert("t2".into(), json!(t2));
                obj.insert("dev".into(), json!(sess.dev));
            }
        } else if let Some(obj) = body.as_object_mut() {
            obj.insert("t1".into(), json!(0));
            obj.insert("t2".into(), json!(0));
        }

        let req = ApiRequest::post(Service::Login, "/v5/login_by_token")
            .json_body(&body)?
            .header("Content-Type", "application/json;charset=utf-8");
        let val = self.send_json(req).await?;
        if loose_i64(val.get("status")) != 1 {
            return Err(Error::AuthExpired(format!(
                "续期接口未返回 status=1：{}",
                summarize_api_json(&val)
            )));
        }
        let mut data = val.get("data").cloned().unwrap_or_else(|| json!({}));
        let secu = data
            .get("secu_params")
            .or_else(|| data.get("secuParams"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(secu_hex) = secu
            && !secu_hex.is_empty()
        {
            let plain = aes.decrypt_hex(&secu_hex)?;
            if let Ok(dec_val) = serde_json::from_slice::<Value>(&plain) {
                match dec_val {
                    Value::Object(map) => {
                        if let Some(obj) = data.as_object_mut() {
                            for (k, v) in map {
                                obj.insert(k, v);
                            }
                        }
                    }
                    Value::String(s) if !s.is_empty() => {
                        if let Some(obj) = data.as_object_mut() {
                            obj.insert("token".into(), json!(s));
                        }
                    }
                    _ => {}
                }
            }
        }
        let new_token = data
            .get("token")
            .map(|v| loose_str(Some(v)))
            .filter(|s| !s.is_empty())
            .unwrap_or(sess.token);
        let new_uid = loose_u64(data.get("userid"));
        let new_uid = if new_uid == 0 { sess.userid } else { new_uid };
        let t1_str = data
            .get("t1")
            .map(|v| loose_str(Some(v)))
            .filter(|s| !s.is_empty());

        let updated = self.session.update(self.platform, |s| {
            s.token = new_token;
            s.userid = new_uid;
            if let Some(t1) = t1_str {
                s.t1 = t1;
            }
        })?;
        Ok(updated)
    }

    pub async fn union_vip(&self) -> Result<AccountVipStatus> {
        let logged_in = self.session.snapshot(self.platform)?.is_logged_in();
        if !logged_in {
            return Ok(AccountVipStatus {
                logged_in: false,
                ..AccountVipStatus::default()
            });
        }
        // 与 youth_union_vip.js 一致：GET，query 参数
        let req = ApiRequest::get(Service::Vip, "/v1/get_union_vip")
            .param("busi_type", "concept")
            .param("opt_product_types", "dvip,qvip")
            .param("product_type", "svip");
        let val = self.send_json(req).await?;
        Ok(parse_account_vip(
            val.get("data").unwrap_or(&Value::Null),
            true,
        ))
    }

    // -------------------- 搜索、权益、KMR、封面 --------------------

    pub async fn search(&self, keyword: &str, page: u32, pagesize: u32) -> Result<Vec<Song>> {
        if keyword.trim().is_empty() {
            return Err(Error::InvalidArgument("搜索关键词不能为空".into()));
        }
        let mut req = ApiRequest::get(Service::Gateway, "/v2/search/song")
            .param("keyword", keyword.trim().to_string())
            .param("page", page.max(1))
            .param("pagesize", pagesize.clamp(1, 50))
            .param("platform", "AndroidFilter")
            .param("iscorrection", 1)
            .param("privilegefilter", 0)
            .param("area_code", 1)
            .param("dopicfull", 1)
            .router("complexsearch.kugou.com");
        if self.platform == Platform::Lite {
            req = req.param("clientver", 201);
        }
        let val = self.send_json(req).await?;
        let lists = val
            .pointer("/data/lists")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::Api {
                endpoint: "search".into(),
                status: 200,
                message: format!("搜索响应缺少 data.lists：{}", summarize_api_json(&val)),
            })?;
        Ok(lists.iter().filter_map(Song::from_search_value).collect())
    }

    /// KMR 元数据补充（返回更新条数）。失败为非致命，调用方可忽略。
    pub async fn enrich_kmr(&self, songs: &mut [Song]) -> Result<usize> {
        let ids: Vec<u64> = songs
            .iter()
            .map(|s| {
                if s.mix_song_id != 0 {
                    s.mix_song_id
                } else {
                    s.album_audio_id
                }
            })
            .filter(|id| *id != 0)
            .take(30)
            .collect();
        if ids.is_empty() {
            return Ok(0);
        }
        let entities: Vec<Value> = ids.iter().map(|id| json!({"entity_id": id})).collect();
        let body = json!({
            "data": entities,
            "fields": "base,audio_info,album_info",
        });
        let req = ApiRequest::post(Service::Gateway, "/kmr/v2/audio")
            .json_body(&body)?
            .router("openapi.kugou.com")
            .header("KG-TID", "238");
        let val = self.send_json(req).await?;
        let arr = val.get("data").and_then(Value::as_array);
        let Some(arr) = arr else { return Ok(0) };
        let mut updated = 0usize;
        for item in arr {
            let entity = item
                .pointer("/base/entity_id")
                .or_else(|| item.pointer("/base/mix_song_id"))
                .or_else(|| item.get("entity_id"))
                .or_else(|| item.get("album_audio_id"))
                .map(|v| loose_u64(Some(v)))
                .unwrap_or(0);
            let mut matched = false;
            for s in songs.iter_mut() {
                let sid = if s.mix_song_id != 0 {
                    s.mix_song_id
                } else {
                    s.album_audio_id
                };
                if (entity != 0 && sid == entity) || (!matched && entity == 0) {
                    s.merge_kmr(item);
                    matched = true;
                    updated += 1;
                    if entity != 0 {
                        break;
                    }
                }
            }
        }
        Ok(updated)
    }

    pub async fn privilege_batch(
        &self,
        songs: &[Song],
        membership: Option<&AccountVipStatus>,
    ) -> Result<Vec<Vec<QualityAccess>>> {
        if songs.is_empty() {
            return Ok(Vec::new());
        }
        let mut body = privilege_body(&songs[0]);
        let resources: Vec<Value> = songs
            .iter()
            .map(|s| {
                json!({
                    "type": "audio",
                    "page_id": 0,
                    "hash": s.hash.to_ascii_lowercase(),
                    "album_id": s.album_id,
                })
            })
            .collect();
        if let Some(obj) = body.as_object_mut() {
            obj.insert("appid".into(), json!(self.platform.appid()));
            obj.insert("clientver".into(), json!(self.platform.clientver()));
            obj.insert("resource".into(), json!(resources));
        }
        let req = ApiRequest::post(Service::Gateway, "/v2/get_res_privilege/lite")
            .json_body(&body)?
            .router("media.store.kugou.com");
        let val = self.send_json(req).await?;
        let data = val.get("data").and_then(Value::as_array);
        Ok(songs
            .iter()
            .map(|s| {
                let mut single = val.clone();
                if let Some(arr) = data {
                    let matched = arr
                        .iter()
                        .find(|item| loose_str(item.get("hash")).eq_ignore_ascii_case(&s.hash))
                        .cloned();
                    if let Some(obj) = single.as_object_mut() {
                        obj.insert(
                            "data".into(),
                            json!(matched.into_iter().collect::<Vec<_>>()),
                        );
                    }
                }
                parse_privilege(&single, s, membership)
            })
            .collect())
    }

    pub async fn privilege(
        &self,
        song: &Song,
        membership: Option<&AccountVipStatus>,
    ) -> Result<Vec<QualityAccess>> {
        let mut v = self
            .privilege_batch(std::slice::from_ref(song), membership)
            .await?;
        Ok(v.pop().unwrap_or_default())
    }

    /// 从权益接口的 `data[i].info.image` 或 `trans_param.union_cover` 提取封面 URL 模板。
    pub async fn enrich_covers_from_privilege(&self, songs: &mut [Song]) -> Result<usize> {
        if songs.is_empty() {
            return Ok(0);
        }
        let mut body = privilege_body(&songs[0]);
        let resources: Vec<Value> = songs
            .iter()
            .map(|s| {
                json!({
                    "type": "audio",
                    "page_id": 0,
                    "hash": s.hash.to_ascii_lowercase(),
                    "album_id": s.album_id,
                })
            })
            .collect();
        if let Some(obj) = body.as_object_mut() {
            obj.insert("appid".into(), json!(self.platform.appid()));
            obj.insert("clientver".into(), json!(self.platform.clientver()));
            obj.insert("resource".into(), json!(resources));
        }
        let val = self
            .send_json(
                ApiRequest::post(Service::Gateway, "/v2/get_res_privilege/lite")
                    .json_body(&body)?
                    .router("media.store.kugou.com"),
            )
            .await?;
        let Some(arr) = val.get("data").and_then(Value::as_array) else {
            return Ok(0);
        };
        let mut n = 0;
        for s in songs.iter_mut() {
            let item = arr
                .iter()
                .find(|it| loose_str(it.get("hash")).eq_ignore_ascii_case(&s.hash));
            if let Some(it) = item {
                let candidate = it
                    .pointer("/info/image")
                    .map(|v| loose_str(Some(v)))
                    .unwrap_or_default();
                let candidate = if candidate.starts_with("http") {
                    candidate
                } else {
                    it.pointer("/trans_param/union_cover")
                        .map(|v| loose_str(Some(v)))
                        .unwrap_or_default()
                };
                if candidate.starts_with("http") {
                    s.cover_url = Some(candidate);
                    n += 1;
                }
            }
        }
        Ok(n)
    }

    pub async fn cover_image_urls(
        &self,
        hash: &str,
        album_id: u64,
        album_audio_id: u64,
    ) -> Result<Vec<String>> {
        let data = json!([{
            "album_id": album_id,
            "hash": hash,
            "album_audio_id": album_audio_id,
        }]);
        let req = ApiRequest::get(Service::Cover, "/container/v2/image")
            .param("album_image_type", "-3")
            .param("appid", self.platform.appid())
            .param("clientver", self.platform.clientver())
            .param("author_image_type", "3,4,5")
            .param("count", 5)
            .param("data", data)
            .param("isCdn", 1)
            .param("publish_time", 1)
            .default_params(false);
        let val = self.send_json(req).await?;
        let mut urls = Vec::new();
        collect_image_urls(&val, &mut urls);
        let mut seen = HashSet::new();
        urls.retain(|u| seen.insert(u.clone()));
        Ok(urls)
    }

    pub async fn download_cover_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let safe = safe_endpoint(url);
        let resp = self
            .media_client()
            .get(url)
            .timeout(Duration::from_secs(self.cfg.api_timeout_secs.max(5)))
            .send()
            .await
            .map_err(|e| Error::http(&safe, e))?;
        if !resp.status().is_success() {
            return Err(Error::Api {
                endpoint: safe,
                status: resp.status().as_u16(),
                message: "封面下载 HTTP 状态非 2xx".into(),
            });
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::http("cover", e))?
            .to_vec();
        if bytes.len() > 12 * 1024 * 1024 {
            return Err(Error::Tag("封面图片超过 12MB，已跳过".into()));
        }
        Ok(bytes)
    }

    // -------------------- 播放 URL（直连 + Auth） --------------------

    async fn playback_direct_raw(
        &self,
        hash: &str,
        q: crate::quality::Quality,
        album_id: u64,
        album_audio_id: u64,
    ) -> Result<PlaybackResponse> {
        let sess = self.session.snapshot(self.platform)?;
        let h = hash.trim().to_ascii_lowercase();
        let key = sign_track_key(
            &h,
            self.platform.key_salt(),
            self.platform.appid(),
            &sess.mid,
            sess.userid,
        );
        let params = json!({
            "album_id": album_id,
            "area_code": 1,
            "hash": h,
            "ssa_flag": "is_fromtrack",
            "version": 11430,
            "page_id": self.platform.page_id(),
            "quality": q.as_param(),
            "album_audio_id": album_audio_id,
            "behavior": "play",
            "pid": self.platform.pid(),
            "cmd": 26,
            "pidversion": 3001,
            "IsFreePart": 0,
            "ppage_id": self.platform.ppage_id(),
            "cdnBackup": 1,
            "module": "",
            "clientver": 11430,
            "key": key,
        });
        let req = ApiRequest::get(Service::Gateway, "/v5/url")
            .params_object(&params)
            .router("trackercdn.kugou.com")
            .check_business(false);
        let raw = self.send(req).await?;
        let val: Value = serde_json::from_slice(&raw.bytes).map_err(|_| Error::Api {
            endpoint: "/v5/url".into(),
            status: raw.status,
            message: "播放链接接口返回非 JSON".into(),
        })?;
        // 若业务明确是风控/凭证错误，抛出对应错误以便上层处理
        let ec = val
            .get("error_code")
            .map(|v| loose_i64(Some(v)))
            .unwrap_or(0);
        if ec == 20028 {
            return Err(Error::SsaRequired("/v5/url 返回 20028 需要安全验证".into()));
        }
        if ec == 20017 {
            return Err(Error::AuthExpired("token 已过期（20017）".into()));
        }
        Ok(parse_playback_value(&val))
    }

    async fn user_verify(&self) -> Result<String> {
        let cached = self
            .user_auth_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(a) = cached {
            return Ok(a);
        }
        let req = ApiRequest::get(Service::Gateway, "/v1/user_verify")
            .param("module_id", 51)
            .router("trackercdngz.kugou.com");
        let val = self.send_json(req).await?;
        let auth = val
            .pointer("/data/auth")
            .map(|v| loose_str(Some(v)))
            .unwrap_or_default();
        if auth.is_empty() {
            return Err(Error::NotAuthorized(format!(
                "user_verify 未返回用户 auth：{}",
                summarize_api_json(&val)
            )));
        }
        *self
            .user_auth_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(auth.clone());
        Ok(auth)
    }

    async fn playback_auth_raw(
        &self,
        hash: &str,
        q: crate::quality::Quality,
        album_id: u64,
        album_audio_id: u64,
    ) -> Result<PlaybackResponse> {
        let user_auth = self.user_verify().await?;
        let h = hash.trim().to_ascii_lowercase();
        let auth_req = ApiRequest::get(Service::Gateway, "/v1/authorization")
            .param("authorization", user_auth)
            .param("module_id", 51)
            .param("album_audio_id", album_audio_id)
            .param("clientver", 11561)
            .param("hash", h.clone())
            .router("trackercdngz.kugou.com");
        let auth_val = match self.send_json(auth_req).await {
            Ok(v) => v,
            Err(e) => {
                // 用户级 auth 过期时清理缓存后重试一次
                *self
                    .user_auth_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                let fresh = self.user_verify().await?;
                let req2 = ApiRequest::get(Service::Gateway, "/v1/authorization")
                    .param("authorization", fresh)
                    .param("module_id", 51)
                    .param("album_audio_id", album_audio_id)
                    .param("clientver", 11561)
                    .param("hash", h.clone())
                    .router("trackercdngz.kugou.com");
                let _ = e;
                self.send_json(req2).await?
            }
        };
        let song_auth = auth_val
            .pointer("/data/auth")
            .map(|v| loose_str(Some(v)))
            .unwrap_or_default();
        let open_time = auth_val
            .pointer("/data/open_time")
            .cloned()
            .unwrap_or(Value::Null);
        if song_auth.is_empty() && open_time.is_null() {
            return Err(Error::NotAuthorized(format!(
                "单曲 authorization 未返回 auth/open_time：{}",
                summarize_api_json(&auth_val)
            )));
        }

        let sess = self.session.snapshot(self.platform)?;
        let key = sign_track_key(
            &h,
            self.platform.key_salt(),
            self.platform.appid(),
            &sess.mid,
            sess.userid,
        );
        let params = json!({
            "album_id": album_id,
            "area_code": 1,
            "module": "",
            "hash": h,
            "need_m": 0,
            "ssa_flag": "is_fromtrack",
            "version": 11430,
            "open_time": open_time,
            "ptype": 0,
            "need_ogg": 1,
            "page_id": self.platform.page_id(),
            "auth": song_auth,
            "mtype": 0,
            "quality": q.as_param(),
            "album_audio_id": album_audio_id,
            "behavior": "play",
            "pid": self.platform.pid(),
            "module_id": 51,
            "cmd": 26,
            "ppage_id": self.platform.ppage_id(),
            "clientver": 11561,
            "pidversion": 3001,
            "cdnBackup": 1,
            "key": key,
        });
        // 与 song_url_auth.js 一致：发往 gateway `/tracker/v5/url`，不额外设置 x-router
        let req = ApiRequest::get(Service::Gateway, "/tracker/v5/url")
            .params_object(&params)
            .check_business(false);
        let raw = self.send(req).await?;
        let val: Value = serde_json::from_slice(&raw.bytes).map_err(|_| Error::Api {
            endpoint: "/tracker/v5/url".into(),
            status: raw.status,
            message: "Auth 播放链接接口返回非 JSON".into(),
        })?;
        Ok(parse_playback_value(&val))
    }

    /// 按 (quality, resource_hash) 解析可下载的完整曲直链候选（主 URL + 备用 URL）。
    /// 绝不拼接试听片段，拒绝带 `hash_offset` 的结果。
    pub async fn resolve_stream_for_quality(
        &self,
        song: &Song,
        q: crate::quality::Quality,
        resource_hash: &str,
    ) -> Result<ResolvedStream> {
        if resource_hash.trim().is_empty() {
            return Err(Error::QualityDowngrade(format!(
                "音质 {} 没有匹配的资源 hash，拒绝用其它音质 hash 代替",
                q.as_param()
            )));
        }
        let logged_in = self.session.snapshot(self.platform)?.is_logged_in();
        let try_auth_first = self.cfg.prefer_auth_chain && logged_in;

        let mut errors = Vec::new();
        let routes: Vec<&str> = if try_auth_first {
            vec!["auth", "direct"]
        } else {
            vec!["direct", "auth"]
        };
        for route in routes {
            if route == "auth" && !logged_in {
                continue;
            }
            let attempt: Result<(PlaybackResponse, bool)> = match route {
                "direct" => self
                    .playback_direct_raw(
                        resource_hash,
                        q,
                        song.album_id,
                        if song.album_audio_id != 0 {
                            song.album_audio_id
                        } else {
                            0
                        },
                    )
                    .await
                    .map(|r| (r, false)),
                _ => self
                    .playback_auth_raw(
                        resource_hash,
                        q,
                        song.album_id,
                        if song.album_audio_id != 0 {
                            song.album_audio_id
                        } else {
                            0
                        },
                    )
                    .await
                    .map(|r| (r, true)),
            };
            match attempt {
                Ok((resp, allow_hash_change)) => {
                    match self.validate_playback(resp, resource_hash, q, allow_hash_change) {
                        Ok(urls) => {
                            return Ok(ResolvedStream {
                                urls,
                                requested_hash: resource_hash.to_string(),
                                quality: q,
                                route,
                                ext_hint: String::new(),
                                file_size_hint: 0,
                            });
                        }
                        Err(e) => {
                            errors.push(format!(
                                "{} 路由：{}",
                                if route == "direct" { "直连" } else { "Auth" },
                                e
                            ));
                            if matches!(e, Error::SsaRequired(_)) {
                                return Err(e);
                            }
                        }
                    }
                }
                Err(e) => {
                    errors.push(format!(
                        "{} 路由：{}",
                        if route == "direct" { "直连" } else { "Auth" },
                        truncate_chars(&e.to_string(), 180)
                    ));
                    if matches!(e, Error::SsaRequired(_)) {
                        return Err(e);
                    }
                }
            }
        }

        if errors.is_empty() {
            Err(Error::NotAuthorized(format!(
                "音质 {} 没有可用取链通道（未登录时 Auth 通道不可用）",
                q.as_param()
            )))
        } else {
            Err(Error::NotAuthorized(format!(
                "音质 {} 未能获取完整曲直链：{}",
                q.as_param(),
                errors.join("；")
            )))
        }
    }

    fn validate_playback(
        &self,
        resp: PlaybackResponse,
        requested_hash: &str,
        q: crate::quality::Quality,
        allow_hash_change: bool,
    ) -> Result<Vec<String>> {
        if resp.has_offset {
            return Err(Error::NotAuthorized(
                "接口仅提供带 `hash_offset` 的试听区间而非完整曲授权；本工具拒绝下载或拼接试听片段"
                    .into(),
            ));
        }
        if resp.urls.is_empty() {
            return Err(Error::NotAuthorized(format!(
                "取链接口未返回可用 URL（status={}，{}）",
                resp.status, resp.message
            )));
        }
        if !allow_hash_change
            && !resp.hash.is_empty()
            && !resp.hash.eq_ignore_ascii_case(requested_hash.trim())
        {
            return Err(Error::QualityDowngrade(format!(
                "请求资源 hash {} 但接口返回 {}（疑似静默回落到其它音质资源）",
                requested_hash.to_ascii_lowercase(),
                resp.hash.to_ascii_lowercase()
            )));
        }
        let ext = resp.extname.trim_start_matches('.').to_ascii_lowercase();
        if q.expects_lossless_hint() && matches!(ext.as_str(), "mp3" | "ogg" | "m4a" | "aac") {
            return Err(Error::QualityDowngrade(format!(
                "请求音质 {} 预期无损，但接口声明格式为 {ext}（疑似静默降级）",
                q.as_param()
            )));
        }
        Ok(resp.urls)
    }

    // -------------------- 歌词 --------------------

    pub async fn lyric_search(
        &self,
        hash: &str,
        duration_ms: u64,
        keyword: &str,
        album_audio_id: u64,
        man: &str,
    ) -> Result<Vec<LyricCandidate>> {
        let req = ApiRequest::get(Service::Lyrics, "/v1/search")
            .param("album_audio_id", album_audio_id)
            .param("appid", self.platform.appid())
            .param("clientver", self.platform.clientver())
            .param("duration", duration_ms)
            .param("hash", hash.to_string())
            .param("keyword", keyword.to_string())
            .param("lrctxt", 1)
            .param("man", man.to_string())
            .default_params(false)
            .sign(SignKind::Android);
        let raw = self.send(req).await?;
        let val: Value = serde_json::from_slice(&raw.bytes).map_err(|_| Error::Api {
            endpoint: "lyric_search".into(),
            status: raw.status,
            message: "歌词搜索响应非 JSON".into(),
        })?;
        let arr = val
            .get("candidates")
            .and_then(Value::as_array)
            .or_else(|| val.pointer("/data/candidates").and_then(Value::as_array));
        let Some(arr) = arr else {
            if loose_i64(val.get("status")) == 1 || loose_i64(val.get("status")) == 200 {
                return Ok(Vec::new());
            }
            return Err(Error::Api {
                endpoint: "lyric_search".into(),
                status: raw.status,
                message: summarize_api_json(&val),
            });
        };
        Ok(arr
            .iter()
            .map(|c| {
                let mut dur = loose_u64(c.get("duration"));
                if dur > 0 && dur < 2000 {
                    dur *= 1000;
                }
                LyricCandidate {
                    id: loose_str(c.get("id")),
                    accesskey: loose_str(c.get("accesskey")),
                    song: loose_str(c.get("song").or_else(|| c.get("songname"))),
                    singer: loose_str(c.get("singer").or_else(|| c.get("singername"))),
                    duration_ms: dur,
                    score: c
                        .get("score")
                        .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
                        .unwrap_or(0.0),
                    contenttype: loose_i64(c.get("contenttype")),
                }
            })
            .collect())
    }

    pub async fn lyric_download(
        &self,
        id: &str,
        accesskey: &str,
        fmt: &str,
    ) -> Result<LyricDownload> {
        let req = ApiRequest::get(Service::Lyrics, "/download")
            .param("ver", 1)
            .param("client", "android")
            .param("id", id.to_string())
            .param("accesskey", accesskey.to_string())
            .param("fmt", fmt.to_string())
            .param("charset", "utf8")
            .check_business(false);
        let raw = self.send(req).await?;
        let val: Value = serde_json::from_slice(&raw.bytes).map_err(|_| Error::Api {
            endpoint: "lyric_download".into(),
            status: raw.status,
            message: "歌词下载响应非 JSON".into(),
        })?;
        check_business_json("lyric_download", raw.status, &val)?;
        let content_b64 = val
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if content_b64.is_empty() {
            return Err(Error::Api {
                endpoint: "lyric_download".into(),
                status: raw.status,
                message: format!("歌词内容为空：{}", summarize_api_json(&val)),
            });
        }
        let bytes = B64
            .decode(content_b64.as_bytes())
            .map_err(|e| Error::Crypto(format!("歌词 base64 解码失败：{e}")))?;
        let contenttype = loose_i64(val.get("contenttype"));
        if (bytes.starts_with(b"krc1") || contenttype == 0)
            && let Ok(krc) = crate::crypto::decode_krc_payload(&bytes)
        {
            let lrc = krc_to_lrc(&krc);
            if !lrc.trim().is_empty() {
                return Ok(LyricDownload {
                    lrc,
                    is_krc: true,
                    raw_krc: Some(krc),
                    contenttype,
                });
            }
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| Error::Crypto("歌词内容既不是有效 KRC 也不是 UTF-8 文本".into()))?
            .replace("\r\n", "\n");
        Ok(LyricDownload {
            lrc: text,
            is_krc: false,
            raw_krc: None,
            contenttype,
        })
    }
}

fn header_value(s: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(s).map_err(|_| Error::InvalidArgument("HTTP 头包含非法控制字符".into()))
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn hex_encrypt_ascii_key(plain: &str, key_ascii: &str, iv_ascii: &str) -> Result<String> {
    let ct = aes_encrypt_pkcs7(key_ascii.as_bytes(), iv_ascii.as_bytes(), plain.as_bytes())?;
    Ok(hex::encode(ct))
}

fn numeric_field(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

fn check_business_json(endpoint: &str, status: u16, val: &Value) -> Result<()> {
    if let Some(ec) = numeric_field(val.get("error_code")).filter(|&ec| ec != 0) {
        let message = summarize_api_json(val);
        return Err(match ec {
            20017 | 20019 | 20011 => Error::AuthExpired(message),
            20028 => Error::SsaRequired(format!("error_code=20028（{message}）")),
            _ => Error::Api {
                endpoint: endpoint.to_string(),
                status,
                message,
            },
        });
    }
    if let Some(st) = numeric_field(val.get("status"))
        && st == 0
    {
        return Err(Error::Api {
            endpoint: endpoint.to_string(),
            status,
            message: summarize_api_json(val),
        });
    }
    Ok(())
}

fn safe_text_preview(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .collect()
}

pub fn parse_playback_value(val: &Value) -> PlaybackResponse {
    let data = val.get("data").filter(|d| d.is_object()).unwrap_or(val);
    let mut urls = Vec::new();
    let mut push_url = |v: &Value| match v {
        Value::String(s) if s.starts_with("http") => urls.push(s.trim().to_string()),
        Value::Object(o) => {
            if let Some(Value::String(s)) = o.get("url")
                && s.starts_with("http")
            {
                urls.push(s.trim().to_string());
            }
        }
        _ => {}
    };
    if let Some(u) = data.get("url").or_else(|| val.get("url")) {
        match u {
            Value::Array(arr) => arr.iter().for_each(&mut push_url),
            other => push_url(other),
        }
    }
    if let Some(Value::Array(arr)) = data.get("urls") {
        arr.iter().for_each(&mut push_url);
    }
    for key in ["backupUrl", "backup_url"] {
        if let Some(b) = data.get(key) {
            match b {
                Value::Array(arr) => arr.iter().for_each(&mut push_url),
                other => push_url(other),
            }
        }
    }
    let mut seen = HashSet::new();
    urls.retain(|u| seen.insert(u.clone()));

    let offset_val = data
        .get("hash_offset")
        .or_else(|| data.get("hashOffset"))
        .or_else(|| data.get("hashOffsetMs"));
    let has_offset = offset_val
        .map(|v| {
            !v.is_null()
                && v.as_str() != Some("")
                && v.as_str() != Some("null")
                && match v {
                    Value::Object(map) => !map.is_empty(),
                    _ => true,
                }
        })
        .unwrap_or(false);

    PlaybackResponse {
        urls,
        hash: loose_str(data.get("hash").or_else(|| val.get("hash"))),
        extname: loose_str(
            data.get("extName")
                .or_else(|| data.get("extname"))
                .or_else(|| data.get("fileType"))
                .or_else(|| data.get("format")),
        ),
        file_size: loose_u64(data.get("fileSize").or_else(|| data.get("size"))),
        status: loose_i64(data.get("status").or_else(|| val.get("status"))),
        has_offset,
        message: summarize_api_json(val),
    }
}

fn collect_image_urls(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if let Value::String(s) = val {
                    let ls = s.to_ascii_lowercase();
                    if s.starts_with("http")
                        && (ls.contains(".jpg")
                            || ls.contains(".jpeg")
                            || ls.contains(".png")
                            || ls.contains(".webp")
                            || ls.contains("imge.kugou")
                            || k.eq_ignore_ascii_case("url")
                            || k.eq_ignore_ascii_case("image"))
                    {
                        out.push(s.clone());
                    }
                } else {
                    collect_image_urls(val, out);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_image_urls(item, out);
            }
        }
        _ => {}
    }
}
