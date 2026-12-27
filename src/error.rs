//! 会话和请求错误只记录必要的状态与端点信息。

use serde_json::Value;
use std::io;
use std::path::Path;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("参数错误：{0}")]
    InvalidArgument(String),

    #[error("配置错误：{0}")]
    Config(String),

    #[error("网络请求失败（{endpoint}）：{message}")]
    Http { endpoint: String, message: String },

    #[error("接口返回异常（HTTP {status}，{endpoint}）：{message}")]
    Api {
        endpoint: String,
        status: u16,
        message: String,
    },

    #[error(
        "触发平台安全验证（SSA）：{0}。请在官方 App 完成验证或重新扫码登录，本工具不伪造滑块/行为指纹。"
    )]
    SsaRequired(String),

    #[error("需要登录后才能执行此操作：{0}")]
    AuthRequired(String),

    #[error("登录凭证已过期或无效：{0}")]
    AuthExpired(String),

    #[error("二维码登录未完成：{0}")]
    Qr(String),

    #[error("该音质未获得完整播放授权：{0}")]
    NotAuthorized(String),

    #[error("音质静默降级或资源不匹配：{0}")]
    QualityDowngrade(String),

    #[error("音频文件校验失败：{0}")]
    Verification(String),

    #[error("拒绝假无损（禁止把有损源命名或转码为 FLAC）：{0}")]
    FakeLossless(String),

    #[error("音频转码失败：{0}")]
    Transcode(String),

    #[error("标签/封面处理失败：{0}")]
    Tag(String),

    #[error("加密/解密或编码失败：{0}")]
    Crypto(String),

    #[error("文件操作失败（{path}）：{source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },

    #[error("任务已取消")]
    Cancelled,

    #[error("未能完成下载导出：\n{0}")]
    DownloadFailed(String),

    #[error("操作超时：{0}")]
    Timeout(String),
}

impl Error {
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
            "请求超时".to_string()
        } else if err.is_connect() {
            "无法建立连接（请检查网络或代理设置）".to_string()
        } else {
            // reqwest 的 Display 可能包含完整 URL（含 token/signature），这里仅保留错误类别。
            let mut parts = Vec::new();
            if err.is_body() {
                parts.push("响应体读取错误");
            }
            if err.is_decode() {
                parts.push("响应解码错误");
            }
            if err.is_redirect() {
                parts.push("重定向错误");
            }
            if parts.is_empty() {
                "HTTP 客户端错误".to_string()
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
        Err(_) => "<无效 URL>".into(),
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
        "无可用状态码".into()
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
