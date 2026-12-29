//! TUI 纯状态机与 `TestBackend` 无头渲染测试（多尺寸快照、图标模式、鼠标命中、弹窗草稿语义）。

mod common;

use common::sample_song;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use neiro::config::{AppConfig, NerdFontMode, OutputFormat};
use neiro::downloader::JobOverrides;
use neiro::model::{QualityAccess, ResolvedLyrics};
use neiro::platform::Platform;
use neiro::quality::Quality;
use neiro::tui::state::{
    App, AppCommand, ConfirmAction, DetailTab, DownloadTask, LyricPreview, Modal, QualityPreview,
    RgbPreview, TaskStatus, ViewMode, compute_regions, detail_tab_rects, song_key,
};
use neiro::tui::ui::render;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

fn code(k: KeyCode) -> KeyEvent {
    KeyEvent::new(k, KeyModifiers::NONE)
}

fn mouse_down(x: u16, y: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    }
}

fn qa(q: Quality, hash: &str) -> QualityAccess {
    let lossless = matches!(q, Quality::Flac | Quality::High | Quality::Super);
    QualityAccess {
        quality: q,
        exists: true,
        hash: hash.to_string(),
        alt_hash: None,
        extname: if lossless {
            "flac".into()
        } else {
            "mp3".into()
        },
        filesize: if lossless { 28_400_000 } else { 9_800_000 },
        bitrate: if lossless { 0 } else { 320_000 },
        level: q.privilege_levels().first().copied().unwrap_or(0),
        privilege: if lossless { 2 } else { 0 },
        status: 1,
        pay_type: 0,
        price: 0,
        fail_process: 0,
        need_vip_hint: lossless,
        require_vip_type: String::new(),
        size_text: if lossless {
            "28.4M".into()
        } else {
            "9.8M".into()
        },
        account_can_hint: None,
        note: if lossless {
            "预检需会员权益（以实测为准）".into()
        } else {
            "预检可直接获取（以实测为准）".into()
        },
    }
}

fn sample_songs() -> Vec<neiro::model::Song> {
    let s1 = sample_song(
        "晴天",
        "周杰伦",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "cccccccccccccccccccccccccccccccc",
        269_000,
    );
    let mut s2 = sample_song(
        "稻香",
        "周杰伦",
        "dddddddddddddddddddddddddddddddd",
        "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
        "",
        223_000,
    );
    s2.album_audio_id = 32_100_651;
    s2.mix_song_id = 32_100_651;
    let mut s3 = sample_song(
        "夜曲",
        "周杰伦",
        "ffffffffffffffffffffffffffffffff",
        "",
        "",
        226_000,
    );
    s3.album_audio_id = 32_100_652;
    s3.mix_song_id = 32_100_652;
    vec![s1, s2, s3]
}

fn app_with_songs(width: u16, height: u16, nerd: NerdFontMode) -> (App, Rect) {
    let mut cfg = AppConfig {
        platform: Platform::Lite,
        nerd_font: nerd,
        ..AppConfig::default()
    };
    cfg.output_dir = std::path::PathBuf::from("/tmp/neiro-music");
    let mut app = App::new(&cfg);
    let songs = sample_songs();
    app.search_input = "周杰伦 晴天".into();
    app.cursor = app.search_input.len();
    app.current_query = "周杰伦 晴天".into();
    app.songs = songs;
    app.status_message = "已加载 3 条搜索结果".into();

    let first = &app.songs[0];
    let key0 = song_key(first);
    app.quality_cache.insert(
        key0.clone(),
        QualityPreview::Ready(vec![
            qa(Quality::Flac, first.hash_for("flac").unwrap()),
            qa(Quality::K320, first.hash_for("320").unwrap()),
            qa(Quality::K128, first.hash_for("128").unwrap()),
        ]),
    );
    let lrc = "[ti:晴天]\n[ar:周杰伦]\n[00:00.00]故事的小黄花\n[00:02.50]从出生那年就飘着\n[00:06.00]童年的荡秋千\n"
        .to_string();
    app.lyric_cache.insert(
        key0.clone(),
        LyricPreview::Ready(ResolvedLyrics {
            plain_text: "故事的小黄花\n从出生那年就飘着".into(),
            lrc,
            raw_krc: None,
            matched_song: "晴天".into(),
            matched_singer: "周杰伦".into(),
            matched_duration_ms: 269_000,
            source_label: "hash".into(),
            score: 115.0,
        }),
    );
    let mut rgb = Vec::new();
    for y in 0..32u32 {
        for x in 0..32u32 {
            rgb.extend_from_slice(&[(x * 8) as u8, (y * 8) as u8, 128]);
        }
    }
    app.cover_cache.insert(
        key0,
        neiro::tui::state::CoverPreview::Ready(RgbPreview {
            cols: 32,
            rows: 32,
            orig_width: 500,
            orig_height: 500,
            rgb,
        }),
    );
    (app, Rect::new(0, 0, width, height))
}

fn render_buf(app: &App, w: u16, h: u16) -> Buffer {
    let backend = TestBackend::new(w, h);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| render(f, app)).unwrap();
    terminal.backend().buffer().clone()
}

fn buf_to_string(buf: &Buffer) -> String {
    use unicode_width::UnicodeWidthStr;
    let mut lines = Vec::new();
    for y in 0..buf.area.height {
        let mut line = String::new();
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf.cell((x, y)).unwrap().symbol();
            line.push_str(sym);
            // 跳过 CJK/emoji 等宽字符占用的后续续列单元格，避免把续列当成空格重复输出
            let w = UnicodeWidthStr::width(sym).max(1) as u16;
            x += w;
        }
        lines.push(line.trim_end().to_string());
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn is_private_use(c: char) -> bool {
    matches!(
        c as u32,
        0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD
    )
}

fn assert_no_private_use(buf: &Buffer, label: &str) {
    for cell in &buf.content {
        for ch in cell.symbol().chars() {
            assert!(
                !is_private_use(ch),
                "{label}: --nerd-font off 下出现私用区字符 U+{:04X}（{ch}）",
                ch as u32
            );
        }
    }
}

fn make_task(id: u64, status: TaskStatus, downloaded: u64, total: u64) -> DownloadTask {
    let mut song = sample_songs()[(id.saturating_sub(1) as usize) % 3].clone();
    song.title = format!("{}（第 {} 首）", song.title, id);
    DownloadTask {
        id,
        song,
        ov: JobOverrides::from_config(&AppConfig::default()),
        status,
        stage: match status {
            TaskStatus::Running => "下载音频".into(),
            TaskStatus::Queued => "排队等待并发额度".into(),
            TaskStatus::Done => "导出完成".into(),
            TaskStatus::Failed => "导出失败".into(),
            TaskStatus::Cancelling => "正在取消".into(),
            TaskStatus::Cancelled => "已取消".into(),
        },
        downloaded,
        total: Some(total),
        speed_bps: if status == TaskStatus::Running {
            786_432
        } else {
            0
        },
        quality_label: "FLAC 无损".into(),
        route: "direct".into(),
        output: if status == TaskStatus::Done {
            Some(std::path::PathBuf::from(format!(
                "/tmp/neiro-music/track-{id}.flac"
            )))
        } else {
            None
        },
        summary: if status == TaskStatus::Done {
            Some("FLAC 无损 / 900kbps · 原编码直出 · 标签✓ 歌词✓ 封面✓".into())
        } else {
            None
        },
        warnings: Vec::new(),
        error: if status == TaskStatus::Failed {
            Some("请求音质 flac 未能直接获取完整曲，已拒绝试听片段".into())
        } else {
            None
        },
        cancel: CancellationToken::new(),
    }
}

#[test]
fn snapshots_wide_medium_narrow_tiny_and_modals() {
    let (app, _) = app_with_songs(120, 32, NerdFontMode::On);
    let buf = render_buf(&app, 120, 32);
    let text = buf_to_string(&buf);
    assert!(text.contains("晴天") && text.contains("故事的小黄花"));
    insta::assert_snapshot!("tui_wide_lyrics_nerd", text);

    // 音质权益详情 tab
    let (mut app_q, _) = app_with_songs(120, 32, NerdFontMode::On);
    app_q.detail_tab = DetailTab::Quality;
    let quality_panel = buf_to_string(&render_buf(&app_q, 120, 32));
    for label in ["音质资源预检结果", "全景声", "母带", "超清"] {
        assert!(quality_panel.contains(label), "缺少音质项 {label}");
    }

    // 封面预览 tab（真彩半块像素，文本层有尺寸说明）
    let (mut app_c, _) = app_with_songs(120, 32, NerdFontMode::On);
    app_c.detail_tab = DetailTab::Cover;
    let cbuf = render_buf(&app_c, 120, 32);
    assert!(buf_to_string(&cbuf).contains("封面原图"));

    // NerdFont Off 文本快照 + 无私用区断言
    let (app_off, _) = app_with_songs(120, 32, NerdFontMode::Off);
    let obuf = render_buf(&app_off, 120, 32);
    assert_no_private_use(&obuf, "main nerd off");
    insta::assert_snapshot!("tui_wide_lyrics_nerd_off", buf_to_string(&obuf));

    // 队列多状态进度
    let (mut qapp, _) = app_with_songs(120, 34, NerdFontMode::On);
    qapp.view = ViewMode::Queue;
    qapp.queue = vec![
        make_task(1, TaskStatus::Running, 4_600_000, 10_000_000),
        make_task(2, TaskStatus::Queued, 0, 28_000_000),
        make_task(3, TaskStatus::Done, 28_000_000, 28_000_000),
        make_task(4, TaskStatus::Failed, 0, 20_000_000),
        make_task(5, TaskStatus::Cancelled, 1_000_000, 20_000_000),
    ];
    insta::assert_snapshot!(
        "tui_queue_multistatus",
        buf_to_string(&render_buf(&qapp, 120, 34))
    );

    // 导出弹窗（FLAC 草稿 + 多选 2 首）
    let (mut eapp, evp) = app_with_songs(120, 34, NerdFontMode::On);
    eapp.handle_key(key(' '), evp);
    eapp.handle_key(key(' '), evp);
    eapp.open_export_modal();
    if let Some(Modal::ExportConfig { draft, cursor, .. }) = eapp.modal.as_mut() {
        draft.format = OutputFormat::Flac;
        *cursor = 1;
    }
    let ebuf = render_buf(&eapp, 120, 34);
    let etext = buf_to_string(&ebuf);
    assert!(etext.contains("导出") && etext.contains("FLAC"));
    assert!(etext.contains("2 首歌曲") && etext.contains("导出格式"));

    // 帮助弹窗
    let (mut happ, hvp) = app_with_songs(120, 34, NerdFontMode::On);
    happ.handle_key(key('?'), hvp);
    insta::assert_snapshot!("tui_help_modal", buf_to_string(&render_buf(&happ, 120, 34)));

    // 扫码登录弹窗：真实二维码矩阵 + 显式黑白配色检查
    let (mut lapp, lvp) = app_with_songs(120, 34, NerdFontMode::On);
    lapp.handle_key(key('u'), lvp);
    let url =
        "https://h5.kugou.com/apps/loginQRCode/html/index.html?appid=3116&qrcode=test-key-123";
    if let Some(Modal::Login {
        url: u,
        matrix,
        status,
    }) = lapp.modal.as_mut()
    {
        *u = url.to_string();
        matrix.clear();
        matrix.extend(neiro::qr::qr_matrix(url, 2).unwrap());
        *status = "等待扫码… 请使用「酷狗概念版 App」扫码".to_string();
    }
    lapp.login_busy = true;
    let lbuf = render_buf(&lapp, 120, 34);
    let mut half_blocks = 0usize;
    for cell in &lbuf.content {
        if cell.symbol() == "▀" {
            half_blocks += 1;
            assert!(
                matches!(cell.fg, Color::Black | Color::White)
                    && matches!(cell.bg, Color::Black | Color::White),
                "二维码半块必须使用显式黑白前景/背景色，实际 {:?}/{:?}",
                cell.fg,
                cell.bg
            );
        }
    }
    assert!(half_blocks > 200, "二维码弹窗应渲染大量半块像素");
    insta::assert_snapshot!("tui_login_qr_modal", buf_to_string(&lbuf));

    // 确认弹窗
    let (mut capp, _) = app_with_songs(120, 34, NerdFontMode::On);
    capp.modal = Some(Modal::Confirm {
        action: ConfirmAction::Quit,
        title: "仍有下载任务正在进行".into(),
        detail: "当前有 2 个活动任务。确认退出将取消全部未完成任务并清理临时文件。".into(),
    });
    insta::assert_snapshot!(
        "tui_confirm_modal",
        buf_to_string(&render_buf(&capp, 120, 34))
    );

    // 中宽精简双栏（85×24，隐藏专辑列）
    let (mapp, _) = app_with_songs(85, 24, NerdFontMode::On);
    let mbuf = render_buf(&mapp, 85, 24);
    let mtext = buf_to_string(&mbuf);
    assert!(mtext.contains("晴天"));
    insta::assert_snapshot!("tui_medium_85x24", mtext);

    // 窄屏（60×20）：列表整屏与 Tab 详情整屏
    let (mut napp, nvp) = app_with_songs(60, 20, NerdFontMode::On);
    let nlist = render_buf(&napp, 60, 20);
    assert!(buf_to_string(&nlist).contains("晴天"));
    napp.handle_key(code(KeyCode::Tab), nvp);
    assert!(napp.narrow_show_detail);
    let ndetail = render_buf(&napp, 60, 20);
    assert!(buf_to_string(&ndetail).contains("故事的小黄花"));
    insta::assert_snapshot!("tui_narrow_60x20_list", buf_to_string(&nlist));
    insta::assert_snapshot!("tui_narrow_60x20_detail", buf_to_string(&ndetail));

    // 极小窗口（30×8 与 20×6）：只显示放大提示，绝不 panic
    for (w, h) in [(30, 8), (20, 6), (40, 9)] {
        let (a, _) = app_with_songs(w, h, NerdFontMode::Off);
        let b = render_buf(&a, w, h);
        assert_no_private_use(&b, "tiny");
        let t = buf_to_string(&b);
        assert!(
            t.contains("窗口尺寸过小") || w == 20,
            "极小窗口应有提示：{t}"
        );
    }
}

#[test]
fn nerd_font_off_has_no_private_use_in_any_modal_or_queue() {
    let (mut app, vp) = app_with_songs(120, 34, NerdFontMode::Off);
    app.view = ViewMode::Queue;
    app.queue = vec![
        make_task(1, TaskStatus::Running, 4_600_000, 10_000_000),
        make_task(2, TaskStatus::Done, 28_000_000, 28_000_000),
        make_task(3, TaskStatus::Failed, 0, 20_000_000),
    ];
    assert_no_private_use(&render_buf(&app, 120, 34), "queue off");
    app.view = ViewMode::Search;

    for modal in [
        Modal::Help,
        Modal::Confirm {
            action: ConfirmAction::Quit,
            title: "确认退出".into(),
            detail: "有活动任务".into(),
        },
        Modal::Notice {
            title: "提示".into(),
            message: "测试通知内容".into(),
        },
    ] {
        app.modal = Some(modal);
        assert_no_private_use(&render_buf(&app, 120, 34), "modal off");
    }
    app.modal = None;
    app.handle_key(key('u'), vp);
    if let Some(Modal::Login { matrix, .. }) = app.modal.as_mut() {
        *matrix = neiro::qr::qr_matrix("https://example.com/qr", 2).unwrap();
    }
    assert_no_private_use(&render_buf(&app, 120, 34), "login off");

    // Nerd On 主界面确实包含私用区图标（证明两种模式有真实差异）
    let (app_on, _) = app_with_songs(120, 32, NerdFontMode::On);
    assert!(
        render_buf(&app_on, 120, 32)
            .content
            .iter()
            .any(|c| c.symbol().chars().any(is_private_use)),
        "默认 Nerd Font 开启时应使用私用区图标"
    );
}

#[test]
fn esc_priority_chain_never_quits_app() {
    let (mut app, vp) = app_with_songs(120, 32, NerdFontMode::On);
    app.open_export_modal();
    assert!(app.modal.is_some());
    app.handle_key(code(KeyCode::Esc), vp);
    assert!(app.modal.is_none() && !app.should_quit);

    app.handle_key(key('/'), vp);
    assert!(app.input_mode);
    app.handle_paste("周杰伦 晴天");
    app.handle_key(code(KeyCode::Esc), vp);
    assert!(!app.input_mode && !app.should_quit);

    // 多选 + 焦点在 Detail
    app.handle_key(key(' '), vp);
    assert_eq!(app.selected_keys.len(), 1);
    app.focus = neiro::tui::state::FocusPane::Detail;
    app.handle_key(code(KeyCode::Esc), vp);
    assert!(
        app.selected_keys.is_empty()
            && app.focus == neiro::tui::state::FocusPane::Detail
            && !app.should_quit
    );
    app.handle_key(code(KeyCode::Esc), vp);
    assert_eq!(app.focus, neiro::tui::state::FocusPane::List);
    app.handle_key(code(KeyCode::Esc), vp);
    assert!(!app.should_quit, "无弹窗/输入态时 Esc 也不得直接退出 TUI");
}

#[test]
fn export_modal_draft_discard_vs_commit_and_dir_edit() {
    let (mut app, vp) = app_with_songs(120, 32, NerdFontMode::On);
    app.handle_key(key(' '), vp); // 选中第 1 首并下移到第 2 首
    app.handle_key(key(' '), vp); // 选中第 2 首并下移到第 3 首
    let orig_format = app.settings.format;

    // Esc 丢弃草稿：修改格式后 Esc，不污染 app.settings
    app.open_export_modal();
    app.handle_key(code(KeyCode::Right), vp);
    app.handle_key(code(KeyCode::Esc), vp);
    assert_eq!(app.settings.format, orig_format);
    assert!(app.modal.is_none());

    // 目录行内编辑：EditDir 内 Esc 只退出目录编辑而不关闭弹窗，Enter 提交 `~` 展开
    app.open_export_modal();
    for _ in 0..30 {
        let on_dir = matches!(
            &app.modal,
            Some(Modal::ExportConfig { cursor, .. }) if Modal::is_export_field_editable_dir(*cursor)
        );
        if on_dir {
            break;
        }
        app.handle_key(code(KeyCode::Down), vp);
    }
    app.handle_key(code(KeyCode::Enter), vp);
    match app.modal {
        Some(Modal::ExportConfig { edit_dir, .. }) => assert!(edit_dir),
        _ => panic!("应进入输出目录编辑"),
    }
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), vp);
    app.handle_paste("/should/not/apply");
    app.handle_key(code(KeyCode::Esc), vp);
    assert!(
        matches!(app.modal, Some(Modal::ExportConfig { .. })),
        "目录编辑 Esc 不应关掉整个弹窗"
    );
    let after_cancel = match &app.modal {
        Some(Modal::ExportConfig { draft, .. }) => draft.output_dir.clone(),
        _ => unreachable!(),
    };
    assert_ne!(after_cancel, std::path::PathBuf::from("/should/not/apply"));

    app.handle_key(code(KeyCode::Enter), vp);
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), vp);
    app.handle_paste("~/music-test");
    app.handle_key(code(KeyCode::Enter), vp);
    app.handle_key(code(KeyCode::Up), vp);
    let cmds = app.handle_key(code(KeyCode::Enter), vp);
    assert_eq!(
        app.settings.format, orig_format,
        "取消目录草稿不应改掉原格式"
    );
    assert_eq!(
        app.settings.output_dir.file_name().and_then(|s| s.to_str()),
        Some("music-test"),
        "目录 Enter 应落盘并支持 ~ 展开"
    );
    assert!(app.modal.is_none());
    let enq = cmds.iter().find_map(|c| match c {
        AppCommand::Enqueue { songs, .. } => Some(songs.len()),
        _ => None,
    });
    assert_eq!(enq, Some(2), "多选 2 首后弹窗确认应为整批 2 首发出 Enqueue");

    // 切换格式并提交：Enter 落盘 FLAC 并发出批量入队
    let (mut app2, vp2) = app_with_songs(120, 32, NerdFontMode::On);
    app2.handle_key(key(' '), vp2);
    app2.handle_key(key('d'), vp2);
    // d 直接入队不会自动切弹窗，检查 settings
    app2.open_export_modal();
    app2.handle_key(code(KeyCode::Right), vp2); // Mp3 -> Flac
    assert_eq!(
        app2.settings.format,
        OutputFormat::Mp3,
        "未按 Enter 前只改草稿"
    );
    let cmds2 = app2.handle_key(code(KeyCode::Enter), vp2);
    assert_eq!(app2.settings.format, OutputFormat::Flac);
    assert!(cmds2.iter().any(|c| matches!(
        c,
        AppCommand::Enqueue { overrides, .. } if overrides.format == OutputFormat::Flac
    )));
}

#[test]
fn multi_select_direct_enqueue_and_queue_task_state() {
    let (mut app, vp) = app_with_songs(120, 32, NerdFontMode::On);
    app.handle_key(key(' '), vp);
    app.handle_key(key(' '), vp);
    assert_eq!(app.selected_keys.len(), 2);
    let cmds = app.handle_key(key('d'), vp);
    let (songs, ov) = cmds
        .iter()
        .find_map(|c| match c {
            AppCommand::Enqueue { songs, overrides } => Some((songs.clone(), overrides.clone())),
            _ => None,
        })
        .expect("d 应发出 Enqueue 命令");
    assert_eq!(songs.len(), 2);
    assert!(app.modal.is_none());

    let ids = app.enqueue_songs(songs, &ov);
    assert_eq!(ids.len(), 2);
    assert_eq!(app.active_task_count(), 2);
    let first_id = ids[0];
    assert!(app.cancel_task_by_id(first_id));
    assert_eq!(app.active_task_count(), 2);
    assert_eq!(app.queue[0].status, TaskStatus::Cancelling);
    assert!(!app.cancel_task_by_id(first_id));
    app.apply_event(neiro::tui::AppEvent::DownloadFinished {
        task_id: first_id,
        result: Err("已取消".into()),
        cancelled: true,
    });
    assert_eq!(app.active_task_count(), 1);
    assert!(
        app.cancel_task_by_id(first_id),
        "已取消任务第二次按 x 应将它从列表移除并返回 true"
    );
    assert_eq!(app.queue.len(), 1);
    assert!(!app.cancel_task_by_id(first_id), "已不存在的 id 返回 false");
    app.cancel_all_tasks();
    assert_eq!(app.queue[0].status, TaskStatus::Cancelling);
}

#[test]
fn mouse_click_hits_search_list_rows_and_detail_tabs_and_scroll() {
    let (mut app, vp) = app_with_songs(120, 32, NerdFontMode::On);
    app.songs = sample_songs();
    let regs = compute_regions(vp, ViewMode::Search, false).unwrap();

    // m 切换鼠标捕获并发出 SetMouseCapture 命令
    let cmds = app.handle_key(key('m'), vp);
    assert!(app.mouse_capture);
    assert!(
        cmds.iter()
            .any(|c| matches!(c, AppCommand::SetMouseCapture(true)))
    );

    // 点击搜索框进入输入态
    let sb = regs.search_box.unwrap();
    app.handle_mouse(mouse_down(sb.x + 2, sb.y + 1), vp);
    assert!(app.input_mode);

    // 点击列表第 2 行（数据行从 list.y + 2 开始）选中 index=1
    let list = regs.list.unwrap();
    app.handle_mouse(mouse_down(list.x + 3, list.y + 2 + 1), vp);
    assert!(!app.input_mode);
    assert_eq!(app.selected, 1);

    // 再次点击同一行 -> 打开导出弹窗
    app.handle_mouse(mouse_down(list.x + 3, list.y + 2 + 1), vp);
    assert!(matches!(app.modal, Some(Modal::ExportConfig { .. })));

    // 弹窗开启时鼠标事件不穿透背景
    app.handle_mouse(mouse_down(list.x + 3, list.y + 2 + 3), vp);
    assert_eq!(app.selected, 1);
    app.handle_key(code(KeyCode::Esc), vp);

    // 点击详情标签栏：用 detail_tab_rects 精确命中 Quality tab
    let det = regs.detail.unwrap();
    let tab_area = Rect::new(det.x + 1, det.y + 1, det.width - 2, 1);
    let rects = detail_tab_rects(tab_area);
    let qrect = rects[1]; // 音质权益
    app.handle_mouse(mouse_down(qrect.x + qrect.width / 2, qrect.y), vp);
    assert_eq!(app.detail_tab, DetailTab::Quality);
    assert_eq!(app.focus, neiro::tui::state::FocusPane::Detail);

    // 滚轮滚动列表移动选中项
    app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: list.x + 4,
            row: list.y + 5,
            modifiers: KeyModifiers::NONE,
        },
        vp,
    );
    assert_eq!(app.selected, 3.min(app.songs.len() - 1));
}

#[test]
fn preview_debounce_and_epoch_stale_responses_ignored() {
    let (mut app, _vp) = app_with_songs(120, 32, NerdFontMode::On);
    app.quality_cache.clear();
    app.lyric_cache.clear();
    app.cover_cache.clear();
    let key0 = app.current_song_key().unwrap();
    app.selection_changed_at = Instant::now() - std::time::Duration::from_millis(400);
    let cmd = app.poll_preview_debounce(Instant::now());
    assert!(
        matches!(cmd, Some(AppCommand::LoadPreview { .. })),
        "防抖 250ms 后应触发预览拉取"
    );
    assert!(app.preview_inflight.contains(&key0));

    // 过期 epoch 事件应被忽略，不覆盖缓存
    let wrong_epoch = app
        .preview_epochs
        .get(&key0)
        .copied()
        .unwrap_or(0)
        .wrapping_add(99);
    app.apply_event(neiro::tui::AppEvent::PrivilegeLoaded {
        key: key0.clone(),
        epoch: wrong_epoch,
        result: Err("过期响应不应生效".into()),
    });
    assert!(matches!(
        app.quality_cache.get(&key0),
        Some(QualityPreview::Loading) | None
    ));
}

#[test]
fn cover_tab_fits_standard_and_narrow_viewports() {
    for (w, h, narrow_detail) in [
        (80u16, 24u16, false),
        (80, 25, false),
        (80, 26, false),
        (120, 32, false),
        (60, 20, true),
    ] {
        let (mut app, _) = app_with_songs(w, h, NerdFontMode::Off);
        app.detail_tab = DetailTab::Cover;
        app.narrow_show_detail = narrow_detail;
        let buf = render_buf(&app, w, h);
        let text = buf_to_string(&buf);
        assert!(text.contains("▀"), "{w}x{h} 应绘制封面半块像素：\n{text}");
        assert!(
            text.contains("封面原图 500×500"),
            "{w}x{h} 应显示封面原图尺寸说明：\n{text}"
        );
        assert!(
            !text.contains("封面预览超出当前面板尺寸"),
            "{w}x{h} 不应拒画缩略封面：\n{text}"
        );
        assert_no_private_use(&buf, "cover");
    }
}

#[test]
fn mouse_wheel_over_detail_scrolls_detail_not_list_when_focus_in_list() {
    let (mut app, vp) = app_with_songs(120, 20, NerdFontMode::On);
    app.focus = neiro::tui::state::FocusPane::List;
    app.selected = 0;
    app.detail_tab = DetailTab::Info;
    let regs = compute_regions(vp, ViewMode::Search, false).unwrap();
    let det = regs.detail.unwrap();
    let list = regs.list.unwrap();

    app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: det.x + 4,
            row: det.y + 6,
            modifiers: KeyModifiers::NONE,
        },
        vp,
    );
    assert_eq!(app.selected, 0, "悬停在详情区滚轮不应移动左侧列表选中项");
    assert_eq!(app.detail_scroll, 3, "悬停在详情区滚轮应滚动详情内容");

    app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: det.x + 4,
            row: det.y + 6,
            modifiers: KeyModifiers::NONE,
        },
        vp,
    );
    assert_eq!(app.selected, 0);
    assert_eq!(app.detail_scroll, 0);

    app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: list.x + 4,
            row: list.y + 5,
            modifiers: KeyModifiers::NONE,
        },
        vp,
    );
    assert_eq!(
        app.selected,
        3.min(app.songs.len() - 1),
        "列表区滚轮仍应移动列表选中项"
    );
}

#[test]
fn export_dir_edit_renders_slice_around_cursor() {
    let (mut app, vp) = app_with_songs(120, 34, NerdFontMode::On);
    app.open_export_modal();
    for _ in 0..30 {
        let on_dir = matches!(
            &app.modal,
            Some(Modal::ExportConfig { cursor, .. }) if Modal::is_export_field_editable_dir(*cursor)
        );
        if on_dir {
            break;
        }
        app.handle_key(code(KeyCode::Down), vp);
    }
    app.handle_key(code(KeyCode::Enter), vp);
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), vp);
    let long_dir = format!("0123456789{}TAILMARK", "a".repeat(60));
    app.handle_paste(&long_dir);
    app.handle_key(code(KeyCode::End), vp);

    let buf = render_buf(&app, 120, 34);
    let text = buf_to_string(&buf);
    let row = text
        .lines()
        .find(|l| l.contains("输出目录"))
        .expect("应渲染输出目录行");
    assert!(
        row.contains("TAILMARK"),
        "目录行应显示光标附近的文本切片：{row}"
    );
}
