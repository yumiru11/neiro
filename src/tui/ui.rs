//! TUI 渲染层（纯函数 `render`）：支持宽屏双栏、中宽精简双栏、窄屏单栏切换与极小窗口提示。
//!
//! 颜色策略：面板背景保持终端默认（`Color::Reset`），仅用强调色/语义色绘制文字与边框，
//! 保证深色与浅色终端主题下都可读；封面预览与二维码显式指定前景/背景 RGB，避免反色误判。

use crate::config::{NerdFontMode, OutputFormat};
use crate::model::QualityAccess;
use crate::model::Song;
use crate::quality::{Quality, format_size};
use crate::tui::icons::Icons;
use crate::tui::state::{
    App, CoverPreview, DetailTab, DownloadTask, FocusPane, LyricPreview, Modal, QualityPreview,
    TaskStatus, ViewMode, compute_regions, compute_window_scroll, detail_tab_rects,
    format_duration_ms, is_tiny_area, list_row_height, song_key, visible_input_slice,
};
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

fn accent() -> Color {
    Color::Cyan
}
fn muted() -> Color {
    Color::Gray
}
fn border_dim() -> Color {
    Color::DarkGray
}

fn single_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn truncate_width(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let clean = single_line(s);
    if UnicodeWidthStr::width(clean.as_str()) <= max_w {
        return clean;
    }
    if max_w == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    for ch in clean.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > max_w - 1 {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn pad_width(s: &str, width: usize) -> String {
    let t = truncate_width(s, width);
    let used = UnicodeWidthStr::width(t.as_str());
    if used >= width {
        t
    } else {
        format!("{t}{}", " ".repeat(width - used))
    }
}

fn block(title: impl Into<Line<'static>>, focused: bool) -> Block<'static> {
    let border_style = if focused {
        Style::default().fg(accent())
    } else {
        Style::default().fg(border_dim())
    };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .title(title)
}

pub fn render(f: &mut Frame<'_>, app: &App) {
    let area = f.area();
    let icons = Icons::new(app.nerd_font);
    if is_tiny_area(area) {
        render_tiny(f, area, app);
        return;
    }
    let Some(regions) = compute_regions(area, app.view, app.narrow_show_detail) else {
        render_tiny(f, area, app);
        return;
    };
    render_header(f, regions.header, app, icons);
    if app.view == ViewMode::Search
        && let Some(sb) = regions.search_box
    {
        render_search_box(f, sb, app, icons);
    }
    if let Some(list) = regions.list {
        match app.view {
            ViewMode::Search => render_search_list(f, list, app, icons),
            ViewMode::Queue => render_queue_list(f, list, app, icons),
        }
    }
    if let Some(detail) = regions.detail {
        render_detail(f, detail, app, icons);
    }
    render_export_bar(f, regions.export_bar, app, icons);
    render_status_bar(f, regions.status_bar, app, icons);

    if let Some(modal) = app.modal.as_ref() {
        render_modal(f, modal, icons);
    }
}

fn render_tiny(f: &mut Frame<'_>, area: Rect, app: &App) {
    let lines = vec![
        Line::from(Span::styled(
            format!("neiro {}", Icons::new(app.nerd_font).logo()),
            Style::default().fg(accent()).add_modifier(Modifier::BOLD),
        )),
        Line::from("窗口尺寸过小，无法安全排版"),
        Line::from(format!(
            "当前：{}×{}（建议 ≥80×24）",
            area.width, area.height
        )),
        Line::from(""),
        Line::from("请放大终端窗口；按 q 退出"),
    ];
    let p = Paragraph::new(lines)
        .alignment(Alignment::Center)
        .block(block(" 提示 ", true));
    f.render_widget(p, area);
}

fn render_header(f: &mut Frame<'_>, area: Rect, app: &App, icons: Icons) {
    if area.height == 1 {
        let platform = platform_badge(app);
        let active = app.active_task_count();
        let text = format!(
            " {} neiro │ {} │ {} │ 队列 {} │ / 搜索  ? 帮助 ",
            icons.logo(),
            platform,
            app.vip_label,
            active
        );
        f.render_widget(
            Paragraph::new(truncate_width(&text, area.width as usize))
                .style(Style::default().fg(accent())),
            area,
        );
        return;
    }

    let b = block(" 音质工作站 ", false).border_style(Style::default().fg(border_dim()));
    let inner = b.inner(area);
    f.render_widget(b, area);
    if inner.height == 0 {
        return;
    }

    let left = Line::from(vec![
        Span::styled(
            format!("{} neiro", icons.logo()),
            Style::default().fg(accent()).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  酷狗音质下载终端",
            Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {} {}", icons.music(), platform_badge(app)),
            Style::default().fg(if app.platform == crate::platform::Platform::Lite {
                Color::Magenta
            } else {
                Color::Blue
            }),
        ),
    ]);
    let nf_label = match app.nerd_font {
        NerdFontMode::On => "开",
        NerdFontMode::Off => "关",
    };
    let state_part = if app.login_busy { "扫码中 · " } else { "" };
    let right = format!(
        "{} {}{}鼠标:{} · NF:{}",
        icons.user(),
        app.vip_label,
        if app.vip_label.is_empty() { "" } else { " · " },
        if app.mouse_capture {
            "捕获"
        } else {
            "可选中复制"
        },
        nf_label,
    );
    let right = if state_part.is_empty() {
        right
    } else {
        format!("{state_part}{right}")
    };
    let left_w = line_width(&left);
    let rw = UnicodeWidthStr::width(right.as_str());
    let inner_w = inner.width as usize;
    let line = if left_w + rw + 2 <= inner_w {
        let mut spans = left.spans;
        spans.push(Span::raw(" ".repeat(inner_w - left_w - rw)));
        spans.push(Span::styled(right, Style::default().fg(muted())));
        Line::from(spans)
    } else {
        Line::from(Span::styled(right, Style::default().fg(muted())))
    };
    f.render_widget(
        Paragraph::new(line),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
}

fn platform_badge(app: &App) -> String {
    match app.platform {
        crate::platform::Platform::Standard => "Standard 标准版".into(),
        crate::platform::Platform::Lite => "Lite 概念版".into(),
    }
}

fn line_width(l: &Line<'_>) -> usize {
    l.spans.iter().map(|s| s.width()).sum()
}

fn render_search_box(f: &mut Frame<'_>, area: Rect, app: &App, icons: Icons) {
    let focused = app.input_mode && app.modal.is_none();
    let title = if app.input_mode {
        format!(
            " {} 搜索输入中 · Enter 搜索 · Esc 退出编辑 ",
            icons.search()
        )
    } else {
        format!(" {} 搜索（按 / 或 i 输入） ", icons.search())
    };
    let b = block(title, focused).border_style(if app.input_mode {
        Style::default().fg(Color::Yellow)
    } else if app.focus == FocusPane::List && app.view == ViewMode::Search {
        Style::default().fg(accent())
    } else {
        Style::default().fg(border_dim())
    });
    let inner = b.inner(area);
    f.render_widget(b, area);
    if inner.height == 0 || inner.width < 4 {
        return;
    }
    if app.search_input.is_empty() && !app.input_mode {
        f.render_widget(
            Paragraph::new("输入歌名、歌手或专辑关键词…").style(Style::default().fg(border_dim())),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        return;
    }
    let prefix = "› ";
    let avail = (inner.width as usize).saturating_sub(2);
    let (slice, cursor_col) = visible_input_slice(&app.search_input, app.cursor, avail.max(1));
    let style = if app.input_mode {
        Style::default()
            .fg(Color::Reset)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(muted())
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                prefix,
                Style::default().fg(accent()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(slice, style),
        ])),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if focused {
        let cx = inner.x.saturating_add(2).saturating_add(cursor_col as u16);
        let max_cx = inner.x.saturating_add(inner.width.saturating_sub(1));
        f.set_cursor_position((cx.min(max_cx), inner.y));
    }
}

fn quality_badge(song: &Song) -> &'static str {
    if song.hash_for("flac").is_some() || song.hash_for("high").is_some() {
        "FLAC"
    } else if song.hash_for("320").is_some() {
        "320"
    } else {
        "128"
    }
}

fn song_running_status(app: &App) -> std::collections::HashMap<String, TaskStatus> {
    let mut m = std::collections::HashMap::new();
    for t in &app.queue {
        let key = song_key(&t.song);
        match t.status {
            TaskStatus::Running => {
                m.insert(key, TaskStatus::Running);
            }
            TaskStatus::Queued => {
                m.entry(key).or_insert(TaskStatus::Queued);
            }
            _ => {}
        }
    }
    m
}

fn render_search_list(f: &mut Frame<'_>, area: Rect, app: &App, icons: Icons) {
    let focused = app.focus == FocusPane::List && app.modal.is_none();
    let title = if app.current_query.is_empty() {
        format!(" {} 音乐列表（按 / 搜索） ", icons.music())
    } else {
        format!(
            " {} 「{}」 · {} 首 · 第 {} 页 ",
            icons.music(),
            truncate_width(&app.current_query, (area.width / 4).max(8) as usize),
            app.songs.len(),
            app.page
        )
    };
    let b = block(title, focused);
    let inner = b.inner(area);
    f.render_widget(b, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    // 第 0 行：工具状态条
    let toolbar = if app.searching {
        format!(
            "{} 正在搜索「{}」…",
            icons.spinner(app.spinner_tick),
            app.current_query
        )
    } else if !app.selected_keys.is_empty() {
        format!(
            "{} 已多选 {} 首（Space 增删 · Enter 导出所选 · d 直接下载 · Esc 清除）",
            icons.check(),
            app.selected_keys.len()
        )
    } else if let Some(err) = &app.search_error {
        format!(
            "{} {}",
            icons.cross(),
            truncate_width(err, inner.width.saturating_sub(4) as usize)
        )
    } else {
        format!(
            "{} j/k 移动  Space 多选  Enter 参数导出  d 快速下载  Tab 详情",
            icons.info()
        )
    };
    let toolbar_style = if app.search_error.is_some() {
        Style::default().fg(Color::Red)
    } else {
        Style::default().fg(muted())
    };
    f.render_widget(
        Paragraph::new(truncate_width(&toolbar, inner.width as usize)).style(toolbar_style),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    if inner.height < 2 {
        return;
    }
    let rows_top = inner.y + 1;
    let rows_h = inner.height - 1;

    if app.songs.is_empty() {
        let body: Vec<Line> = if app.searching {
            vec![Line::from(Span::styled(
                format!(
                    "{} 正在从上游检索曲库，请稍候…",
                    icons.spinner(app.spinner_tick)
                ),
                Style::default().fg(accent()),
            ))]
        } else if let Some(err) = &app.search_error {
            vec![
                Line::from(Span::styled(
                    "搜索请求失败",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(truncate_width(err, inner.width.saturating_sub(2) as usize)),
                Line::from(""),
                Line::from(Span::styled(
                    "按 / 修改关键词，或按 r 重试搜索",
                    Style::default().fg(muted()),
                )),
            ]
        } else if app.current_query.is_empty() {
            welcome_lines(icons, inner.width)
        } else {
            vec![
                Line::from(Span::styled(
                    format!("未找到与「{}」匹配的歌曲", app.current_query),
                    Style::default().fg(Color::Yellow),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "提示：尝试缩短关键词（如「歌手 歌名」），或切换 --platform 平台身份",
                    Style::default().fg(muted()),
                )),
            ]
        };
        f.render_widget(
            Paragraph::new(body).wrap(Wrap { trim: true }),
            Rect::new(inner.x + 1, rows_top, inner.width.saturating_sub(2), rows_h),
        );
        return;
    }

    let visible_rows = rows_h as usize;
    let scroll = compute_window_scroll(app.selected, app.list_scroll, visible_rows);
    let running_map = song_running_status(app);

    for slot in 0..visible_rows {
        let idx = scroll + slot;
        let Some(song) = app.songs.get(idx) else {
            break;
        };
        let y = rows_top + slot as u16;
        let row_area = Rect::new(inner.x, y, inner.width, 1);
        let selected = idx == app.selected;
        let skey = song_key(song);
        let checked = app.selected_keys.contains(&skey);
        let task_st = running_map.get(&skey).copied();

        let marker = if selected {
            format!("{} ", icons.chevron())
        } else {
            "  ".to_string()
        };
        let check_str = if checked {
            format!("{} ", icons.check())
        } else if let Some(st) = task_st {
            match st {
                TaskStatus::Running => format!("{} ", icons.spinner(app.spinner_tick)),
                TaskStatus::Queued => format!("{} ", icons.clock()),
                _ => "· ".to_string(),
            }
        } else {
            "· ".to_string()
        };

        let prefix_w = 4usize;
        let badge = quality_badge(song);
        let dur = format_duration_ms(song.duration_ms);
        let right_str = format!("{badge:>4} {dur}");
        let right_w = UnicodeWidthStr::width(right_str.as_str());
        let rw = inner.width as usize;

        let badge_color = if badge == "FLAC" {
            Color::Cyan
        } else {
            Color::Yellow
        };
        let mut spans = Vec::new();
        spans.push(Span::styled(
            pad_width(&format!("{marker}{check_str}"), prefix_w + 1),
            if checked {
                Style::default().fg(Color::Green)
            } else if selected {
                Style::default().fg(accent()).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(border_dim())
            },
        ));

        let used_left = prefix_w + 1;
        if rw > used_left + right_w + 2 {
            let text_w = rw - used_left - right_w;
            let title_style = if selected {
                Style::default().fg(accent()).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Reset)
            };
            if text_w >= 34 {
                // 歌名 + 歌手 + 专辑三列
                let album_w = (text_w / 5).clamp(6, 16);
                let artist_w = (text_w / 4).clamp(6, 18);
                let title_w = text_w.saturating_sub(album_w + artist_w + 2);
                spans.push(Span::styled(pad_width(&song.title, title_w), title_style));
                spans.push(Span::styled("  ", Style::default()));
                spans.push(Span::styled(
                    pad_width(song.display_artist(), artist_w),
                    Style::default().fg(Color::Gray),
                ));
                spans.push(Span::styled("  ", Style::default()));
                spans.push(Span::styled(
                    pad_width(&song.album, album_w),
                    Style::default().fg(border_dim()),
                ));
            } else if text_w >= 16 {
                let artist_w = (text_w / 3).clamp(4, 14);
                let title_w = text_w.saturating_sub(artist_w + 2);
                spans.push(Span::styled(pad_width(&song.title, title_w), title_style));
                spans.push(Span::styled("  ", Style::default()));
                spans.push(Span::styled(
                    pad_width(song.display_artist(), artist_w),
                    Style::default().fg(Color::Gray),
                ));
            } else {
                spans.push(Span::styled(
                    pad_width(
                        &format!("{} - {}", song.title, song.display_artist()),
                        text_w,
                    ),
                    title_style,
                ));
            }
        } else if rw > used_left {
            spans.push(Span::styled(
                truncate_width(&song.title, rw - used_left),
                Style::default().fg(accent()),
            ));
        }

        // 右侧徽标与时长（确保贴在右端）
        let current_w: usize = spans.iter().map(Span::width).sum();
        let tail_w = UnicodeWidthStr::width(right_str.as_str());
        if rw > current_w + tail_w + 1 {
            spans.push(Span::raw(" ".repeat(rw - current_w - tail_w)));
            spans.push(Span::styled(
                format!("{badge:>4}"),
                Style::default()
                    .fg(badge_color)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!(" {dur}"),
                Style::default().fg(muted()),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), row_area);
    }
}

fn welcome_lines(icons: Icons, width: u16) -> Vec<Line<'static>> {
    let pad = if width >= 44 { "  " } else { "" };
    let mut v = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("{pad}{} neiro · 终端音质工作站", icons.logo()),
            Style::default().fg(accent()).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    let tips = [
        ("/ 或 i", "聚焦搜索框，输入歌名/歌手后回车"),
        ("Space", "多选歌曲（选中后高亮行会显示 ✓）"),
        ("Enter", "打开导出参数弹窗（可选具体音质/格式）"),
        ("d", "按底部栏当前参数直接加入下载队列"),
        ("2", "切换到下载队列视图查看进度与结果"),
        ("u", "扫码登录（可选，token 按平台隔离）"),
        ("t / Tab", "切换详情标签 / 切换焦点面板"),
    ];
    for (k, desc) in tips {
        v.push(Line::from(vec![
            Span::raw(pad.to_string()),
            Span::styled(
                pad_width(k, 8),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(desc.to_string(), Style::default().fg(Color::Gray)),
        ]));
    }
    v.push(Line::from(""));
    v.push(Line::from(Span::styled(
        format!("{pad}仅下载当前账号有权限的完整音频；防试听、防假无损、防错词"),
        Style::default().fg(border_dim()),
    )));
    v
}

fn render_queue_list(f: &mut Frame<'_>, area: Rect, app: &App, icons: Icons) {
    let focused = app.focus == FocusPane::List && app.modal.is_none();
    let active = app.active_task_count();
    let b = block(
        format!(
            " {} 下载队列 · {} 活动 / {} 总计 ",
            icons.download(),
            active,
            app.queue.len()
        ),
        focused,
    );
    let inner = b.inner(area);
    f.render_widget(b, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let hint = if app.queue.is_empty() {
        format!("{} 在搜索列表按 d 或 Enter 添加下载任务", icons.info())
    } else {
        format!(
            "{} x 取消/移除当前任务  X 取消全部/清理  Enter 重新设置导出",
            icons.info()
        )
    };
    f.render_widget(
        Paragraph::new(truncate_width(&hint, inner.width as usize))
            .style(Style::default().fg(muted())),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if inner.height < 2 {
        return;
    }
    let rows_top = inner.y + 1;
    let rows_h = inner.height - 1;
    if app.queue.is_empty() {
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!("{} 下载队列为空", icons.queue()),
                Style::default().fg(accent()).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from("· 按 1 回到搜索列表选择歌曲"),
            Line::from("· 按 Space 多选后按 Enter 可在弹窗中为整批歌曲选择音质"),
            Line::from("· 导出前会自动校验完整性与编码，绝不生成假无损 FLAC"),
        ];
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: true })
                .style(Style::default().fg(Color::Gray)),
            Rect::new(inner.x + 2, rows_top, inner.width.saturating_sub(4), rows_h),
        );
        return;
    }

    let rh = list_row_height(ViewMode::Queue, rows_h as usize);
    let visible = (rows_h as usize) / rh;
    if visible == 0 {
        return;
    }
    let scroll = compute_window_scroll(app.queue_selected, app.list_scroll, visible);

    for slot in 0..visible {
        let idx = scroll + slot;
        let Some(task) = app.queue.get(idx) else {
            break;
        };
        let y = rows_top + (slot * rh) as u16;
        let selected = idx == app.queue_selected;
        let (icon, icon_color) = match task.status {
            TaskStatus::Queued => (icons.clock(), Color::Gray),
            TaskStatus::Running => (icons.spinner(app.spinner_tick), Color::Yellow),
            TaskStatus::Done => (icons.check(), Color::Green),
            TaskStatus::Failed => (icons.cross(), Color::Red),
            TaskStatus::Cancelling => (icons.spinner(app.spinner_tick), Color::Yellow),
            TaskStatus::Cancelled => (icons.cross(), muted()),
        };
        let rw = inner.width as usize;
        let left_marker = if selected { "▌" } else { " " };
        let right_info = match task.status {
            TaskStatus::Running => {
                if let Some(r) = task.progress_ratio() {
                    format!("{:>3}%", (r * 100.0).round() as u32)
                } else {
                    format!("{}kb/s", task.speed_bps / 1000)
                }
            }
            TaskStatus::Done => task.quality_label.clone(),
            TaskStatus::Failed => "失败".into(),
            TaskStatus::Queued => "排队".into(),
            TaskStatus::Cancelling => "正在取消".into(),
            TaskStatus::Cancelled => "取消".into(),
        };
        let head_style = if selected {
            Style::default().fg(accent()).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Reset)
        };
        let left_spans = vec![
            Span::styled(
                left_marker.to_string(),
                Style::default().fg(if selected { accent() } else { Color::Reset }),
            ),
            Span::styled(format!("{icon} "), Style::default().fg(icon_color)),
            Span::styled(
                truncate_width(
                    &format!("{} - {}", task.song.title, task.song.display_artist()),
                    rw.saturating_sub(24),
                ),
                head_style,
            ),
        ];
        let head = join_left_right(
            left_spans,
            vec![Span::styled(
                right_info,
                Style::default().fg(icon_color).add_modifier(Modifier::BOLD),
            )],
            rw,
        );
        f.render_widget(
            Paragraph::new(truncate_line(head, rw)),
            Rect::new(inner.x, y, inner.width, 1),
        );

        if rh >= 2 && y + 1 < inner.y + inner.height {
            let detail_line = task_subline(task, icons, rw.saturating_sub(4));
            f.render_widget(
                Paragraph::new(detail_line),
                Rect::new(inner.x + 2, y + 1, inner.width.saturating_sub(2), 1),
            );
        }
    }
}

fn task_subline(task: &DownloadTask, _icons: Icons, max_w: usize) -> Line<'static> {
    match task.status {
        TaskStatus::Running => {
            let ratio = task.progress_ratio().unwrap_or(0.0);
            let bar_w = 10usize.min(max_w / 2);
            let filled = (ratio * bar_w as f64).round() as usize;
            let bar: String = std::iter::repeat_n('█', filled)
                .chain(std::iter::repeat_n('░', bar_w.saturating_sub(filled)))
                .collect();
            let total = task
                .total
                .map(format_size)
                .unwrap_or_else(|| "?".to_string());
            let text = format!(
                "{} {}/{} {} · {}",
                bar,
                format_size(task.downloaded),
                total,
                format_size(task.speed_bps) + "/s",
                task.stage
            );
            Line::from(Span::styled(
                truncate_width(&text, max_w),
                Style::default().fg(Color::Yellow),
            ))
        }
        TaskStatus::Done => Line::from(Span::styled(
            truncate_width(&task.summary.clone().unwrap_or_default(), max_w),
            Style::default().fg(Color::Green),
        )),
        TaskStatus::Failed => Line::from(Span::styled(
            truncate_width(
                &task.error.clone().unwrap_or_else(|| "未知错误".into()),
                max_w,
            ),
            Style::default().fg(Color::Red),
        )),
        _ => Line::from(Span::styled(
            truncate_width(
                &format!(
                    "{} · 目标 {}",
                    task.stage,
                    task.ov.format.extension("mp3").to_uppercase()
                ),
                max_w,
            ),
            Style::default().fg(muted()),
        )),
    }
}

fn join_left_right(
    mut left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    total_w: usize,
) -> Line<'static> {
    let lw: usize = left.iter().map(Span::width).sum();
    let rw: usize = right.iter().map(Span::width).sum();
    if lw + rw < total_w {
        left.push(Span::raw(" ".repeat(total_w - lw - rw)));
    }
    left.extend(right);
    Line::from(left)
}

fn truncate_line(line: Line<'static>, width: usize) -> Line<'static> {
    if line_width(&line) <= width {
        return line;
    }
    let mut out = Vec::new();
    let mut used = 0usize;
    for span in line.spans {
        let sw = span.width();
        if used + sw <= width {
            used += sw;
            out.push(span);
        } else if used < width {
            let remain = width - used;
            out.push(Span::styled(
                truncate_width(&span.content, remain),
                span.style,
            ));
            break;
        } else {
            break;
        }
    }
    Line::from(out)
}

fn render_detail(f: &mut Frame<'_>, area: Rect, app: &App, icons: Icons) {
    let song_opt = app.current_song();
    let title = song_opt
        .map(|s| {
            truncate_width(
                &format!("{} - {}", s.display_artist(), s.title),
                (area.width / 2).max(10) as usize,
            )
        })
        .unwrap_or_else(|| "曲目详情".to_string());
    let focused = (app.focus == FocusPane::Detail || app.narrow_show_detail) && app.modal.is_none();
    let b = block(format!(" {title} "), focused);
    let inner = b.inner(area);
    f.render_widget(b, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let (tab_rect, content_rect) = if inner.height >= 4 {
        (
            Rect::new(inner.x, inner.y, inner.width, 1),
            Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1),
        )
    } else {
        (Rect::new(inner.x, inner.y, inner.width, 0), inner)
    };

    let tab_rects = detail_tab_rects(tab_rect);
    for (i, tab) in DetailTab::ALL.iter().enumerate() {
        let icon = match tab {
            DetailTab::Lyrics => icons.lyrics(),
            DetailTab::Quality => icons.disc(),
            DetailTab::Cover => icons.music(),
            DetailTab::Info => icons.info(),
        };
        let active = *tab == app.detail_tab;
        let label = format!("{icon} {}", tab.label());
        let st = if active {
            Style::default()
                .fg(Color::Black)
                .bg(accent())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(muted())
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                pad_width(&format!(" {label}"), tab_rects[i].width as usize),
                st,
            ))),
            tab_rects[i],
        );
    }

    if content_rect.height == 0 || content_rect.width == 0 {
        return;
    }
    let Some(song) = song_opt else {
        f.render_widget(
            Paragraph::new(
                "暂无选中曲目\n\n搜索后在左侧高亮任意歌曲即可查看歌词、音质权益与封面预览。",
            )
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(muted())),
            content_rect,
        );
        return;
    };

    match app.detail_tab {
        DetailTab::Lyrics => render_lyric_tab(f, content_rect, app, song, icons),
        DetailTab::Quality => render_quality_tab(f, content_rect, app, song, icons),
        DetailTab::Cover => render_cover_tab(f, content_rect, app, icons),
        DetailTab::Info => render_info_tab(f, content_rect, app, song),
    }
}

fn render_lyric_tab(f: &mut Frame<'_>, area: Rect, app: &App, song: &Song, icons: Icons) {
    let key = song_key(song);
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.lyric_cache.get(&key) {
        Some(LyricPreview::Ready(l)) => {
            lines.push(Line::from(Span::styled(
                truncate_width(
                    &format!(
                        "{} 匹配：{} - {} · 时长 {} · 来源 {}",
                        icons.check(),
                        l.matched_song,
                        l.matched_singer,
                        format_duration_ms(l.matched_duration_ms),
                        l.source_label
                    ),
                    area.width as usize,
                ),
                Style::default().fg(Color::Green),
            )));
            lines.push(Line::from(Span::styled(
                "─".repeat(area.width as usize),
                Style::default().fg(border_dim()),
            )));
            let text_lines: Vec<&str> = if l.plain_text.trim().is_empty() {
                l.lrc.lines().collect()
            } else {
                l.plain_text.lines().collect()
            };
            for t in text_lines {
                if !t.trim().is_empty() {
                    lines.push(Line::from(Span::styled(
                        truncate_width(t, area.width as usize),
                        Style::default().fg(Color::Reset),
                    )));
                }
            }
            if lines.len() <= 2 {
                lines.push(Line::from(Span::styled(
                    "（歌词内容为空）",
                    Style::default().fg(muted()),
                )));
            }
        }
        Some(LyricPreview::Loading) => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("{} 正在匹配并校验歌词…", icons.spinner(app.spinner_tick)),
                Style::default().fg(accent()),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "选优规则：歌名/歌手相似度 + 时长容差 + DJ/现场/伴奏版本惩罚，",
                Style::default().fg(muted()),
            )));
            lines.push(Line::from(Span::styled(
                "下载前还会核对 LRC 内嵌 [ti]/[ar] 标签，避免张冠李戴。",
                Style::default().fg(muted()),
            )));
        }
        None => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("{} 尚未加载歌词（高亮停止片刻后自动匹配）", icons.info()),
                Style::default().fg(muted()),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "提示：移动光标切换曲目或按 r 可刷新当前曲目预览。",
                Style::default().fg(muted()),
            )));
        }
        Some(LyricPreview::NotFound(msg)) => {
            lines.push(Line::from(Span::styled(
                format!("{} 未找到可靠歌词", icons.info()),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                truncate_width(msg, area.width as usize),
                Style::default().fg(muted()),
            )));
            lines.push(Line::from(Span::styled(
                "导出时会跳过歌词内嵌，但音频与曲目信息/封面仍会正常写入。",
                Style::default().fg(muted()),
            )));
        }
        Some(LyricPreview::Error(e)) => {
            lines.push(Line::from(Span::styled(
                format!("{} 歌词获取失败（不影响音频下载）", icons.cross()),
                Style::default().fg(Color::Red),
            )));
            lines.push(Line::from(""));
            for chunk in chunk_str(e, area.width.saturating_sub(2) as usize)
                .into_iter()
                .take(6)
            {
                lines.push(Line::from(Span::styled(
                    chunk,
                    Style::default().fg(muted()),
                )));
            }
        }
    }
    let scroll = app
        .detail_scroll
        .min(lines.len().saturating_sub(area.height as usize));
    let visible: Vec<Line<'static>> = lines
        .into_iter()
        .skip(scroll)
        .take(area.height as usize)
        .collect();
    f.render_widget(Paragraph::new(visible), area);
}

fn chunk_str(s: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > width {
            out.push(std::mem::take(&mut cur));
            w = 0;
        }
        cur.push(ch);
        w += cw;
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

fn quality_rows_fallback(
    song: &Song,
    access: Option<&[QualityAccess]>,
) -> Vec<(Quality, bool, u64, String, String, bool)> {
    let mut out = Vec::new();
    let base = [
        Quality::Flac,
        Quality::High,
        Quality::K320,
        Quality::K128,
        Quality::Super,
        Quality::ViperAtmos,
        Quality::ViperTape,
        Quality::ViperClear,
    ];
    for q in base {
        let acc = access.and_then(|list| list.iter().find(|a| a.quality == q));
        let search_has = song.hash_for(q.as_param()).is_some();
        let exists = acc.map(|a| a.exists).unwrap_or(false) || search_has;
        let size = acc
            .map(|a| a.filesize)
            .filter(|s| *s > 0)
            .or_else(|| song.sizes.get(q.as_param()).copied())
            .unwrap_or(0);
        let fmt_info = acc
            .map(|a| {
                if a.bitrate > 0 {
                    format!(
                        "{}/{}",
                        a.extname.to_uppercase(),
                        crate::quality::format_bitrate(a.bitrate)
                    )
                } else {
                    a.extname.to_uppercase()
                }
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                song.bitrate_hint
                    .get(q.as_param())
                    .map(|b| crate::quality::format_bitrate(*b))
                    .unwrap_or_else(|| q.short_label().to_string())
            });
        let note = match acc {
            Some(a) if a.exists => {
                if a.need_vip_hint {
                    "预检需会员权益（以实测为准）".to_string()
                } else {
                    "未见会员标记".to_string()
                }
            }
            Some(_) if search_has => "搜索结果含 hash*".to_string(),
            Some(_) => "上游未提供".to_string(),
            None => {
                if search_has {
                    "搜索结果含 hash*".to_string()
                } else {
                    "未见 hash".to_string()
                }
            }
        };
        out.push((
            q,
            exists,
            size,
            fmt_info,
            note,
            acc.map(|a| a.need_vip_hint).unwrap_or(false),
        ));
    }
    out
}

fn render_quality_tab(f: &mut Frame<'_>, area: Rect, app: &App, song: &Song, icons: Icons) {
    let key = song_key(song);
    let cached = app.quality_cache.get(&key);
    let access_ref: Option<&[QualityAccess]> = match cached {
        Some(QualityPreview::Ready(v)) => Some(v.as_slice()),
        _ => None,
    };
    let rows = quality_rows_fallback(song, access_ref);

    let status_line = match cached {
        Some(QualityPreview::Loading) => format!(
            "{} 正在查询 /v2/get_res_privilege…（下方先展示搜索 hash 提示）",
            icons.spinner(app.spinner_tick)
        ),
        Some(QualityPreview::Error(e)) => format!(
            "{} 预检失败：{}（仍可尝试直接下载）",
            icons.cross(),
            truncate_width(e, area.width.saturating_sub(10) as usize)
        ),
        Some(QualityPreview::Ready(_)) => format!(
            "{} 音质资源预检结果（* 最终以下载取链与文件实测为准）",
            icons.check()
        ),
        None => "尚未查询权益（按 r 刷新）".to_string(),
    };
    let status_color = match cached {
        Some(QualityPreview::Error(_)) => Color::Yellow,
        Some(QualityPreview::Ready(_)) => Color::Green,
        _ => muted(),
    };
    f.render_widget(
        Paragraph::new(truncate_width(&status_line, area.width as usize))
            .style(Style::default().fg(status_color)),
        Rect::new(area.x, area.y, area.width, 1),
    );

    let row_h = 1u16;
    let list_top = area.y + 1;
    let max_table_rows = area.height.saturating_sub(5).max(1);
    let offset = app
        .detail_scroll
        .min(rows.len().saturating_sub(max_table_rows as usize));
    for (i, (q, exists, size, fmt, note, vip)) in rows.iter().skip(offset).enumerate() {
        if i as u16 >= max_table_rows {
            break;
        }
        let y = list_top + (i as u16) * row_h;
        if y >= area.y + area.height {
            break;
        }
        let rw = area.width as usize;
        let qcol = pad_width(q.short_label(), 8);
        let scol = pad_width(
            &if *size > 0 {
                format_size(*size)
            } else {
                "-".into()
            },
            8,
        );
        let fcol_w = if rw >= 52 { 16 } else { 10 };
        let fcol = pad_width(fmt, fcol_w);
        let left_w = 8 + 8 + fcol_w;
        let note_w = rw.saturating_sub(left_w + 2);
        let status_icon = if !*exists {
            icons.cross()
        } else if *vip {
            icons.lock()
        } else {
            icons.check()
        };
        let color = if !*exists {
            border_dim()
        } else if *vip {
            Color::Yellow
        } else {
            Color::Green
        };
        let spans = vec![
            Span::styled(
                qcol,
                if *exists {
                    Style::default().fg(accent()).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(border_dim())
                },
            ),
            Span::styled(scol, Style::default().fg(Color::Gray)),
            Span::styled(fcol, Style::default().fg(Color::Gray)),
            Span::raw("  "),
            Span::styled(
                truncate_width(&format!("{status_icon} {note}"), note_w.max(1)),
                Style::default().fg(color),
            ),
        ];
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(area.x, y, area.width, 1),
        );
    }

    let note_top = list_top
        + (rows
            .len()
            .saturating_sub(offset)
            .min(max_table_rows as usize) as u16);
    if note_top < area.y + area.height {
        let notes = vec![
            Line::from(Span::styled(
                "说明：privilege != 0 不代表一定不能下载；预检仅作提示。",
                Style::default().fg(muted()),
            )),
            Line::from(Span::styled(
                "实际下载会检查 hash 一致性、试听偏移与实测码率/编码。",
                Style::default().fg(muted()),
            )),
        ];
        f.render_widget(
            Paragraph::new(notes).wrap(Wrap { trim: true }),
            Rect::new(
                area.x,
                note_top + 1,
                area.width,
                (area.y + area.height - note_top - 1).min(4),
            ),
        );
    }
}

fn render_cover_tab(f: &mut Frame<'_>, area: Rect, app: &App, icons: Icons) {
    let Some(song) = app.current_song() else {
        return;
    };
    let key = song_key(song);
    match app.cover_cache.get(&key) {
        Some(CoverPreview::Ready(p)) => {
            if area.width == 0 || area.height == 0 || p.cols == 0 || p.rows == 0 {
                return;
            }
            // 缓存像素按面板可用空间等比降采样为半块单元格，保证常规终端尺寸也能显示
            let cap_h = u16::from(area.height >= 4);
            let avail_rows = (area.height - cap_h) as usize;
            let max_px_rows = (avail_rows * 2).max(1);
            let mut w = (area.width as usize).min(p.cols as usize).max(1);
            let mut h = (w * p.rows as usize / p.cols as usize).max(1);
            if h > max_px_rows {
                h = max_px_rows;
                w = (h * p.cols as usize / p.rows as usize)
                    .max(1)
                    .min(area.width as usize);
            }
            let cell_rows = h.div_ceil(2);
            let cell_cols = w;
            let x0 = area.x + (area.width as usize - cell_cols) as u16 / 2;
            let y0 = area.y + (avail_rows.saturating_sub(cell_rows) / 2) as u16;
            for row in 0..cell_rows {
                let mut spans = Vec::with_capacity(cell_cols);
                for x in 0..cell_cols {
                    let sx = (x * p.cols as usize / cell_cols) as u16;
                    let top_py = 2 * row;
                    let bot_py = 2 * row + 1;
                    let top_y = (top_py * p.rows as usize / h) as u16;
                    let top = p.pixel(sx, top_y).unwrap_or([0, 0, 0]);
                    let bot = if bot_py < h {
                        let by = (bot_py * p.rows as usize / h) as u16;
                        p.pixel(sx, by)
                    } else {
                        None
                    };
                    let (fg, bg) = match bot {
                        Some(b) => (
                            Color::Rgb(top[0], top[1], top[2]),
                            Color::Rgb(b[0], b[1], b[2]),
                        ),
                        None => (Color::Rgb(top[0], top[1], top[2]), Color::Reset),
                    };
                    spans.push(Span::styled("▀", Style::default().fg(fg).bg(bg)));
                }
                f.render_widget(
                    Paragraph::new(Line::from(spans)),
                    Rect::new(x0, y0 + row as u16, cell_cols as u16, 1),
                );
            }
            if cap_h == 1 {
                let cap_y = y0 + cell_rows as u16;
                if cap_y < area.y + area.height {
                    let cap = format!("封面原图 {}×{}", p.orig_width, p.orig_height);
                    f.render_widget(
                        Paragraph::new(truncate_width(&cap, area.width as usize))
                            .alignment(Alignment::Center)
                            .style(Style::default().fg(muted())),
                        Rect::new(area.x, cap_y, area.width, 1),
                    );
                }
            }
        }
        Some(CoverPreview::Error(e)) => {
            let mut lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("{} 封面预览不可用", icons.music()),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
            ];
            for c in chunk_str(e, area.width.saturating_sub(4) as usize)
                .into_iter()
                .take(3)
            {
                lines.push(Line::from(Span::styled(c, Style::default().fg(muted()))));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "下载时仍会重新尝试获取封面；封面失败不影响音频导出。",
                Style::default().fg(muted()),
            )));
            f.render_widget(
                Paragraph::new(lines).wrap(Wrap { trim: true }),
                Rect::new(
                    area.x + 2,
                    area.y,
                    area.width.saturating_sub(4),
                    area.height,
                ),
            );
        }
        _ => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        "{} {} 正在获取封面…",
                        icons.spinner(app.spinner_tick),
                        icons.disc()
                    ),
                    Style::default().fg(accent()),
                )),
            ];
            f.render_widget(
                Paragraph::new(lines).alignment(Alignment::Center),
                Rect::new(
                    area.x,
                    area.y + area.height / 3,
                    area.width,
                    3.min(area.height),
                ),
            );
        }
    }
}

fn render_info_tab(f: &mut Frame<'_>, area: Rect, app: &App, song: &Song) {
    let mut hashes: Vec<String> = Vec::new();
    for (k, h) in &song.hashes {
        hashes.push(format!("{k}:{:.10}…", h));
    }
    let lines_text = vec![
        format!("标题        {}", song.title),
        format!("歌手        {}", song.display_artist()),
        format!(
            "专辑        {}",
            if song.album.is_empty() {
                "-"
            } else {
                &song.album
            }
        ),
        format!("时长        {}", format_duration_ms(song.duration_ms)),
        format!("专辑 ID     {}", song.album_id),
        format!("MixSongID   {}", song.mix_song_id),
        format!("AlbumAudioID {}", song.album_audio_id),
        format!(
            "搜索 Privilege {}",
            song.privilege
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into())
        ),
        format!("主 Hash     {}", song.hash),
        format!(
            "音质 Hashes {}",
            if hashes.is_empty() {
                "-".into()
            } else {
                hashes.join("  ")
            }
        ),
        format!(
            "当前导出    {} · {} · {}",
            app.settings.format_short(),
            app.settings.quality_short(),
            app.settings.channels_short()
        ),
        format!(
            "内嵌选项    歌词:{}  同名LRC:{}  封面:{}  覆盖:{}",
            app.settings.embed_lyrics,
            app.settings.write_lrc,
            app.settings.embed_cover,
            app.settings.overwrite
        ),
        String::new(),
        "键位提示：t 或 [ ] 切换详情标签，Tab 切换列表/详情焦点，j/k 在详情聚焦时滚动。"
            .to_string(),
    ];
    let scroll = app
        .detail_scroll
        .min(lines_text.len().saturating_sub(area.height as usize));
    let out: Vec<Line> = lines_text
        .into_iter()
        .skip(scroll)
        .take(area.height as usize)
        .map(|s| {
            Line::from(Span::styled(
                truncate_width(&s, area.width as usize),
                Style::default().fg(Color::Reset),
            ))
        })
        .collect();
    f.render_widget(Paragraph::new(out), area);
}

fn render_export_bar(f: &mut Frame<'_>, area: Rect, app: &App, icons: Icons) {
    let s = &app.settings;
    let fmt_color = match s.format {
        OutputFormat::Mp3 => Color::Cyan,
        OutputFormat::Flac => Color::Green,
        OutputFormat::Source => Color::Yellow,
    };
    let lyric_txt = format!(
        "{}{}",
        if s.embed_lyrics { "内嵌" } else { "关" },
        if s.write_lrc { "+LRC" } else { "" }
    );
    let cover_txt = if s.embed_cover { "内嵌" } else { "关" };

    if area.height >= 3 {
        let title = if area.width >= 58 {
            format!(" {} 导出配置（Enter 打开详细参数） ", icons.key())
        } else {
            format!(" {} 导出配置 ", icons.key())
        };
        let b = block(title, false);
        let inner = b.inner(area);
        f.render_widget(b, area);
        let line = if inner.width < 64 {
            Line::from(vec![
                Span::styled("格式 ", Style::default().fg(muted())),
                Span::styled(
                    s.format_short(),
                    Style::default().fg(fmt_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled("(f) 音质 ", Style::default().fg(border_dim())),
                Span::styled(s.quality_short(), Style::default().fg(accent())),
                Span::styled("(Q) 歌词 ", Style::default().fg(border_dim())),
                Span::styled(
                    lyric_txt,
                    Style::default().fg(if s.embed_lyrics {
                        Color::Green
                    } else {
                        muted()
                    }),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled("格式 ", Style::default().fg(muted())),
                Span::styled(
                    s.format_short(),
                    Style::default().fg(fmt_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled("(f)  音质 ", Style::default().fg(border_dim())),
                Span::styled(
                    s.quality_short(),
                    Style::default().fg(accent()).add_modifier(Modifier::BOLD),
                ),
                Span::styled("(Q)  声道 ", Style::default().fg(border_dim())),
                Span::styled(s.channels_short(), Style::default().fg(Color::Reset)),
                Span::styled("(C)  歌词 ", Style::default().fg(border_dim())),
                Span::styled(
                    lyric_txt,
                    Style::default().fg(if s.embed_lyrics {
                        Color::Green
                    } else {
                        muted()
                    }),
                ),
                Span::styled("(L)  封面 ", Style::default().fg(border_dim())),
                Span::styled(
                    cover_txt,
                    Style::default().fg(if s.embed_cover { Color::Green } else { muted() }),
                ),
                Span::styled("(p)", Style::default().fg(border_dim())),
            ])
        };
        if inner.height > 0 {
            f.render_widget(
                Paragraph::new(line),
                Rect::new(inner.x, inner.y, inner.width, 1),
            );
        }
        if inner.height >= 2 {
            let l2 = format!(
                "目录 {}   │   码率 {}（转 MP3 时）   │   d 直接下载所选",
                truncate_width(
                    &s.output_dir.display().to_string(),
                    (inner.width / 2) as usize
                ),
                s.bitrate
            );
            f.render_widget(
                Paragraph::new(truncate_width(&l2, inner.width as usize))
                    .style(Style::default().fg(muted())),
                Rect::new(inner.x, inner.y + 1, inner.width, 1),
            );
        }
    } else {
        let text = format!(
            " {} 格式:{}({} ) 音质:{}(Q) 歌词:{}(L) 封面:{}(p) Enter:设置 d:下载 ",
            icons.key(),
            s.format_short(),
            "f",
            s.quality_short(),
            lyric_txt,
            cover_txt
        );
        f.render_widget(
            Paragraph::new(truncate_width(&text, area.width as usize)),
            area,
        );
    }
}

fn render_status_bar(f: &mut Frame<'_>, area: Rect, app: &App, icons: Icons) {
    let busy =
        app.searching || app.account_loading || app.active_task_count() > 0 || app.login_busy;
    let prefix = if busy {
        format!("{} ", icons.spinner(app.spinner_tick))
    } else {
        format!("{} ", icons.dot())
    };
    let left = format!("{prefix}{}", app.status_message);
    let right = if app.input_mode {
        "Enter 搜索 · Esc 取消编辑 · Ctrl+U 清空".to_string()
    } else if area.width >= 80 {
        format!(
            "1 列表 · 2 队列({}) · / 搜索 · Space 多选 · t 标签 · ? 帮助 · q 退出",
            app.active_task_count()
        )
    } else {
        "Tab 切换 · / 搜索 · ? 帮助 · q 退出".to_string()
    };
    let lw = UnicodeWidthStr::width(left.as_str());
    let rw = UnicodeWidthStr::width(right.as_str());
    let w = area.width as usize;
    let line = if rw + 4 < w && lw + rw + 2 <= w {
        Line::from(vec![
            Span::styled(prefix, Style::default().fg(accent())),
            Span::styled(
                app.status_message.clone(),
                Style::default().fg(Color::Reset),
            ),
            Span::raw(" ".repeat(w - lw - rw)),
            Span::styled(right, Style::default().fg(border_dim())),
        ])
    } else {
        Line::from(Span::styled(
            truncate_width(&left, w),
            Style::default().fg(Color::Reset),
        ))
    };
    f.render_widget(Paragraph::new(line), area);
}

fn centered_rect(area: Rect, max_w: u16, max_h: u16) -> Rect {
    let w = area.width.min(max_w);
    let h = area.height.min(max_h);
    let x = area.x + (area.width - w) / 2;
    let y = area.y + (area.height - h) / 2;
    Rect::new(x, y, w, h)
}

fn render_modal(f: &mut Frame<'_>, modal: &Modal, icons: Icons) {
    let area = f.area();
    match modal {
        Modal::Help => render_help_modal(f, area),
        Modal::ExportConfig { .. } => {
            render_export_modal(f, area, modal, icons);
        }
        Modal::Login {
            url,
            matrix,
            status,
        } => render_login_modal(f, area, matrix, status, url, icons),
        Modal::Confirm { title, detail, .. } => {
            let rect = centered_rect(area, 64, 9);
            f.render_widget(Clear, rect);
            let b = block(format!(" ⚠ {} ", title), true)
                .border_style(Style::default().fg(Color::Yellow));
            let inner = b.inner(rect);
            f.render_widget(b, rect);
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    truncate_width(detail, inner.width as usize),
                    Style::default().fg(Color::Reset),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        "Y / Enter ",
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("确认    "),
                    Span::styled(
                        "N / Esc ",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("取消"),
                ]),
            ];
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
        }
        Modal::Notice { title, message } => {
            let rect = centered_rect(area, 70, 12);
            f.render_widget(Clear, rect);
            let b = block(format!(" {title} "), true);
            let inner = b.inner(rect);
            f.render_widget(b, rect);
            f.render_widget(
                Paragraph::new(format!("{message}\n\n按 Esc 或 Enter 关闭"))
                    .wrap(Wrap { trim: true }),
                inner,
            );
        }
    }
}

fn render_help_modal(f: &mut Frame<'_>, area: Rect) {
    let rect = centered_rect(area, 96, 34);
    f.render_widget(Clear, rect);
    let b = block(" ⌨ 键盘快捷键与操作指南 ", true);
    let inner = b.inner(rect);
    f.render_widget(b, rect);
    let items: [(&str, &str); 28] = [
        ("/ 或 i", "聚焦搜索框输入关键词"),
        ("Enter(输入态)", "执行搜索并退出输入态"),
        ("Esc", "关弹窗/退出输入/清多选(不退出)"),
        ("1 / 2", "搜索列表 / 下载队列视图"),
        ("Tab / Shift+Tab", "列表与详情焦点（窄屏整屏切换）"),
        ("j k / ↑ ↓", "上下移动或详情聚焦时滚动"),
        ("PgUp / PgDn", "翻页（列表边界翻上一/下一页）"),
        ("Space", "搜索列表多选并下移"),
        ("Enter", "打开导出参数弹窗"),
        ("d", "按底部栏当前参数直接下载"),
        ("f", "循环切换 MP3 / FLAC / 源格式"),
        ("Q", "循环切换自动最优与各档音质"),
        ("C / L / o / p", "声道/内嵌歌词/LRC/封面开关"),
        ("t 或 [ / ]", "切换右侧详情标签页"),
        ("u", "扫码登录（对应平台官方 App）"),
        ("U", "退出当前平台登录（需确认）"),
        ("r", "刷新会员、权益、歌词与封面"),
        ("x（队列视图）", "取消活动任务 / 移除已结束任务"),
        ("X", "取消全部活动任务（需确认）"),
        ("m", "开关鼠标捕获（默认关方便复制）"),
        ("--nerd-font off", "关闭 Nerd Font 用普通 Unicode"),
        ("?", "打开本帮助弹窗"),
        ("q / Ctrl+C", "退出（有活动任务时先确认）"),
        ("音质说明", "FLAC=无损 Hi-Res=高解析 Super=DSD"),
        ("假无损防护", "有损源请求 FLAC 直接拒绝导出"),
        ("试听防护", "拒绝 hash_offset 与过短时长"),
        ("降级防护", "指定音质默认不静默降到低音质"),
        ("歌词选优", "时长/歌手/版本匹配并核 [ti]/[ar]"),
    ];
    if inner.width >= 62 {
        let half = items.len().div_ceil(2);
        let col_w = (inner.width - 4) / 2;
        for (col, slice) in [&items[..half], &items[half..]].iter().enumerate() {
            let lines: Vec<Line> = slice
                .iter()
                .map(|(k, v)| {
                    Line::from(vec![
                        Span::styled(
                            pad_width(k, 15),
                            Style::default()
                                .fg(Color::Yellow)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            truncate_width(v, col_w.saturating_sub(15) as usize),
                            Style::default().fg(Color::Gray),
                        ),
                    ])
                })
                .take(inner.height.saturating_sub(2) as usize)
                .collect();
            let x = inner.x + col as u16 * (col_w + 4);
            f.render_widget(
                Paragraph::new(lines),
                Rect::new(x, inner.y, col_w, inner.height.saturating_sub(2)),
            );
        }
    } else {
        let lines: Vec<Line> = items
            .iter()
            .map(|(k, v)| Line::from(format!("{k}：{v}")))
            .take(inner.height.saturating_sub(1) as usize)
            .map(|l| {
                let s: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
                Line::from(Span::styled(
                    truncate_width(&s, inner.width as usize),
                    Style::default().fg(Color::Gray),
                ))
            })
            .collect();
        f.render_widget(
            Paragraph::new(lines),
            Rect::new(
                inner.x,
                inner.y,
                inner.width,
                inner.height.saturating_sub(1),
            ),
        );
    }
    let foot_y = inner.y + inner.height.saturating_sub(1);
    if inner.height > 0 {
        f.render_widget(
            Paragraph::new("按 Esc、Enter 或 ? 关闭帮助").style(Style::default().fg(accent())),
            Rect::new(inner.x, foot_y, inner.width, 1),
        );
    }
}

fn export_field_value(
    draft: &crate::tui::state::ExportSettings,
    field: usize,
    icons: Icons,
) -> String {
    let on_off = |b: bool| {
        if b {
            format!("{} 开启", icons.check())
        } else {
            format!("{} 关闭", icons.cross())
        }
    };
    match field {
        0 => match draft.format {
            OutputFormat::Mp3 => format!("MP3（源 MP3 原编码直出，其它源转码 {}）", draft.bitrate),
            OutputFormat::Flac => "FLAC（仅无损源可导出，有损源硬拦截）".into(),
            OutputFormat::Source => "源格式（保留源容器与编码，不转码）".into(),
        },
        1 => draft.quality_label(),
        2 => draft.channels_short().to_string(),
        3 => on_off(draft.embed_lyrics),
        4 => on_off(draft.write_lrc),
        5 => on_off(draft.embed_cover),
        6 => on_off(draft.save_cover),
        7 => on_off(draft.overwrite),
        8 => format!("{}（默认关：指定音质不自动降档）", on_off(draft.fallback)),
        9 => format!(
            "{}（开启时要求已知曲目时长且不自动降档）",
            on_off(draft.strict)
        ),
        10 => draft.bitrate.clone(),
        Modal::DIR_FIELD => draft.output_dir.display().to_string(),
        _ => String::new(),
    }
}

fn render_export_modal(f: &mut Frame<'_>, area: Rect, modal: &Modal, icons: Icons) {
    let Modal::ExportConfig {
        draft,
        cursor,
        edit_dir,
        dir_buf,
        dir_cursor,
        targets,
    } = modal
    else {
        return;
    };
    let cursor = *cursor;
    let edit_dir = *edit_dir;
    let dir_cursor = *dir_cursor;
    let target_count = targets.len();
    let rect = centered_rect(area, 90, 29);
    f.render_widget(Clear, rect);
    let b = block(
        format!(
            " {} 导出参数设置（将应用于 {} 首歌曲） ",
            icons.download(),
            target_count
        ),
        true,
    );
    let inner = b.inner(rect);
    f.render_widget(b, rect);
    if inner.height < 3 || inner.width < 10 {
        return;
    }

    // 当前高亮歌曲资源摘要
    let hint = targets
        .first()
        .map(|s| {
            let mut parts = Vec::new();
            for (label, q) in [
                ("FLAC", "flac"),
                ("Hi-Res", "high"),
                ("320", "320"),
                ("128", "128"),
            ] {
                if s.hash_for(q).is_some() {
                    parts.push(label);
                }
            }
            if parts.is_empty() {
                "高亮曲目搜索 hash：标准资源".to_string()
            } else {
                format!(
                    "高亮曲目已见资源 hash：{}（实际取链可能受账号权限影响）",
                    parts.join(" / ")
                )
            }
        })
        .unwrap_or_else(|| "批量导出时每首歌曲独立预检取链；失败曲目互不影响".to_string());

    f.render_widget(
        Paragraph::new(truncate_width(&hint, inner.width as usize))
            .style(Style::default().fg(muted())),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let fields_top = inner.y + 2;
    let footer_h = 3u16.min(inner.height.saturating_sub(2));
    let avail_rows =
        (inner.y + inner.height.saturating_sub(footer_h)).saturating_sub(fields_top) as usize;
    let field_count = Modal::EXPORT_FIELDS.len();
    let start = if cursor >= avail_rows && avail_rows > 0 {
        cursor + 1 - avail_rows
    } else {
        0
    };

    for slot in 0..avail_rows {
        let i = start + slot;
        if i >= field_count {
            break;
        }
        let selected = i == cursor;
        let label = Modal::EXPORT_FIELDS[i];
        let max_val_w = (inner.width as usize).saturating_sub(34).max(1);
        let val = if Modal::is_export_field_editable_dir(i) && edit_dir {
            visible_input_slice(dir_buf, dir_cursor, max_val_w).0
        } else {
            export_field_value(draft, i, icons)
        };
        let y = fields_top + slot as u16;
        let row_style = if selected {
            Style::default().fg(accent()).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Reset)
        };
        let hint_str = if Modal::is_export_field_editable_dir(i) {
            "Enter 或 i 编辑"
        } else {
            "←/→ Space"
        };
        let spans = vec![
            Span::styled(if selected { "> " } else { "  " }, row_style),
            Span::styled(pad_width(label, 15), row_style),
            Span::styled(" ", Style::default()),
            Span::styled(truncate_width(&val, max_val_w), row_style),
        ];
        let mut full = truncate_line(Line::from(spans), inner.width as usize);
        // 在右侧补齐按键提示（若空间足够）
        let cur_w = line_width(&full);
        let hw = UnicodeWidthStr::width(hint_str);
        if (inner.width as usize) > cur_w + hw + 4 {
            full.spans
                .push(Span::raw(" ".repeat(inner.width as usize - cur_w - hw)));
            full.spans
                .push(Span::styled(hint_str, Style::default().fg(border_dim())));
        }
        f.render_widget(Paragraph::new(full), Rect::new(inner.x, y, inner.width, 1));

        if selected && Modal::is_export_field_editable_dir(i) && edit_dir {
            let (_, cursor_col) = visible_input_slice(dir_buf, dir_cursor, max_val_w);
            let cx = inner.x + 2 + 15 + 1 + cursor_col as u16;
            let max_cx = inner.x + inner.width.saturating_sub(1);
            f.set_cursor_position((cx.min(max_cx), y));
        }
    }

    let foot_y = inner.y + inner.height.saturating_sub(footer_h);
    if foot_y + 1 < inner.y + inner.height {
        f.render_widget(
            Paragraph::new("─".repeat(inner.width as usize))
                .style(Style::default().fg(border_dim())),
            Rect::new(inner.x, foot_y, inner.width, 1),
        );
    }
    if foot_y + 2 < inner.y + inner.height {
        f.render_widget(
            Paragraph::new("↑↓/j/k 选字段 · ←/→/Space 改值 · Enter 开始下载 · Esc 取消")
                .style(Style::default().fg(accent()).add_modifier(Modifier::BOLD)),
            Rect::new(inner.x, foot_y + 1, inner.width, 1),
        );
    }
    if foot_y + 2 < inner.y + inner.height {
        let warn = if draft.format == OutputFormat::Flac {
            "提示：所选格式为 FLAC，若实测源编码有损将拒绝该曲目导出，不会用 MP3 冒充无损。"
        } else if matches!(draft.selection, crate::quality::QualitySelection::One(q) if q.expects_lossless_hint())
        {
            "提示：指定无损/高解析音质默认只尝试该音质，不会自动拿 128k 冒充。"
        } else {
            "提示：同名 LRC 默认开启；歌词匹配不到可靠版本时自动跳过歌词，不塞错词。"
        };
        f.render_widget(
            Paragraph::new(truncate_width(warn, inner.width as usize))
                .style(Style::default().fg(Color::Yellow)),
            Rect::new(inner.x, foot_y + 2, inner.width, 1),
        );
    }
}

fn render_login_modal(
    f: &mut Frame<'_>,
    area: Rect,
    matrix: &[Vec<bool>],
    status: &str,
    url: &str,
    icons: Icons,
) {
    let qr_cols = matrix.first().map(|r| r.len()).unwrap_or(0);
    let qr_rows = matrix.len().div_ceil(2);

    if matrix.is_empty() || qr_cols == 0 {
        let rect = centered_rect(area, 64, area.height.min(14));
        f.render_widget(Clear, rect);
        let b = block(format!(" {} 扫码登录 ", icons.key()), true);
        let inner = b.inner(rect);
        f.render_widget(b, rect);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!("{} 正在准备二维码…", icons.spinner(0)),
                Style::default().fg(accent()),
            )),
            Line::from(""),
            Line::from(Span::styled(
                format!(
                    "请使用当前平台对应官方 App 扫码（token 按平台隔离，互不通用）。\n{status}"
                ),
                Style::default().fg(Color::Gray),
            )),
        ];
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
        return;
    }

    // 左右并排所需内宽：1 左留白 + (qr_cols+2) 白底外框 + 2 间距 + >=26 右侧文字 + 右侧 1 余量
    let need_side_w = qr_cols + 34;
    let can_side = area.width as usize >= need_side_w + 2 && area.height as usize >= qr_rows + 3;
    let can_vert = area.width as usize >= qr_cols + 6 && area.height as usize >= qr_rows + 8;
    let qr_bg = Style::default().bg(Color::White).fg(Color::Black);

    if can_side {
        let rect = centered_rect(area, (qr_cols + 42) as u16, (qr_rows + 4) as u16);
        f.render_widget(Clear, rect);
        let b = block(
            format!(" {} 扫码登录（扫码前请确认官方 App） ", icons.key()),
            true,
        );
        let inner = b.inner(rect);
        f.render_widget(b, rect);
        let qr_w = (qr_cols + 2) as u16;
        let qr_h = (qr_rows + 2) as u16;
        let outer_x = inner.x + 1;
        let outer_y = inner.y + inner.height.saturating_sub(qr_h) / 2;
        f.render_widget(
            Block::default().style(qr_bg),
            Rect::new(outer_x, outer_y, qr_w, qr_h),
        );
        draw_qr_matrix(
            f,
            Rect::new(outer_x + 1, outer_y + 1, qr_cols as u16, qr_rows as u16),
            matrix,
        );
        let rx = outer_x + qr_w + 2;
        let rw = (inner.x + inner.width).saturating_sub(rx);
        render_login_side_text(
            f,
            Rect::new(rx, inner.y, rw.saturating_sub(1), inner.height),
            status,
            url,
            icons,
        );
    } else if can_vert {
        let rect = centered_rect(area, (qr_cols + 8).max(56) as u16, (qr_rows + 8) as u16);
        f.render_widget(Clear, rect);
        let b = block(format!(" {} 扫码登录 ", icons.key()), true);
        let inner = b.inner(rect);
        f.render_widget(b, rect);
        let qr_w = (qr_cols + 2) as u16;
        let qr_h = (qr_rows + 2) as u16;
        let outer_x = inner.x + (inner.width.saturating_sub(qr_w)) / 2;
        let outer_y = inner.y;
        f.render_widget(
            Block::default().style(qr_bg),
            Rect::new(outer_x, outer_y, qr_w, qr_h),
        );
        draw_qr_matrix(
            f,
            Rect::new(outer_x + 1, outer_y + 1, qr_cols as u16, qr_rows as u16),
            matrix,
        );
        let sy = outer_y + qr_h + 1;
        let used = sy.saturating_sub(inner.y) as usize;
        let sh = (inner.height as usize).saturating_sub(used) as u16;
        if sh > 0 {
            let text = format!(
                "{status}\n请使用当前平台官方 App 扫码，token 按平台隔离。\nr 刷新二维码 · Esc 关闭"
            );
            f.render_widget(
                Paragraph::new(text)
                    .wrap(Wrap { trim: true })
                    .style(Style::default().fg(Color::Yellow)),
                Rect::new(inner.x, sy, inner.width, sh.min(inner.height)),
            );
        }
    } else {
        // 空间不足以放下二维码像素：回退为清晰的操作提示与可复制的链接（单块段落，不叠画）
        let rect = centered_rect(area, 76, 16);
        f.render_widget(Clear, rect);
        let b = block(format!(" {} 扫码登录（窗口偏小） ", icons.key()), true);
        let inner = b.inner(rect);
        f.render_widget(b, rect);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let mut lines: Vec<Line> = vec![
            Line::from(Span::styled(
                "窗口太小无法完整显示二维码。",
                Style::default().fg(Color::Yellow),
            )),
            Line::from("请放大终端窗口，或按 Esc 关闭后运行：neiro login --qr-png qr.png"),
            Line::from(""),
            Line::from(Span::styled(
                "扫码链接（可手动复制）：",
                Style::default().fg(muted()),
            )),
        ];
        for part in chunk_str(url, inner.width as usize).into_iter().take(3) {
            lines.push(Line::from(Span::styled(
                part,
                Style::default().fg(accent()),
            )));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Esc 关闭 · r 重新生成",
            Style::default().fg(Color::Green),
        )));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}

fn draw_qr_matrix(f: &mut Frame<'_>, area: Rect, matrix: &[Vec<bool>]) {
    let cols = area.width as usize;
    for y in 0..area.height as usize {
        let top_idx = 2 * y;
        let bot_idx = 2 * y + 1;
        let mut spans = Vec::with_capacity(cols);
        for x in 0..cols {
            let top_dark = matrix
                .get(top_idx)
                .and_then(|r| r.get(x))
                .copied()
                .unwrap_or(false);
            let bot_dark = matrix
                .get(bot_idx)
                .and_then(|r| r.get(x))
                .copied()
                .unwrap_or(false);
            let fg = if top_dark { Color::Black } else { Color::White };
            let bg = if bot_dark { Color::Black } else { Color::White };
            spans.push(Span::styled("▀", Style::default().fg(fg).bg(bg)));
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(Color::White)),
            Rect::new(area.x, area.y + y as u16, area.width, 1),
        );
    }
}

fn render_login_side_text(f: &mut Frame<'_>, area: Rect, status: &str, url: &str, icons: Icons) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let max_w = area.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut push_text = |text: &str, style: Style| {
        for chunk in chunk_str(text, max_w) {
            lines.push(Line::from(Span::styled(chunk, style)));
        }
    };
    push_text(
        &format!("{} 使用官方 App 扫码", icons.user()),
        Style::default().fg(accent()).add_modifier(Modifier::BOLD),
    );
    push_text("", Style::default());
    push_text(status, Style::default().fg(Color::Yellow));
    push_text("", Style::default());
    push_text(
        "token 仅写入当前平台命名空间；标准版与概念版的凭证绝不混用。",
        Style::default().fg(muted()),
    );
    push_text("", Style::default());
    push_text("r 刷新二维码   Esc 关闭", Style::default().fg(Color::Green));
    if !url.is_empty() {
        push_text(url, Style::default().fg(border_dim()));
    }
    let limited: Vec<Line<'static>> = lines.into_iter().take(area.height as usize).collect();
    f.render_widget(Paragraph::new(limited), area);
}
