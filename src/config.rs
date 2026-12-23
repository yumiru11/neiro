//! 应用配置：支持 TOML 配置文件、环境变量和命令行参数覆盖。

use crate::error::{Error, Result};
use crate::platform::Platform;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    /// 导出 MP3（源为 MP3 时直接封装，不二次转码；源为 FLAC/OGG 时转码 MP3）
    #[default]
    Mp3,
    /// 导出 FLAC（源必须是无损，否则拒绝）
    Flac,
    /// 保持源容器（源是什么就封装成什么，不转码）
    Source,
}

impl OutputFormat {
    pub fn extension(self, actual_container: &str) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Flac => "flac",
            Self::Source => match actual_container {
                "mp3" => "mp3",
                "flac" => "flac",
                "ogg" => "ogg",
                "m4a" => "m4a",
                "wav" => "wav",
                "dsf" => "dsf",
                _ => "bin",
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ChannelMode {
    /// 保留源文件声道数（不额外下混）
    #[default]
    Source,
    /// 下混为立体声（2 声道），适合蝰蛇全景声 5.1 FLAC 在普通耳机上播放
    Stereo,
}

impl std::str::FromStr for ChannelMode {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "source" | "src" | "keep" => Ok(Self::Source),
            "2" | "2ch" | "stereo" => Ok(Self::Stereo),
            _ => Err(format!("不支持的声道模式 {s}，可选 source 或 2")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NerdFontMode {
    /// 使用 Nerd Font 图标（默认；不根据 TERM 猜测用户是否装了字体）
    #[default]
    On,
    /// 使用普通 Unicode / ASCII 回退符号
    Off,
}

impl std::str::FromStr for NerdFontMode {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "on" | "true" | "1" | "yes" => Ok(Self::On),
            "off" | "false" | "0" | "no" => Ok(Self::Off),
            _ => Err(format!("nerd_font 仅支持 on 或 off，收到 {s}")),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EndpointOverrides {
    pub gateway: Option<String>,
    pub login: Option<String>,
    pub qr_login: Option<String>,
    pub user_service: Option<String>,
    pub lyrics: Option<String>,
    pub vip: Option<String>,
    pub cover: Option<String>,
}

impl EndpointOverrides {
    pub fn set(&mut self, name: &str, url: &str) -> Result<()> {
        let slot = match name.trim().to_ascii_lowercase().as_str() {
            "gateway" => &mut self.gateway,
            "login" => &mut self.login,
            "qr_login" | "qr" => &mut self.qr_login,
            "user_service" | "userservice" | "user" => &mut self.user_service,
            "lyrics" | "lyric" => &mut self.lyrics,
            "vip" => &mut self.vip,
            "cover" | "image" => &mut self.cover,
            other => {
                return Err(Error::InvalidArgument(format!(
                    "未知的端点名 {other}，可选 gateway/login/qr_login/user_service/lyrics/vip/cover"
                )));
            }
        };
        *slot = Some(url.trim_end_matches('/').to_string());
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub platform: Platform,
    pub output_dir: PathBuf,
    pub filename_template: String,
    pub format: OutputFormat,
    pub quality: String,
    pub best_chain: Vec<String>,
    pub fallback: bool,
    pub strict: bool,
    pub overwrite: bool,
    pub bitrate: String,
    pub channels: ChannelMode,
    pub embed_lyrics: bool,
    pub write_lrc: bool,
    pub write_krc: bool,
    pub embed_cover: bool,
    pub save_cover: bool,
    pub prefer_auth_chain: bool,
    pub concurrency: usize,
    pub connect_timeout_secs: u64,
    pub body_idle_timeout_secs: u64,
    pub api_timeout_secs: u64,
    pub retries: usize,
    pub proxy: Option<String>,
    pub nerd_font: NerdFontMode,
    pub endpoints: EndpointOverrides,
}

pub fn default_output_dir() -> PathBuf {
    dirs::audio_dir()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kgdl")
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            platform: Platform::Standard,
            output_dir: default_output_dir(),
            filename_template: "{artist} - {title} [{quality}]".to_string(),
            format: OutputFormat::Mp3,
            quality: "best".to_string(),
            best_chain: vec![
                "flac".to_string(),
                "high".to_string(),
                "320".to_string(),
                "128".to_string(),
            ],
            fallback: false,
            strict: false,
            overwrite: false,
            bitrate: "320k".to_string(),
            channels: ChannelMode::Source,
            embed_lyrics: true,
            write_lrc: true,
            write_krc: false,
            embed_cover: true,
            save_cover: false,
            prefer_auth_chain: false,
            concurrency: 2,
            connect_timeout_secs: 30,
            body_idle_timeout_secs: 20,
            api_timeout_secs: 20,
            retries: 2,
            proxy: None,
            nerd_font: NerdFontMode::On,
            endpoints: EndpointOverrides::default(),
        }
    }
}

pub fn default_config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kgdl")
        .join("config.toml")
}

pub fn default_session_path() -> PathBuf {
    if let Ok(p) = std::env::var("KGDL_SESSION_FILE") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".kgdl")
        .join("session.json")
}

impl AppConfig {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let path = path.map(PathBuf::from).unwrap_or_else(default_config_path);
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(&path).map_err(|e| Error::io_path(&path, e))?;
        let mut cfg: Self = toml::from_str(&text)
            .map_err(|e| Error::Config(format!("解析 {} 失败：{e}", path.display())))?;
        cfg.validate()?;
        // 规范化并发与超时边界
        cfg.concurrency = cfg.concurrency.clamp(1, 8);
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        let valid_bitrates = ["128k", "192k", "256k", "320k"];
        if !valid_bitrates.contains(&self.bitrate.as_str()) {
            return Err(Error::Config(format!(
                "bitrate 仅支持 {}，收到 {}",
                valid_bitrates.join("/"),
                self.bitrate
            )));
        }
        if self.concurrency == 0 || self.concurrency > 8 {
            return Err(Error::Config("concurrency 必须在 1..=8 之间".into()));
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self)
            .map_err(|e| Error::Config(format!("序列化配置失败：{e}")))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| Error::io_path(parent, e))?;
        }
        let tmp = path.with_extension(format!("toml.tmp-{}", std::process::id()));
        fs::write(&tmp, text).map_err(|e| Error::io_path(&tmp, e))?;
        fs::rename(&tmp, path).map_err(|e| Error::io_path(path, e))?;
        Ok(())
    }

    pub fn apply_env_and_overrides(
        &mut self,
        endpoint_pairs: &[String],
        proxy: Option<&str>,
    ) -> Result<()> {
        if let Ok(v) = std::env::var("KGDL_PROXY") {
            if !v.trim().is_empty() && proxy.is_none() {
                self.proxy = Some(v);
            }
        }
        if let Some(p) = proxy {
            self.proxy = Some(p.to_string());
        }
        if let Ok(v) = std::env::var("KGDL_NERD_FONT") {
            if let Ok(m) = v.parse() {
                self.nerd_font = m;
            }
        }
        for pair in endpoint_pairs {
            let (k, v) = pair.split_once('=').ok_or_else(|| {
                Error::InvalidArgument(format!(
                    "--endpoint 需要 SERVICE=URL 格式，收到 {pair}"
                ))
            })?;
            self.endpoints.set(k, v)?;
        }
        self.concurrency = self.concurrency.clamp(1, 8);
        Ok(())
    }

    pub fn non_default_notes(&self) -> Vec<String> {
        let mut notes = BTreeMap::new();
        if self.proxy.is_some() {
            notes.insert("proxy", "已启用代理");
        }
        notes.values().map(|s| (*s).to_string()).collect()
    }
}
