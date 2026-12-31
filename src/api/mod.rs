//! 原生 Rust 酷狗协议客户端（不依赖 Node.js / KuGouMusicApi 服务进程）。
//!
//! - 所有端点基础 URL 均可覆盖，方便离线 mock 集成测试与用户自建反代；
//! - 所有签名参数与线上 URL query 值字符串同源；
//! - `SessionStore` 每次请求短暂快照，响应后短临界区更新 `dfid`/`token`/`t1`，绝不跨 `.await` 持锁；
//! - 不生成伪造滑块 `sid/edt`，遇到 SSA 或 `error_code=20028` 明确提示用户在官方 App 验证。

use crate::config::AppConfig;
use crate::crypto::{
    Params, decrypt_register_response, encode_query, playlist_aes_encrypt, rsa_pkcs1_hex,
    sign_android, sign_track_key, sign_web, value_to_param_string,
};
use crate::error::{Error, Result, safe_endpoint, summarize_api_json, truncate_chars};
use crate::lyric::krc_to_lrc;
use crate::model::{AccountVipStatus, QualityAccess, Song, loose_i64, loose_str, loose_u64};
use crate::platform::{Platform, SRCAPPID, USER_AGENT};
use crate::qr::qr_login_url;
use crate::quality::{parse_account_vip, parse_privilege, privilege_body};
use crate::session::{PlatformSession, SessionStore};
use crate::{t, tf};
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
    /// 强制不附带账号 token/userid（参数与 Cookie 均省略），用于登录 token 失效后的匿名直连兜底。
    pub omit_auth: bool,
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
            omit_auth: false,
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
        self.body = serde_json::to_vec(value).map_err(|e| {
            Error::InvalidArgument(tf!("domain.api.request_body_serialize_failed", "error" => e))
        })?;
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

    pub fn omit_auth(mut self, yes: bool) -> Self {
        self.omit_auth = yes;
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
            message: t!("domain.api.invalid_response_json"),
        })
    }
}

#[derive(Clone)]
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
    Success { userid: u64 },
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
    pub status: Option<i64>,
    pub has_offset: bool,
    pub message: String,
}

#[derive(Clone)]
pub struct ResolvedStream {
    pub urls: Vec<String>,
    pub ext_hint: String,
    pub route: &'static str,
}

struct CachedAuth {
    userid: u64,
    token: String,
    value: String,
}

pub struct KugouClient {
    platform: Platform,
    pub cfg: AppConfig,
    pub session: Arc<SessionStore>,
    bases: BTreeMap<Service, String>,
    api_http: reqwest::Client,
    media_http: reqwest::Client,
    dfid_lock: AsyncMutex<()>,
    user_auth_cache: Mutex<Option<CachedAuth>>,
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
                bases.insert(service, crate::config::validate_endpoint(url)?);
            } else if let Ok(url) = std::env::var(env_key)
                && !url.trim().is_empty()
            {
                bases.insert(service, crate::config::validate_endpoint(&url)?);
            }
        }
        let mut api_builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(cfg.connect_timeout_secs))
            .user_agent(USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .gzip(true);
        let mut media_builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(cfg.connect_timeout_secs))
            .user_agent(USER_AGENT)
            .gzip(false);
        if let Some(proxy) = cfg.proxy.as_deref() {
            let trimmed = proxy.trim();
            if trimmed.is_empty() {
                api_builder = api_builder.no_proxy();
                media_builder = media_builder.no_proxy();
            } else {
                let p = reqwest::Proxy::all(trimmed)
                    .map_err(|_| Error::Config(t!("domain.api.invalid_proxy")))?;
                api_builder = api_builder.proxy(p.clone());
                media_builder = media_builder.proxy(p);
            }
        }
        let api_http = api_builder
            .build()
            .map_err(|e| Error::Config(tf!("domain.api.http_client_init_failed", "error" => e)))?;
        let media_http = media_builder.build().map_err(|e| {
            Error::Config(tf!("domain.api.download_client_init_failed", "error" => e))
        })?;

        Ok(Self {
            platform,
            cfg,
            session,
            bases,
            api_http,
            media_http,
            dfid_lock: AsyncMutex::new(()),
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
        Duration::from_secs(self.cfg.body_idle_timeout_secs)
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

        let account_service =
            !(req.omit_auth || matches!(req.service, Service::Lyrics | Service::Cover));
        if !account_service {
            params.remove("token");
            params.remove("userid");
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
        if account_service && !sess.token.is_empty() {
            cookie.push_str(&format!("; token={}; userid={}", sess.token, sess.userid));
        }
        headers.insert("cookie", header_value(&cookie)?);

        builder = builder.headers(headers);
        for (k, v) in &req.extra_headers {
            builder = builder.header(
                HeaderName::from_bytes(k.as_bytes()).map_err(|_| {
                    Error::InvalidArgument(tf!("domain.api.invalid_header_name", "name" => k))
                })?,
                header_value(v)?,
            );
        }
        if !req.body.is_empty() {
            builder = builder.body(req.body.clone());
        }
        builder = builder.timeout(Duration::from_secs(self.cfg.api_timeout_secs));

        let resp = builder
            .send()
            .await
            .map_err(|e| Error::http(&endpoint_label, e))?;
        let status = resp.status();
        let headers = resp.headers().clone();

        if headers.contains_key("ssa-code") {
            return Err(Error::SsaRequired(tf!(
                "domain.api.ssa_marker",
                "endpoint" => endpoint_label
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
        if account_service && status.is_success() && (cookie_dfid.is_some() || cookie_t1.is_some())
        {
            self.session.update(self.platform, |s| {
                if (s.userid, &s.token) != (sess.userid, &sess.token) {
                    return;
                }
                if let Some(d) = &cookie_dfid {
                    s.dfid = d.clone();
                }
                if let Some(t1) = &cookie_t1 {
                    s.t1 = t1.clone();
                }
            })?;
        }

        let bytes = read_bounded_body(resp, 4 * 1024 * 1024, &endpoint_label).await?;
        if !status.is_success() {
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes)
                && let Err(e @ (Error::AuthExpired(_) | Error::SsaRequired(_))) =
                    check_business_json(&endpoint_label, status.as_u16(), &value)
            {
                return Err(e);
            }
            return Err(Error::Api {
                endpoint: endpoint_label,
                status: status.as_u16(),
                message: status
                    .canonical_reason()
                    .map(str::to_owned)
                    .unwrap_or_else(|| t!("domain.api.http_error")),
            });
        }

        let raw = RawResponse {
            status: status.as_u16(),
            headers,
            bytes,
        };
        if req.check_business {
            let val = raw.json().map_err(|_| Error::Api {
                endpoint: endpoint_label.clone(),
                status: raw.status,
                message: t!("domain.api.invalid_response_json"),
            })?;
            check_business_json(&endpoint_label, raw.status, &val)?;
        }
        Ok(raw)
    }

    pub async fn send_json(&self, mut req: ApiRequest) -> Result<Value> {
        let check = req.check_business;
        let endpoint = format!("{} {}", req.method, req.path);
        req.check_business = false;
        let raw = self.send(req).await?;
        let val = raw.json().map_err(|_| Error::Api {
            endpoint: endpoint.clone(),
            status: raw.status,
            message: t!("domain.api.invalid_response_json"),
        })?;
        if check {
            check_business_json(&endpoint, raw.status, &val)?;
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
                return Err(Error::SsaRequired(t!("domain.api.register_ssa_20028")));
            }
        }
        let dec = decrypt_register_response(&raw.bytes, &short_key).map_err(|e| {
            Error::Crypto(tf!(
                "domain.api.register_response_decrypt_failed",
                "status" => raw.status,
                "error" => e
            ))
        })?;
        let val: Value = serde_json::from_slice(&dec)
            .map_err(|_| Error::Crypto(t!("domain.api.register_response_not_json")))?;
        if let Some(ec) = val
            .get("error_code")
            .map(|v| loose_i64(Some(v)))
            .filter(|&ec| ec != 0)
            && ec == 20028
        {
            return Err(Error::SsaRequired(t!("domain.api.register_error_20028")));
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
                message: tf!("domain.api.qr_missing_key", "summary" => summarize_api_json(&val)),
            });
        }
        let url = qr_login_url(&key);
        Ok(QrKeyInfo { key, url })
    }

    pub async fn qr_check(&self, key: &str) -> Result<QrStatus> {
        // 创建二维码时使用扫码服务的 appid，轮询时使用凭据所属平台的 appid。
        let req = ApiRequest::get(Service::QrLogin, "/v2/get_userinfo_qrcode")
            .param("plat", 4)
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
                        message: t!("domain.api.qr_missing_token_userid"),
                    });
                }
                self.session.update(self.platform, |s| {
                    if s.userid != userid {
                        s.nickname = None;
                    }
                    s.token = token.clone();
                    s.userid = userid;
                    // 仅在响应体明确给出有效字符串 t1 时覆盖，避免擦掉 Set-Cookie 合并的 t1；
                    // null、缺省以及标准版占位值 0（数字或字符串）均保留原值。
                    if let Some(t1) = data
                        .get("t1")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|v| !v.is_empty() && *v != "0")
                    {
                        s.t1 = t1.to_string();
                    }
                })?;
                QrStatus::Success { userid }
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
            if matches!(e, Error::SsaRequired(_)) {
                return Err(e);
            }
            on_event(QrEvent::PollWarning(tf!(
                "domain.api.dfid_preregister_warning",
                "error" => e
            )));
        }
        let qr = self.qr_create().await?;
        on_event(QrEvent::Created {
            key: qr.key.clone(),
            url: qr.url.clone(),
        });

        let deadline = tokio::time::Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| Error::InvalidArgument(t!("domain.api.qr_timeout_too_large")))?;
        let mut last_state: Option<QrStatus> = None;
        let mut consecutive_errors = 0usize;
        loop {
            let poll = async {
                tokio::time::sleep(Duration::from_millis(1800)).await;
                self.qr_check(&qr.key).await
            };
            let result = tokio::time::timeout_at(deadline, poll)
                .await
                .map_err(|_| Error::Timeout(t!("domain.api.qr_login_timeout")))?;
            match result {
                Ok(st) => {
                    consecutive_errors = 0;
                    let changed =
                        last_state.as_ref() != Some(&st) || matches!(st, QrStatus::Success { .. });
                    if changed {
                        let msg = match &st {
                            QrStatus::Expired => t!("domain.qr.status_expired"),
                            QrStatus::Waiting => t!("domain.qr.status_waiting"),
                            QrStatus::Scanned => t!("domain.qr.status_scanned"),
                            QrStatus::Success { .. } => t!("domain.qr.status_success"),
                        };
                        on_event(QrEvent::Status {
                            status: st.clone(),
                            message: msg,
                        });
                        last_state = Some(st.clone());
                    }
                    match st {
                        QrStatus::Expired => {
                            return Err(Error::Qr(t!("domain.qr.expired_relogin")));
                        }
                        QrStatus::Success { .. } => return self.session.snapshot(self.platform),
                        _ => {}
                    }
                }
                Err(e @ (Error::SsaRequired(_) | Error::AuthExpired(_))) => return Err(e),
                Err(e) => {
                    consecutive_errors += 1;
                    on_event(QrEvent::PollWarning(truncate_chars(&e.to_string(), 160)));
                    if consecutive_errors >= 12 {
                        return Err(Error::Qr(tf!(
                            "domain.qr.poll_failed",
                            "error" => e
                        )));
                    }
                }
            }
        }
    }

    pub async fn union_vip(&self) -> Result<AccountVipStatus> {
        let logged_in = self.session.snapshot(self.platform)?.is_logged_in();
        if !logged_in {
            return Ok(AccountVipStatus {
                logged_in: false,
                ..AccountVipStatus::default()
            });
        }
        // 与 user_vip_detail.js 一致：纯查询会员详情，不携带 youth_union_vip.js 的领 VIP 参数
        let req = ApiRequest::get(Service::Vip, "/v1/get_union_vip").param("busi_type", "concept");
        let val = self.send_json(req).await?;
        Ok(parse_account_vip(
            val.get("data").unwrap_or(&Value::Null),
            true,
        ))
    }

    // -------------------- 搜索、权益、KMR、封面 --------------------

    pub async fn search(&self, keyword: &str, page: u32, pagesize: u32) -> Result<Vec<Song>> {
        if keyword.trim().is_empty() {
            return Err(Error::InvalidArgument(t!(
                "domain.api.search_keyword_empty"
            )));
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
                message: tf!("domain.api.search_missing_lists", "summary" => summarize_api_json(&val)),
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
            if entity == 0 {
                continue;
            }
            for song in songs.iter_mut().filter(|s| {
                let id = if s.mix_song_id == 0 {
                    s.album_audio_id
                } else {
                    s.mix_song_id
                };
                id == entity
            }) {
                song.merge_kmr(item);
                updated += 1;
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
            .enumerate()
            .map(|(index, s)| {
                let mut single = val.clone();
                if let Some(arr) = data {
                    // 与上游 privilege_lite.js 一致：优先按 hash 匹配，未命中时回退到对应下标
                    let matched = arr
                        .iter()
                        .find(|item| loose_str(item.get("hash")).eq_ignore_ascii_case(&s.hash))
                        .or_else(|| arr.get(index))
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
            .param("author_image_type", "")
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
            .timeout(Duration::from_secs(self.cfg.api_timeout_secs))
            .send()
            .await
            .map_err(|e| Error::http(&safe, e))?;
        if !resp.status().is_success() {
            return Err(Error::Api {
                endpoint: safe,
                status: resp.status().as_u16(),
                message: t!("domain.api.cover_http_status"),
            });
        }
        read_bounded_body(resp, 12 * 1024 * 1024, &safe).await
    }

    // -------------------- 播放 URL（直连 + Auth） --------------------

    async fn playback_direct_raw(
        &self,
        hash: &str,
        q: crate::quality::Quality,
        album_id: u64,
        album_audio_id: u64,
        anonymous: bool,
    ) -> Result<PlaybackResponse> {
        let sess = self.session.snapshot(self.platform)?;
        let h = hash.trim().to_ascii_lowercase();
        let userid = if anonymous { 0 } else { sess.userid };
        let key = sign_track_key(
            &h,
            self.platform.key_salt(),
            self.platform.appid(),
            &sess.mid,
            userid,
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
            .check_business(false)
            .omit_auth(anonymous);
        let raw = self.send(req).await?;
        let val: Value = serde_json::from_slice(&raw.bytes).map_err(|_| Error::Api {
            endpoint: "/v5/url".into(),
            status: raw.status,
            message: t!("domain.api.playback_not_json"),
        })?;
        check_business_json("/v5/url", raw.status, &val)?;
        Ok(parse_playback_value(&val))
    }

    async fn user_verify(&self) -> Result<String> {
        let session = self.session.snapshot(self.platform)?;
        if !session.is_logged_in() {
            return Err(Error::AuthRequired(t!(
                "domain.api.auth_request_requires_login"
            )));
        }
        if let Some(value) = self
            .user_auth_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|entry| entry.userid == session.userid && entry.token == session.token)
            .map(|entry| entry.value.clone())
        {
            return Ok(value);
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
            return Err(Error::NotAuthorized(tf!(
                "domain.api.user_verify_missing_auth",
                "summary" => summarize_api_json(&val)
            )));
        }
        *self
            .user_auth_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(CachedAuth {
            userid: session.userid,
            token: session.token,
            value: auth.clone(),
        });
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
        let auth_val = self.send_json(auth_req).await?;
        let song_auth = auth_val
            .pointer("/data/auth")
            .map(|v| loose_str(Some(v)))
            .unwrap_or_default();
        let open_time = auth_val
            .pointer("/data/open_time")
            .cloned()
            .unwrap_or(Value::Null);
        if song_auth.is_empty() && open_time.is_null() {
            return Err(Error::NotAuthorized(tf!(
                "domain.api.authorization_missing_auth",
                "summary" => summarize_api_json(&auth_val)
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
            message: t!("domain.api.auth_playback_not_json"),
        })?;
        check_business_json("/tracker/v5/url", raw.status, &val)?;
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
            return Err(Error::QualityDowngrade(tf!(
                "domain.api.quality_no_matching_hash",
                "quality" => q.as_param()
            )));
        }
        let logged_in = self.session.snapshot(self.platform)?.is_logged_in();
        let routes: Vec<PlaybackRoute> = if logged_in && self.cfg.prefer_auth_chain {
            vec![PlaybackRoute::Auth, PlaybackRoute::Direct]
        } else if logged_in {
            vec![PlaybackRoute::Direct, PlaybackRoute::Auth]
        } else {
            vec![PlaybackRoute::Direct]
        };

        let mut errors = Vec::new();
        let mut saw_auth_error = false;
        for route in routes {
            match self.try_playback_route(route, song, q, resource_hash).await {
                Ok(stream) => return Ok(stream),
                Err(e @ Error::SsaRequired(_)) => return Err(e),
                Err(e) => {
                    if matches!(e, Error::AuthExpired(_) | Error::AuthRequired(_)) {
                        saw_auth_error = true;
                    }
                    errors.push(e);
                }
            }
        }
        // 登录 token 被上游判定失效（20017 等）时，携带 token 的请求可能持续被拒；
        // 回退一次不携带 token 的匿名直连，免费曲目仍可按匿名权限获取。SSA 风控不在此列。
        if logged_in && saw_auth_error {
            match self
                .try_playback_route(PlaybackRoute::AnonymousDirect, song, q, resource_hash)
                .await
            {
                Ok(stream) => return Ok(stream),
                Err(e @ Error::SsaRequired(_)) => return Err(e),
                Err(e) => errors.push(e),
            }
        }
        if errors.len() == 1 {
            return Err(errors.remove(0));
        }
        Err(Error::DownloadFailed(tf!(
            "domain.api.resolve_stream_failed",
            "quality" => q.label(),
            "errors" => errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(&t!("domain.api.error_separator")),
        )))
    }

    async fn try_playback_route(
        &self,
        route: PlaybackRoute,
        song: &Song,
        q: crate::quality::Quality,
        resource_hash: &str,
    ) -> Result<ResolvedStream> {
        let resp = match route {
            PlaybackRoute::Direct => {
                self.playback_direct_raw(
                    resource_hash,
                    q,
                    song.album_id,
                    song.album_audio_id,
                    false,
                )
                .await?
            }
            PlaybackRoute::Auth => {
                self.playback_auth_raw(resource_hash, q, song.album_id, song.album_audio_id)
                    .await?
            }
            PlaybackRoute::AnonymousDirect => {
                self.playback_direct_raw(resource_hash, q, song.album_id, song.album_audio_id, true)
                    .await?
            }
        };
        let resp_ext = resp.extname.to_ascii_lowercase();
        if q.expects_lossless_hint() && matches!(resp_ext.trim_start_matches('.'), "mp3" | "aac") {
            return Err(Error::QualityDowngrade(tf!(
                "domain.api.lossy_encoding_declared",
                "quality" => q.label()
            )));
        }
        let urls = self.validate_playback(resp, resource_hash)?;
        Ok(ResolvedStream {
            urls,
            ext_hint: resp_ext,
            route: route.label(),
        })
    }

    fn validate_playback(
        &self,
        resp: PlaybackResponse,
        requested_hash: &str,
    ) -> Result<Vec<String>> {
        if resp.has_offset {
            return Err(Error::NotAuthorized(t!(
                "domain.api.hash_offset_preview_rejected"
            )));
        }
        if resp.status.is_some_and(|status| status <= 0) || resp.urls.is_empty() {
            return Err(Error::NotAuthorized(tf!(
                "domain.api.no_usable_url",
                "status" => format!("{:?}", resp.status),
                "message" => resp.message
            )));
        }
        if !resp.hash.is_empty() && !resp.hash.eq_ignore_ascii_case(requested_hash.trim()) {
            return Err(Error::QualityDowngrade(tf!(
                "domain.api.requested_hash_mismatch",
                "requested" => requested_hash.to_ascii_lowercase(),
                "actual" => resp.hash.to_ascii_lowercase()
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
            message: t!("domain.api.lyric_search_not_json"),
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
                let dur = loose_u64(c.get("duration_ms").or_else(|| c.get("duration")));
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
            message: t!("domain.api.lyric_download_not_json"),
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
                message: tf!("domain.api.lyric_content_empty", "summary" => summarize_api_json(&val)),
            });
        }
        let bytes = B64.decode(content_b64.as_bytes()).map_err(|e| {
            Error::Crypto(tf!("domain.api.lyric_base64_decode_failed", "error" => e))
        })?;
        let contenttype = loose_i64(val.get("contenttype"));
        if bytes.len() > 2 * 1024 * 1024 {
            return Err(Error::Verification(t!("domain.api.lyric_too_large")));
        }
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
            .map_err(|_| Error::Crypto(t!("domain.api.lyric_not_krc_or_utf8")))?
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
    HeaderValue::from_str(s)
        .map_err(|_| Error::InvalidArgument(t!("domain.api.invalid_header_control_char")))
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn read_bounded_body(
    response: reqwest::Response,
    limit: usize,
    endpoint: &str,
) -> Result<Vec<u8>> {
    use futures_util::StreamExt;

    let too_large = || {
        Error::Verification(tf!(
            "domain.api.response_too_large",
            "endpoint" => endpoint,
            "limit" => limit
        ))
    };
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(too_large());
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Error::http(endpoint, e))?;
        if chunk.len() > limit - bytes.len() {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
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
            20017 | 20019 | 20011 => Error::AuthExpired(tf!(
                "domain.api.auth_expired_detail",
                "endpoint" => endpoint,
                "message" => message
            )),
            20028 => Error::SsaRequired(tf!(
                "domain.api.ssa_20028_detail",
                "message" => message
            )),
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

    let has_offset = [val, data].into_iter().any(|obj| {
        ["hash_offset", "hashOffset", "hashOffsetMs"]
            .into_iter()
            .filter_map(|key| obj.get(key))
            .any(|v| {
                !v.is_null()
                    && !matches!(v.as_str(), Some("" | "null"))
                    && v.as_object().is_none_or(|map| !map.is_empty())
            })
    });

    PlaybackResponse {
        urls,
        hash: loose_str(data.get("hash").or_else(|| val.get("hash"))),
        extname: loose_str(
            data.get("extName")
                .or_else(|| data.get("extname"))
                .or_else(|| data.get("fileType"))
                .or_else(|| data.get("format")),
        ),
        status: numeric_field(data.get("status").or_else(|| val.get("status"))),
        has_offset,
        message: summarize_api_json(val),
    }
}

#[derive(Clone, Copy)]
enum PlaybackRoute {
    Direct,
    Auth,
    AnonymousDirect,
}

impl PlaybackRoute {
    fn label(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Auth => "auth",
            Self::AnonymousDirect => "direct_anonymous",
        }
    }
}

fn is_author_image_key(key: &str) -> bool {
    let norm: String = key
        .chars()
        .filter(|c| *c != '_' && *c != '-' && !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    norm.contains("author") || norm.contains("singer") || norm.contains("avatar")
}

fn collect_image_urls(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if is_author_image_key(k) {
                    continue;
                }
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
