//! 图标集合：默认 Nerd Font，关闭时严格使用非私用区普通 Unicode / ASCII 字符。
//!
//! 注意：`Off` 模式不仅替换“看起来像图标”的符号，还用测试保证所有输出都不含
//! Unicode 私用区（U+E000..=U+F8FF、U+F0000..=U+FFFFD、U+100000..=U+10FFFD）字符。

use crate::config::NerdFontMode;

const SPINNER_BRAILLE: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SPINNER_ASCII: [&str; 4] = ["-", "\\", "|", "/"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Icons {
    pub nerd: bool,
}

impl Icons {
    pub fn new(mode: NerdFontMode) -> Self {
        Self {
            nerd: mode == NerdFontMode::On,
        }
    }

    pub const fn logo(self) -> &'static str {
        if self.nerd { "\u{f1bc}" } else { "♪" }
    }

    pub const fn music(self) -> &'static str {
        if self.nerd { "\u{f001}" } else { "♪" }
    }

    pub const fn search(self) -> &'static str {
        if self.nerd { "\u{f002}" } else { "/" }
    }

    pub const fn download(self) -> &'static str {
        if self.nerd { "\u{f019}" } else { "↓" }
    }

    pub const fn queue(self) -> &'static str {
        if self.nerd { "\u{f03a}" } else { "≡" }
    }

    pub const fn check(self) -> &'static str {
        if self.nerd { "\u{f00c}" } else { "✓" }
    }

    pub const fn cross(self) -> &'static str {
        if self.nerd { "\u{f00d}" } else { "✗" }
    }

    pub const fn clock(self) -> &'static str {
        if self.nerd { "\u{f017}" } else { "◷" }
    }

    pub const fn lyrics(self) -> &'static str {
        if self.nerd { "\u{f036}" } else { "¶" }
    }

    pub const fn disc(self) -> &'static str {
        if self.nerd { "\u{f192}" } else { "◉" }
    }

    pub const fn info(self) -> &'static str {
        if self.nerd { "\u{f05a}" } else { "i" }
    }

    pub const fn lock(self) -> &'static str {
        if self.nerd { "\u{f023}" } else { "#" }
    }

    pub const fn user(self) -> &'static str {
        if self.nerd { "\u{f007}" } else { "@" }
    }

    pub const fn refresh(self) -> &'static str {
        if self.nerd { "\u{f021}" } else { "↻" }
    }

    pub const fn folder(self) -> &'static str {
        if self.nerd { "\u{f07b}" } else { "▣" }
    }

    pub const fn help(self) -> &'static str {
        if self.nerd { "\u{f059}" } else { "?" }
    }

    pub const fn key(self) -> &'static str {
        if self.nerd { "\u{f084}" } else { "⌘" }
    }

    pub const fn dot(self) -> &'static str {
        if self.nerd { "\u{f111}" } else { "●" }
    }

    pub const fn hollow_dot(self) -> &'static str {
        if self.nerd { "\u{f10c}" } else { "○" }
    }

    pub const fn chevron(self) -> &'static str {
        if self.nerd { "\u{f054}" } else { ">" }
    }

    pub const fn ellipsis(self) -> &'static str {
        "…"
    }

    pub fn spinner(self, tick: usize) -> &'static str {
        if self.nerd {
            SPINNER_BRAILLE[tick % SPINNER_BRAILLE.len()]
        } else {
            SPINNER_ASCII[tick % SPINNER_ASCII.len()]
        }
    }

    /// 返回所有静态图标（供单元测试扫描私用区）。
    #[cfg(test)]
    pub fn all_static_strings(self) -> Vec<&'static str> {
        vec![
            self.logo(),
            self.music(),
            self.search(),
            self.download(),
            self.queue(),
            self.check(),
            self.cross(),
            self.clock(),
            self.lyrics(),
            self.disc(),
            self.info(),
            self.lock(),
            self.user(),
            self.refresh(),
            self.folder(),
            self.help(),
            self.key(),
            self.dot(),
            self.hollow_dot(),
            self.chevron(),
            self.ellipsis(),
        ]
    }
}

pub fn is_private_use(c: char) -> bool {
    let u = c as u32;
    (0xE000..=0xF8FF).contains(&u)
        || (0xF0000..=0xFFFFD).contains(&u)
        || (0x100000..=0x10FFFD).contains(&u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nerd_font_off_never_emits_private_use_characters() {
        let off = Icons::new(NerdFontMode::Off);
        for s in off.all_static_strings() {
            assert!(
                !s.chars().any(is_private_use),
                "Off 模式包含私用区字符：{s:?}"
            );
        }
        for tick in 0..40 {
            let sp = off.spinner(tick);
            assert!(!sp.chars().any(is_private_use));
        }
    }

    #[test]
    fn nerd_font_off_icons_are_single_column_width() {
        use unicode_width::UnicodeWidthStr;
        let off = Icons::new(NerdFontMode::Off);
        for s in off.all_static_strings() {
            assert_eq!(
                UnicodeWidthStr::width(s),
                1,
                "Off 静态图标宽度必须为 1 列：{s:?}"
            );
        }
        for tick in 0..40 {
            let sp = off.spinner(tick);
            assert_eq!(
                UnicodeWidthStr::width(sp),
                1,
                "spinner 宽度必须为 1 列：{sp:?}"
            );
        }
    }

    #[test]
    fn nerd_font_on_uses_distinct_private_use_icons() {
        let on = Icons::new(NerdFontMode::On);
        assert!(on.download().chars().any(is_private_use));
        assert!(on.logo().chars().any(is_private_use));
    }
}
