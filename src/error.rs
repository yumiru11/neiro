//! 会话和请求错误只记录必要的状态与端点信息。

use crate::t;
use serde_json::Value;
use std::fmt;
use std::io;
use std::path::Path;

pub type Result<T> = std::result::Result<T, Error>;

/// 应用错误类型；展示文案随当前语言变化，但错误载荷不携带完整签名 URL 或 token。
#[derive(Debug)]
pub enum Error {
    InvalidArgument(String),
    Config(String),
    Http {
        endpoint: String,
        message: String,
    },
    Api {
        endpoint: String,
        status: u16,
        message: String,
    },
    SsaRequired(String),
    AuthRequired(String),
    AuthExpired(String),
    Qr(String),
    NotAuthorized(String),
    QualityDowngrade(String),
    Verification(String),
    FakeLossless(String),
    Transcode(String),
    Tag(String),
    Crypto(String),
    Io {
        path: String,
        source: io::Error,
    },
    Cancelled,
    DownloadFailed(String),
    Timeout(String),
}

impl Error {
    /// 按指定语言渲染错误信息，不依赖进程全局语言（供库调用方使用）。
    pub fn message(&self, lang: crate::i18n::Language) -> String {
        use crate::i18n::{tr_fmt_lang, tr_lang_static};

        match self {
            Self::InvalidArgument(m) => {
                tr_fmt_lang(lang, "err.invalid_argument", &[("message", m)])
            }
            Self::Config(m) => tr_fmt_lang(lang, "err.config", &[("message", m)]),
            Self::Http { endpoint, message } => tr_fmt_lang(
                lang,
                "err.http",
                &[("endpoint", endpoint), ("message", message)],
            ),
            Self::Api {
                endpoint,
                status,
                message,
            } => tr_fmt_lang(
                lang,
                "err.api",
                &[
                    ("status", &status.to_string()),
                    ("endpoint", endpoint),
                    ("message", message),
                ],
            ),
            Self::SsaRequired(m) => tr_fmt_lang(lang, "err.ssa_required", &[("message", m)]),
            Self::AuthRequired(m) => tr_fmt_lang(lang, "err.auth_required", &[("message", m)]),
            Self::AuthExpired(m) => tr_fmt_lang(lang, "err.auth_expired", &[("message", m)]),
            Self::Qr(m) => tr_fmt_lang(lang, "err.qr", &[("message", m)]),
            Self::NotAuthorized(m) => tr_fmt_lang(lang, "err.not_authorized", &[("message", m)]),
            Self::QualityDowngrade(m) => {
                tr_fmt_lang(lang, "err.quality_downgrade", &[("message", m)])
            }
            Self::Verification(m) => tr_fmt_lang(lang, "err.verification", &[("message", m)]),
            Self::FakeLossless(m) => tr_fmt_lang(lang, "err.fake_lossless", &[("message", m)]),
            Self::Transcode(m) => tr_fmt_lang(lang, "err.transcode", &[("message", m)]),
            Self::Tag(m) => tr_fmt_lang(lang, "err.tag", &[("message", m)]),
            Self::Crypto(m) => tr_fmt_lang(lang, "err.crypto", &[("message", m)]),
            Self::Io { path, source } => tr_fmt_lang(
                lang,
                "err.io",
                &[("path", path), ("message", &source.to_string())],
            ),
            Self::Cancelled => tr_lang_static(lang, "err.cancelled").to_owned(),
            Self::DownloadFailed(m) => tr_fmt_lang(lang, "err.download_failed", &[("message", m)]),
            Self::Timeout(m) => tr_fmt_lang(lang, "err.timeout", &[("message", m)]),
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Cancelled => 130,
            Self::AuthRequired(_) | Self::AuthExpired(_) => 2,
            Self::SsaRequired(_) => 4,
            _ => 1,
        }
    }

    pub fn io(path: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub fn io_path(path: &Path, source: io::Error) -> Self {
        Self::io(path.display().to_string(), source)
    }

    pub fn http(endpoint: &str, err: reqwest::Error) -> Self {
        let message = if err.is_timeout() {
            t!("err.http_timeout")
        } else if err.is_connect() {
            t!("err.http_connect")
        } else {
            // reqwest 的 Display 可能包含完整 URL（含 token/signature），这里仅保留错误类别。
            let mut parts = Vec::new();
            if err.is_body() {
                parts.push(t!("err.http_body"));
            }
            if err.is_decode() {
                parts.push(t!("err.http_decode"));
            }
            if err.is_redirect() {
                parts.push(t!("err.http_redirect"));
            }
            if parts.is_empty() {
                t!("err.http_client")
            } else {
                parts.join("、")
            }
        };
        Self::Http {
            endpoint: endpoint.to_string(),
            message,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message(crate::i18n::language()))
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// 从 URL 中提取 `scheme://host[:port]/path`，剥离 query/fragment，防止 token 泄漏。
pub fn safe_endpoint(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) => {
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!(
                "{}://{}{}{}",
                u.scheme(),
                u.host_str().unwrap_or("unknown"),
                port,
                u.path()
            )
        }
        Err(_) => t!("err.safe_endpoint_invalid"),
    }
}

/// 仅输出已识别的数字状态，避免记录上游可能回显凭据的文本。
pub fn summarize_api_json(value: &Value) -> String {
    let fields = ["status", "error_code", "errno", "code"]
        .into_iter()
        .filter_map(|key| {
            let field = value.get(key)?;
            let code = field
                .as_i64()
                .or_else(|| field.as_str()?.trim().parse::<i64>().ok())?;
            Some(format!("{key}={code}"))
        })
        .collect::<Vec<_>>();
    if fields.is_empty() {
        t!("err.api_no_status")
    } else {
        fields.join(", ")
    }
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut it = s.chars();
    let taken: String = it.by_ref().take(max_chars).collect();
    if it.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}
