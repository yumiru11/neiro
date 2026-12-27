//! 终端交互界面（TUI）：Nerd Font 图标、多分辨率自适应布局、异步搜索与预览、下载队列管理。
//!
//! - 默认启用 Nerd Font 图标；`--nerd-font off` 或 `nerd_font = "off"` 切换为普通 Unicode/ASCII；
//! - 鼠标捕获默认关闭，方便在终端中直接框选复制；按 `m` 可随时开启鼠标点击/滚轮交互；
//! - 状态机（[`state::App`]）与渲染（[`ui::render`]）均为纯逻辑，支持 `TestBackend` 快照与无头测试。

pub mod icons;
pub mod state;
pub mod term;
pub mod ui;

mod app;
mod worker;

pub use app::run_tui;
pub(crate) use app::run_with_client;
pub use state::{App, AppCommand, AppEvent};
