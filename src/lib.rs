//! neiro —— 酷狗音乐 / 酷狗概念版命令行与 TUI 音质下载导出库。
//!
//! 合规边界：
//! - 只获取当前账号本身有权播放的完整曲目，不破解 `.kgm/.kgma` DRM；
//! - 不绕过 VIP/付费墙，不把试听片段拼接成完整曲；
//! - 不把有损音频转码或改名为 `.flac`（假无损）；
//! - 不伪造风控滑块/行为指纹绕过 SSA 验证。

pub mod api;
pub mod cli;
pub mod config;
pub mod crypto;
pub mod downloader;
pub mod error;
pub mod export;
pub mod i18n;
pub mod lyric;
pub mod metadata;
pub mod model;
pub mod platform;
pub mod qr;
pub mod quality;
pub mod session;
pub mod tui;

pub use error::{Error, Result};
pub use platform::Platform;
