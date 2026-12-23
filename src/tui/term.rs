//! 终端进入/恢复守卫：Drop 与 panic hook 双重兜底，确保 raw mode、alternate screen、
//! bracketed paste、鼠标捕获与光标在各步独立 best-effort 恢复。

use crate::error::{Error, Result};
use crossterm::cursor;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::{self, IsTerminal, Stdout, Write};
use std::panic;
use std::sync::Once;

static PANIC_HOOK_ONCE: Once = Once::new();

/// 直接向真实 stdout 尽力恢复终端状态（各指令独立执行，单步失败不影响后续步骤）。
pub fn emergency_restore_terminal() {
    let _ = disable_raw_mode();
    let mut out = io::stdout();
    let _ = execute!(out, LeaveAlternateScreen);
    let _ = execute!(out, DisableMouseCapture);
    let _ = execute!(out, DisableBracketedPaste);
    let _ = execute!(out, cursor::Show);
    let _ = out.flush();
}

fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            emergency_restore_terminal();
            prev(info);
        }));
    });
}

pub struct TerminalGuard {
    active: bool,
    mouse: bool,
}

impl std::fmt::Debug for TerminalGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalGuard")
            .field("active", &self.active)
            .field("mouse", &self.mouse)
            .finish()
    }
}

impl TerminalGuard {
    /// 检查 TTY 后进入 raw mode + alternate screen（默认开启 bracketed paste，不默认捕获鼠标）。
    pub fn setup(mouse: bool) -> Result<(Self, Terminal<CrosstermBackend<Stdout>>)> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(Error::InvalidArgument(
                "TUI 需要在交互式终端（TTY）中运行；非交互环境请使用 search / download 等 CLI 子命令".into(),
            ));
        }
        install_panic_hook();
        enable_raw_mode().map_err(|e| Error::Io {
            path: "<stdin raw-mode>".into(),
            source: e,
        })?;

        let mut guard = Self {
            active: true,
            mouse: false,
        };
        {
            let mut out = io::stdout();
            execute!(out, EnterAlternateScreen).map_err(|e| Error::Io {
                path: "<stdout alt-screen>".into(),
                source: e,
            })?;
            let _ = execute!(out, EnableBracketedPaste);
            if mouse {
                let _ = execute!(out, EnableMouseCapture);
                guard.mouse = true;
            }
            let _ = execute!(out, cursor::Hide);
            let _ = out.flush();
        }

        let backend = CrosstermBackend::new(io::stdout());
        let mut terminal = Terminal::new(backend).map_err(|e| Error::Io {
            path: "<terminal init>".into(),
            source: e,
        })?;
        terminal.clear().map_err(|e| Error::Io {
            path: "<terminal clear>".into(),
            source: e,
        })?;
        Ok((guard, terminal))
    }

    pub fn set_mouse_capture(&mut self, on: bool) {
        let mut out = io::stdout();
        if on {
            let _ = execute!(out, EnableMouseCapture);
        } else {
            let _ = execute!(out, DisableMouseCapture);
        }
        let _ = out.flush();
        self.mouse = on;
    }

    pub fn restore(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.mouse = false;
        emergency_restore_terminal();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}
