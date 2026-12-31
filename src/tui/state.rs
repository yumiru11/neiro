//! TUI 纯状态机：视图、列表高亮与多选、搜索输入编辑、弹窗、导出参数与按键映射。
//!
//! 本模块不发起任何网络请求、不触碰终端；所有副作用通过返回 [`AppCommand`] 交给上层运行时执行，
//! 因而可以直接用单元测试与 `TestBackend` 进行确定性测试。

use crate::config::{AppConfig, ChannelMode, NerdFontMode, OutputFormat};
use crate::downloader::JobOverrides;
use crate::model::{QualityAccess, ResolvedLyrics, Song};
use crate::platform::Platform;
use crate::quality::{Quality, QualitySelection};
use crate::{t, t_static, tf};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use unicode_width::UnicodeWidthStr;

pub fn song_key(song: &Song) -> String {
    if !song.hash.trim().is_empty() {
        format!(
            "{}:{}:{}",
            song.hash.trim().to_ascii_lowercase(),
            song.album_id,
            song.album_audio_id
        )
    } else {
        format!(
            "mix:{}:album_audio:{}",
            song.mix_song_id, song.album_audio_id
        )
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Search,
    Queue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailTab {
    Lyrics,
    Quality,
    Cover,
    Info,
}

impl DetailTab {
    pub const ALL: [Self; 4] = [Self::Lyrics, Self::Quality, Self::Cover, Self::Info];

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Lyrics => t_static!("tui.tab.lyrics"),
            Self::Quality => t_static!("tui.tab.quality"),
            Self::Cover => t_static!("tui.tab.cover"),
            Self::Info => t_static!("tui.tab.info"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Queued,
    Running,
    Cancelling,
    Done,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => t_static!("tui.task.queued"),
            Self::Running => t_static!("tui.task.running"),
            Self::Cancelling => t_static!("tui.task.cancelling"),
            Self::Done => t_static!("tui.task.done"),
            Self::Failed => t_static!("tui.task.failed"),
            Self::Cancelled => t_static!("tui.task.cancelled"),
        }
    }

    pub const fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Cancelling)
    }
}

#[derive(Debug, Clone)]
pub struct DownloadTask {
    pub id: u64,
    pub song: Song,
    pub ov: JobOverrides,
    pub status: TaskStatus,
    pub stage: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed_bps: u64,
    pub quality_label: String,
    pub route: String,
    pub output: Option<PathBuf>,
    pub summary: Option<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub cancel: CancellationToken,
}

impl DownloadTask {
    pub fn progress_ratio(&self) -> Option<f64> {
        self.total
            .filter(|t| *t > 0)
            .map(|t| (self.downloaded as f64 / t as f64).min(1.0))
    }
}

#[derive(Debug, Clone)]
pub struct ExportSettings {
    pub format: OutputFormat,
    pub selection: QualitySelection,
    pub channels: ChannelMode,
    pub embed_lyrics: bool,
    pub write_lrc: bool,
    pub embed_cover: bool,
    pub save_cover: bool,
    pub overwrite: bool,
    pub fallback: bool,
    pub strict: bool,
    pub output_dir: PathBuf,
    pub bitrate: String,
}

impl ExportSettings {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            format: cfg.format,
            selection: cfg.quality.parse().unwrap_or(QualitySelection::Best),
            channels: cfg.channels,
            embed_lyrics: cfg.embed_lyrics,
            write_lrc: cfg.write_lrc,
            embed_cover: cfg.embed_cover,
            save_cover: cfg.save_cover,
            overwrite: cfg.overwrite,
            fallback: cfg.fallback,
            strict: cfg.strict,
            output_dir: cfg.output_dir.clone(),
            bitrate: cfg.bitrate.clone(),
        }
    }

    pub fn to_overrides(&self, cfg: &AppConfig) -> JobOverrides {
        let mut ov = JobOverrides::from_config(cfg);
        ov.selection = self.selection;
        ov.format = self.format;
        ov.channels = self.channels;
        ov.bitrate = self.bitrate.clone();
        ov.embed_lyrics = self.embed_lyrics;
        ov.write_lrc = self.write_lrc;
        ov.embed_cover = self.embed_cover;
        ov.save_cover = self.save_cover;
        ov.overwrite = self.overwrite;
        ov.fallback = self.fallback;
        ov.strict = self.strict;
        ov.output_dir = self.output_dir.clone();
        ov
    }

    pub fn quality_label(&self) -> String {
        match self.selection {
            QualitySelection::Best => t!("tui.quality.auto_best"),
            QualitySelection::One(q) => q.label().to_string(),
        }
    }

    pub fn quality_short(&self) -> String {
        match self.selection {
            QualitySelection::Best => "best".to_string(),
            QualitySelection::One(q) => q.short_label().to_string(),
        }
    }

    pub fn format_short(&self) -> &'static str {
        match self.format {
            OutputFormat::Mp3 => "MP3",
            OutputFormat::Flac => "FLAC",
            OutputFormat::Source => t_static!("tui.format.source"),
        }
    }

    pub fn channels_short(&self) -> &'static str {
        match self.channels {
            ChannelMode::Source => t_static!("tui.channels.source"),
            ChannelMode::Stereo => t_static!("tui.channels.stereo"),
        }
    }

    pub fn cycle_quality(&mut self, forward: bool) {
        let count = Quality::ALL.len() + 1;
        let index = match self.selection {
            QualitySelection::Best => 0,
            QualitySelection::One(quality) => {
                Quality::ALL.iter().position(|q| *q == quality).unwrap_or(0) + 1
            }
        };
        let next = (index + if forward { 1 } else { count - 1 }) % count;
        self.selection = if next == 0 {
            QualitySelection::Best
        } else {
            QualitySelection::One(Quality::ALL[next - 1])
        };
    }
}

#[derive(Debug, Clone)]
pub enum QualityPreview {
    Loading,
    Ready(Vec<QualityAccess>),
    Error(String),
}

#[derive(Debug, Clone)]
pub enum LyricPreview {
    Loading,
    Ready(ResolvedLyrics),
    NotFound(String),
    Error(String),
}

/// 封面像素预览（RGB888，高度为像素行数，渲染时每两行像素合成一个 `▀` 半块单元格）。
#[derive(Debug, Clone)]
pub struct RgbPreview {
    pub cols: u16,
    pub rows: u16,
    pub orig_width: u32,
    pub orig_height: u32,
    pub rgb: Vec<u8>,
}

impl RgbPreview {
    pub fn pixel(&self, x: u16, y: u16) -> Option<[u8; 3]> {
        if x >= self.cols || y >= self.rows {
            return None;
        }
        let idx = (y as usize * self.cols as usize + x as usize) * 3;
        self.rgb.get(idx..idx + 3).map(|s| [s[0], s[1], s[2]])
    }
}

#[derive(Debug, Clone)]
pub enum CoverPreview {
    Loading,
    Ready(RgbPreview),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAction {
    Quit,
    Logout,
    CancelAll,
}

#[derive(Debug, Clone)]
pub enum Modal {
    Help,
    ExportConfig {
        draft: ExportSettings,
        cursor: usize,
        edit_dir: bool,
        dir_buf: String,
        dir_cursor: usize,
        targets: Vec<Song>,
    },
    Login {
        url: String,
        matrix: Vec<Vec<bool>>,
        status: String,
    },
    Confirm {
        action: ConfirmAction,
        title: String,
        detail: String,
    },
    Notice {
        title: String,
        message: String,
    },
}

pub const SEARCH_PAGE_SIZE: u32 = 30;

impl Modal {
    pub fn export_fields() -> [&'static str; 12] {
        [
            t_static!("tui.export_field.format"),
            t_static!("tui.export_field.quality"),
            t_static!("tui.export_field.channels"),
            t_static!("tui.export_field.embed_lyrics"),
            t_static!("tui.export_field.write_lrc"),
            t_static!("tui.export_field.embed_cover"),
            t_static!("tui.export_field.save_cover"),
            t_static!("tui.export_field.overwrite"),
            t_static!("tui.export_field.fallback"),
            t_static!("tui.export_field.strict"),
            t_static!("tui.export_field.bitrate"),
            t_static!("tui.export_field.output_dir"),
        ]
    }

    pub const DIR_FIELD: usize = 11;

    pub const fn is_export_field_editable_dir(field: usize) -> bool {
        field == Self::DIR_FIELD
    }
}

#[derive(Debug, Clone)]
pub enum AppCommand {
    Search {
        id: u64,
        query: String,
        page: u32,
    },
    LoadPreview {
        key: String,
        song: Song,
        epoch: u64,
    },
    Enqueue {
        songs: Vec<Song>,
        overrides: JobOverrides,
    },
    StartLogin {
        id: u64,
    },
    Logout {
        id: u64,
    },
    RefreshAccount {
        after_login: bool,
    },
    SetMouseCapture(bool),
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    SearchResult {
        id: u64,
        query: String,
        page: u32,
        result: Result<Vec<Song>, String>,
    },
    PrivilegeLoaded {
        key: String,
        epoch: u64,
        result: Result<Vec<QualityAccess>, String>,
    },
    LyricsLoaded {
        key: String,
        epoch: u64,
        result: Result<Option<ResolvedLyrics>, String>,
    },
    CoverLoaded {
        key: String,
        epoch: u64,
        result: Result<RgbPreview, String>,
    },
    AccountLoaded {
        id: u64,
        after_login: bool,
        result: Result<(bool, u64, crate::model::AccountVipStatus), String>,
    },
    QrEvent {
        id: u64,
        event: crate::api::QrEvent,
    },
    LogoutFinished {
        id: u64,
        result: Result<(), String>,
    },
    LoginFinished {
        id: u64,
        result: Result<crate::session::PlatformSession, String>,
        cancelled: bool,
    },
    DownloadProgress {
        task_id: u64,
        event: crate::downloader::DownloadEvent,
    },
    DownloadFinished {
        task_id: u64,
        result: Result<crate::model::ExportOutcome, String>,
        cancelled: bool,
    },
}

/// 纯几何布局区域，同时供渲染与鼠标命中测试使用。
#[derive(Debug, Clone, Copy)]
pub struct UiRegions {
    pub header: Rect,
    pub search_box: Option<Rect>,
    pub list: Option<Rect>,
    pub detail: Option<Rect>,
    pub export_bar: Rect,
    pub status_bar: Rect,
    pub body: Rect,
}

pub fn is_tiny_area(area: Rect) -> bool {
    area.width < 40 || area.height < 10
}

pub fn compute_regions(area: Rect, view: ViewMode, narrow_show_detail: bool) -> Option<UiRegions> {
    if is_tiny_area(area) {
        return None;
    }
    let header_h = if area.height >= 16 { 3 } else { 1 };
    // 带边框导出栏至少需要 3 行（上下边框各 1 行 + 内容 1 行），否则退化为 1 行无边框紧凑栏
    let export_h = if area.height >= 14 { 3 } else { 1 };
    let chunks = ratatui::layout::Layout::default()
        .direction(ratatui::layout::Direction::Vertical)
        .constraints([
            ratatui::layout::Constraint::Length(header_h),
            ratatui::layout::Constraint::Min(1),
            ratatui::layout::Constraint::Length(export_h),
            ratatui::layout::Constraint::Length(1),
        ])
        .split(area);
    let header = chunks[0];
    let body = chunks[1];
    let export_bar = chunks[2];
    let status_bar = chunks[3];

    if body.width >= 80 {
        let left_pct = if body.width >= 110 { 55 } else { 56 };
        let cols = ratatui::layout::Layout::default()
            .direction(ratatui::layout::Direction::Horizontal)
            .constraints([
                ratatui::layout::Constraint::Percentage(left_pct),
                ratatui::layout::Constraint::Percentage(100 - left_pct),
            ])
            .split(body);
        let left = cols[0];
        if view == ViewMode::Search {
            let v = ratatui::layout::Layout::default()
                .direction(ratatui::layout::Direction::Vertical)
                .constraints([
                    ratatui::layout::Constraint::Length(3),
                    ratatui::layout::Constraint::Min(1),
                ])
                .split(left);
            Some(UiRegions {
                header,
                search_box: Some(v[0]),
                list: Some(v[1]),
                detail: Some(cols[1]),
                export_bar,
                status_bar,
                body,
            })
        } else {
            Some(UiRegions {
                header,
                search_box: None,
                list: Some(left),
                detail: Some(cols[1]),
                export_bar,
                status_bar,
                body,
            })
        }
    } else if narrow_show_detail {
        Some(UiRegions {
            header,
            search_box: None,
            list: None,
            detail: Some(body),
            export_bar,
            status_bar,
            body,
        })
    } else if view == ViewMode::Search {
        let v = ratatui::layout::Layout::default()
            .direction(ratatui::layout::Direction::Vertical)
            .constraints([
                ratatui::layout::Constraint::Length(3),
                ratatui::layout::Constraint::Min(1),
            ])
            .split(body);
        Some(UiRegions {
            header,
            search_box: Some(v[0]),
            list: Some(v[1]),
            detail: None,
            export_bar,
            status_bar,
            body,
        })
    } else {
        Some(UiRegions {
            header,
            search_box: None,
            list: Some(body),
            detail: None,
            export_bar,
            status_bar,
            body,
        })
    }
}

#[derive(Debug)]
pub struct App {
    pub platform: Platform,
    pub nerd_font: NerdFontMode,
    pub base_cfg: AppConfig,
    pub view: ViewMode,
    pub focus: FocusPane,
    pub detail_tab: DetailTab,
    pub narrow_show_detail: bool,
    pub input_mode: bool,
    pub search_input: String,
    /// 搜索框光标（UTF-8 字节位置，始终落在字符边界）。
    pub cursor: usize,
    pub search_generation: u64,
    pub current_query: String,
    pub page: u32,
    pub songs: Vec<Song>,
    pub selected: usize,
    pub list_scroll: usize,
    pub selected_keys: BTreeSet<String>,
    pub searching: bool,
    pub search_error: Option<String>,

    pub queue: Vec<DownloadTask>,
    pub queue_selected: usize,
    next_task_id: u64,

    pub settings: ExportSettings,
    pub modal: Option<Modal>,

    pub logged_in: bool,
    pub userid: u64,
    pub vip_label: String,
    pub account_loading: bool,
    pub login_busy: bool,
    login_generation: u64,
    pub(crate) account_generation: u64,
    logout_busy: bool,

    pub quality_cache: HashMap<String, QualityPreview>,
    pub lyric_cache: HashMap<String, LyricPreview>,
    pub cover_cache: HashMap<String, CoverPreview>,
    pub preview_epochs: HashMap<String, u64>,
    preview_generation: u64,
    pub preview_inflight: HashSet<String>,
    pub detail_scroll: usize,
    pub selection_changed_at: Instant,
    pub last_preview_key: Option<String>,

    pub mouse_capture: bool,
    pub status_message: String,
    pub spinner_tick: usize,
    pub should_quit: bool,
}

impl App {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            platform: cfg.platform,
            nerd_font: cfg.nerd_font,
            base_cfg: cfg.clone(),
            view: ViewMode::Search,
            focus: FocusPane::List,
            detail_tab: DetailTab::Lyrics,
            narrow_show_detail: false,
            input_mode: false,
            search_input: String::new(),
            cursor: 0,
            search_generation: 0,
            current_query: String::new(),
            page: 1,
            songs: Vec::new(),
            selected: 0,
            list_scroll: 0,
            selected_keys: BTreeSet::new(),
            searching: false,
            search_error: None,
            queue: Vec::new(),
            queue_selected: 0,
            next_task_id: 1,
            settings: ExportSettings::from_config(cfg),
            modal: None,
            logged_in: false,
            userid: 0,
            vip_label: t!("tui.login.not_logged_in"),
            account_loading: false,
            login_busy: false,
            login_generation: 0,
            account_generation: 0,
            logout_busy: false,
            quality_cache: HashMap::new(),
            lyric_cache: HashMap::new(),
            cover_cache: HashMap::new(),
            preview_epochs: HashMap::new(),
            preview_generation: 0,
            preview_inflight: HashSet::new(),
            detail_scroll: 0,
            selection_changed_at: Instant::now(),
            last_preview_key: None,
            mouse_capture: false,
            status_message: t!("tui.status.ready"),
            spinner_tick: 0,
            should_quit: false,
        }
    }

    pub fn set_account_snapshot(&mut self, logged_in: bool, userid: u64) {
        self.logged_in = logged_in;
        self.userid = userid;
        if !logged_in {
            self.vip_label = t!("tui.login.not_logged_in");
        } else if self.vip_label == t!("tui.login.not_logged_in") {
            self.vip_label = t!("tui.login.status_querying");
        }
    }

    pub fn active_task_count(&self) -> usize {
        self.queue.iter().filter(|t| t.status.is_active()).count()
    }

    pub fn current_song(&self) -> Option<&Song> {
        match self.view {
            ViewMode::Search => self.songs.get(self.selected),
            ViewMode::Queue => self.queue.get(self.queue_selected).map(|t| &t.song),
        }
    }

    pub fn current_song_key(&self) -> Option<String> {
        self.current_song().map(song_key)
    }

    pub fn target_songs(&self) -> Vec<Song> {
        if self.view == ViewMode::Search && !self.selected_keys.is_empty() {
            let matched: Vec<Song> = self
                .songs
                .iter()
                .filter(|s| self.selected_keys.contains(&song_key(s)))
                .cloned()
                .collect();
            if !matched.is_empty() {
                return matched;
            }
        }
        self.current_song().cloned().into_iter().collect()
    }

    pub fn next_task_id(&mut self) -> u64 {
        let id = self.next_task_id;
        self.next_task_id += 1;
        id
    }

    /// 将歌曲加入队列并返回分配的 task id（实际后台任务由运行时随后启动）。
    pub fn enqueue_songs(&mut self, songs: Vec<Song>, ov: &JobOverrides) -> Vec<u64> {
        let mut ids = Vec::new();
        const MAX_QUEUE: usize = 256;
        for song in songs {
            if self.queue.len() == MAX_QUEUE {
                if let Some(index) = self.queue.iter().position(|task| !task.status.is_active()) {
                    self.queue.remove(index);
                    self.queue_selected = self
                        .queue_selected
                        .saturating_sub(usize::from(index < self.queue_selected));
                } else {
                    self.status_message = t!("tui.status.queue_full");
                    break;
                }
            }
            let id = self.next_task_id();
            let mut ov = ov.clone();
            ov.track_no = song.track_no;
            self.queue.push(DownloadTask {
                id,
                song,
                ov,
                status: TaskStatus::Queued,
                stage: t!("tui.status.waiting"),
                downloaded: 0,
                total: None,
                speed_bps: 0,
                quality_label: String::new(),
                route: String::new(),
                output: None,
                summary: None,
                warnings: Vec::new(),
                error: None,
                cancel: CancellationToken::new(),
            });
            ids.push(id);
        }
        ids
    }

    pub fn cancel_task_by_id(&mut self, id: u64) -> bool {
        if let Some(task) = self.queue.iter_mut().find(|t| t.id == id) {
            if task.status == TaskStatus::Cancelling {
                return false;
            }
            if task.status.is_active() {
                task.cancel.cancel();
                task.status = TaskStatus::Cancelling;
                task.stage = t!("tui.status.cancelling");
                return true;
            }
            // 已结束任务：从列表移除
            if let Some(pos) = self.queue.iter().position(|t| t.id == id) {
                self.queue.remove(pos);
                if self.queue_selected >= self.queue.len() {
                    self.queue_selected = self.queue.len().saturating_sub(1);
                }
            }
            true
        } else {
            false
        }
    }

    pub fn cancel_current_queue_item(&mut self) -> bool {
        let Some(id) = self.queue.get(self.queue_selected).map(|t| t.id) else {
            return false;
        };
        self.cancel_task_by_id(id)
    }

    pub fn cancel_all_tasks(&mut self) {
        for task in &mut self.queue {
            if task.status.is_active() {
                task.cancel.cancel();
                task.status = TaskStatus::Cancelling;
                task.stage = t!("tui.status.cancelling");
            }
        }
    }

    pub fn clear_finished_tasks(&mut self) {
        self.queue.retain(|t| t.status.is_active());
        if self.queue_selected >= self.queue.len() {
            self.queue_selected = self.queue.len().saturating_sub(1);
        }
        self.status_message = t!("tui.status.cleared_finished");
    }

    pub fn start_search(&mut self, query: String, page: u32) -> AppCommand {
        let query = query.trim().to_string();
        self.search_generation = self.search_generation.wrapping_add(1);
        self.page = page.max(1);
        self.current_query = query.clone();
        self.searching = true;
        self.search_error = None;
        self.input_mode = false;
        self.view = ViewMode::Search;
        self.focus = FocusPane::List;
        AppCommand::Search {
            id: self.search_generation,
            query,
            page: self.page,
        }
    }

    pub fn build_preview_command(&mut self, force: bool) -> Option<AppCommand> {
        let song = self.current_song()?.clone();
        let key = song_key(&song);
        if !force && self.preview_inflight.contains(&key) {
            return None;
        }
        if self.preview_epochs.len() >= 64 {
            self.quality_cache.clear();
            self.lyric_cache.clear();
            self.cover_cache.clear();
            self.preview_epochs.clear();
            self.preview_inflight.clear();
        }
        let obsolete: Vec<_> = self.preview_inflight.drain().collect();
        for other in obsolete {
            self.preview_epochs.remove(&other);
            if matches!(
                self.quality_cache.get(&other),
                Some(QualityPreview::Loading)
            ) {
                self.quality_cache.remove(&other);
            }
            if matches!(self.lyric_cache.get(&other), Some(LyricPreview::Loading)) {
                self.lyric_cache.remove(&other);
            }
            if matches!(self.cover_cache.get(&other), Some(CoverPreview::Loading)) {
                self.cover_cache.remove(&other);
            }
        }
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let epoch = self.preview_generation;
        self.preview_epochs.insert(key.clone(), epoch);
        self.preview_inflight.insert(key.clone());
        self.last_preview_key = Some(key.clone());
        if force || !self.quality_cache.contains_key(&key) {
            self.quality_cache
                .insert(key.clone(), QualityPreview::Loading);
        }
        if force || !self.lyric_cache.contains_key(&key) {
            self.lyric_cache.insert(key.clone(), LyricPreview::Loading);
        }
        if force || !self.cover_cache.contains_key(&key) {
            self.cover_cache.insert(key.clone(), CoverPreview::Loading);
        }
        Some(AppCommand::LoadPreview { key, song, epoch })
    }

    /// 250ms 防抖预取高亮歌曲的权益/歌词/封面。
    pub fn poll_preview_debounce(&mut self, now: Instant) -> Option<AppCommand> {
        if self.modal.is_some() || self.logout_busy || self.current_song().is_none() {
            return None;
        }
        if now.saturating_duration_since(self.selection_changed_at) < Duration::from_millis(250) {
            return None;
        }
        let key = self.current_song_key()?;
        let needs = !self.quality_cache.contains_key(&key)
            || !self.lyric_cache.contains_key(&key)
            || !self.cover_cache.contains_key(&key);
        if !needs || self.preview_inflight.contains(&key) {
            return None;
        }
        self.build_preview_command(false)
    }

    fn finish_preview_if_done(&mut self, key: &str) {
        let still_loading = matches!(self.quality_cache.get(key), Some(QualityPreview::Loading))
            || matches!(self.lyric_cache.get(key), Some(LyricPreview::Loading))
            || matches!(self.cover_cache.get(key), Some(CoverPreview::Loading));
        if !still_loading {
            self.preview_inflight.remove(key);
        }
    }

    fn is_epoch_current(&self, key: &str, epoch: u64) -> bool {
        self.preview_epochs.get(key).copied() == Some(epoch)
    }

    /// 应用后台任务返回的事件，返回需要继续触发的命令。
    pub fn apply_event(&mut self, ev: AppEvent) -> Vec<AppCommand> {
        match ev {
            AppEvent::SearchResult {
                id,
                query,
                page,
                result,
            } => {
                if id != self.search_generation {
                    return Vec::new();
                }
                self.searching = false;
                self.page = page;
                self.current_query = query.clone();
                self.selected_keys.clear();
                self.list_scroll = 0;
                self.selected = 0;
                self.selection_changed_at = Instant::now();
                self.last_preview_key = None;
                self.detail_scroll = 0;
                self.narrow_show_detail = false;
                match result {
                    Ok(mut songs) => {
                        songs.retain(|s| !s.hash.is_empty());
                        self.status_message = if songs.is_empty() {
                            tf!("tui.status.no_match", "query" => query)
                        } else {
                            tf!(
                                "tui.status.found",
                                "query" => query,
                                "count" => songs.len(),
                                "page" => page
                            )
                        };
                        self.songs = songs;
                    }
                    Err(e) => {
                        self.songs.clear();
                        self.search_error = Some(e.clone());
                        self.status_message = tf!("tui.status.search_failed", "error" => e);
                    }
                }
            }
            AppEvent::PrivilegeLoaded { key, epoch, result } => {
                if self.is_epoch_current(&key, epoch) {
                    self.quality_cache.insert(
                        key.clone(),
                        match result {
                            Ok(a) => QualityPreview::Ready(a),
                            Err(e) => QualityPreview::Error(e),
                        },
                    );
                    self.finish_preview_if_done(&key);
                }
            }
            AppEvent::LyricsLoaded { key, epoch, result } => {
                if self.is_epoch_current(&key, epoch) {
                    let entry = match result {
                        Ok(Some(l)) => LyricPreview::Ready(l),
                        Ok(None) => LyricPreview::NotFound(t!("tui.status.lyric_not_found")),
                        Err(e) => LyricPreview::Error(e),
                    };
                    self.lyric_cache.insert(key.clone(), entry);
                    self.finish_preview_if_done(&key);
                }
            }
            AppEvent::CoverLoaded { key, epoch, result } => {
                if self.is_epoch_current(&key, epoch) {
                    self.cover_cache.insert(
                        key.clone(),
                        match result {
                            Ok(p) => CoverPreview::Ready(p),
                            Err(e) => CoverPreview::Error(e),
                        },
                    );
                    self.finish_preview_if_done(&key);
                }
            }
            AppEvent::AccountLoaded {
                id,
                after_login,
                result,
            } => {
                if id != self.account_generation || self.logout_busy || self.login_busy {
                    return Vec::new();
                }
                self.account_loading = false;
                match result {
                    Ok((logged_in, userid, vip)) => {
                        self.set_account_snapshot(logged_in, userid);
                        self.vip_label = vip.label();
                    }
                    Err(e) => {
                        if self.logged_in {
                            self.vip_label = t!("tui.status.vip_unknown");
                        }
                        self.status_message = if after_login {
                            tf!("tui.status.login_saved_vip_failed", "error" => e)
                        } else {
                            tf!("tui.status.vip_query_failed", "error" => e)
                        };
                    }
                }
            }
            AppEvent::QrEvent { id, event } if id == self.login_generation && self.login_busy => {
                match event {
                    crate::api::QrEvent::Created { url, .. } => {
                        let matrix = crate::qr::qr_matrix(&url, 2).unwrap_or_default();
                        self.modal = Some(Modal::Login {
                            url,
                            matrix,
                            status: tf!(
                                "tui.login.created",
                                "platform" => self.platform.app_name()
                            ),
                        });
                    }
                    crate::api::QrEvent::Status { status, message } => {
                        if let Some(Modal::Login { status: s, .. }) = self.modal.as_mut() {
                            *s = match status {
                                crate::api::QrStatus::Waiting => {
                                    tf!("tui.login.waiting", "message" => message)
                                }
                                crate::api::QrStatus::Scanned => {
                                    tf!("tui.login.scanned", "message" => message)
                                }
                                crate::api::QrStatus::Expired => t!("tui.login.expired"),
                                crate::api::QrStatus::Success { .. } => {
                                    t!("tui.login.success_saving")
                                }
                            };
                        }
                    }
                    crate::api::QrEvent::PollWarning(w) => {
                        if let Some(Modal::Login { status: s, .. }) = self.modal.as_mut() {
                            s.push_str(&tf!("tui.login.warning", "warning" => w));
                        }
                    }
                }
            }
            AppEvent::QrEvent { .. } => {}
            AppEvent::LoginFinished {
                id,
                result,
                cancelled,
            } => {
                if id != self.login_generation || !self.login_busy {
                    return Vec::new();
                }
                self.login_busy = false;
                if cancelled {
                    return Vec::new();
                }
                match result {
                    Ok(sess) => {
                        self.invalidate_account_previews();
                        self.selection_changed_at = Instant::now();
                        self.set_account_snapshot(sess.is_logged_in(), sess.userid);
                        self.vip_label = t!("tui.login.vip_pending");
                        self.modal = None;
                        self.status_message = tf!(
                            "tui.status.login_success",
                            "platform" => self.platform.app_name(),
                            "userid" => self.userid
                        );
                        return vec![AppCommand::RefreshAccount { after_login: true }];
                    }
                    Err(e) => {
                        if let Some(Modal::Login { status, .. }) = self.modal.as_mut() {
                            *status = tf!("tui.status.login_failed_retry", "error" => e);
                        } else {
                            self.status_message = tf!("tui.status.login_failed", "error" => e);
                        }
                    }
                }
            }
            AppEvent::LogoutFinished { id, result } => {
                if id != self.account_generation {
                    return Vec::new();
                }
                self.logout_busy = false;
                match result {
                    Ok(()) => {
                        self.set_account_snapshot(false, 0);
                        self.invalidate_account_previews();
                        self.status_message = t!("tui.status.logged_out");
                    }
                    Err(e) => self.status_message = tf!("tui.status.logout_failed", "error" => e),
                }
            }
            AppEvent::DownloadProgress { task_id, event } => {
                use crate::downloader::DownloadEvent;
                if let Some(task) = self.queue.iter_mut().find(|t| t.id == task_id) {
                    if !task.status.is_active() || task.status == TaskStatus::Cancelling {
                        return Vec::new();
                    }
                    if task.status == TaskStatus::Queued {
                        task.status = TaskStatus::Running;
                    }
                    match event {
                        DownloadEvent::AttemptStarted => {
                            task.downloaded = 0;
                            task.total = None;
                            task.speed_bps = 0;
                            task.quality_label.clear();
                            task.route.clear();
                        }
                        DownloadEvent::Stage(s) => task.stage = s,
                        DownloadEvent::QualityResolved { quality, route } => {
                            task.quality_label = quality.label().to_string();
                            task.route = route;
                        }
                        DownloadEvent::Bytes {
                            downloaded,
                            total,
                            speed_bps,
                        } => {
                            task.downloaded = downloaded;
                            task.total = total;
                            task.speed_bps = speed_bps;
                        }
                    }
                }
            }
            AppEvent::DownloadFinished {
                task_id,
                result,
                cancelled,
            } => {
                if let Some(task) = self.queue.iter_mut().find(|t| t.id == task_id) {
                    if cancelled {
                        task.status = TaskStatus::Cancelled;
                        task.stage = t!("tui.task.cancelled");
                        self.status_message = tf!(
                            "tui.status.cancelled_item",
                            "artist" => task.song.artist,
                            "title" => task.song.title
                        );
                    } else {
                        match result {
                            Ok(out) => {
                                task.status = TaskStatus::Done;
                                task.output = Some(out.path.clone());
                                task.summary = Some(tf!(
                                    "tui.status.export_summary",
                                    "quality" => out.actual_quality_label,
                                    "codec" => if out.transcoded {
                                        t!("tui.status.transcoded")
                                    } else {
                                        t!("tui.status.direct_encode")
                                    },
                                    "tags" => if out.tags_written { "✓" } else { "✗" },
                                    "lyrics" => if out.lyrics_embedded { "✓" } else { "-" },
                                    "cover" => if out.cover_embedded { "✓" } else { "-" }
                                ));
                                task.stage = out
                                    .path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| t!("tui.status.exported"));
                                for w in &out.warnings {
                                    task.warnings.push(w.clone());
                                }
                                self.status_message = tf!(
                                    "tui.status.export_done",
                                    "quality" => out.actual_quality_label,
                                    "path" => out.path.display()
                                );
                            }
                            Err(e) => {
                                task.status = TaskStatus::Failed;
                                task.error = Some(e.clone());
                                task.stage = t!("tui.status.export_failed");
                                self.status_message =
                                    tf!("tui.status.export_failed_msg", "error" => e);
                            }
                        }
                    }
                }
            }
        }
        Vec::new()
    }

    pub fn open_export_modal(&mut self) {
        let targets = self.target_songs();
        if targets.is_empty() {
            self.status_message = t!("tui.status.nothing_to_export");
            return;
        }
        self.input_mode = false;
        let draft = self.settings.clone();
        self.modal = Some(Modal::ExportConfig {
            draft,
            cursor: 0,
            edit_dir: false,
            dir_buf: String::new(),
            dir_cursor: 0,
            targets,
        });
    }

    fn request_quit(&mut self) {
        if self.active_task_count() > 0 {
            self.modal = Some(Modal::Confirm {
                action: ConfirmAction::Quit,
                title: t!("tui.confirm.quit.title"),
                detail: tf!(
                    "tui.confirm.quit.detail",
                    "count" => self.active_task_count()
                ),
            });
        } else {
            self.should_quit = true;
        }
    }

    pub fn handle_interrupt(&mut self) {
        self.cancel_all_tasks();
        self.should_quit = true;
    }

    pub fn handle_paste(&mut self, text: &str) -> Vec<AppCommand> {
        if self.input_mode && self.modal.is_none() {
            let cleaned: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
            self.search_input.insert_str(self.cursor, &cleaned);
            self.cursor += cleaned.len();
        } else if let Some(Modal::ExportConfig {
            edit_dir: true,
            dir_buf,
            dir_cursor,
            ..
        }) = self.modal.as_mut()
        {
            // 导出弹窗的目录行编辑同样支持括号粘贴，过滤控制字符并限制单次长度
            let piece: String = text.chars().filter(|c| !c.is_control()).take(512).collect();
            dir_buf.insert_str(*dir_cursor, &piece);
            *dir_cursor += piece.len();
        }
        Vec::new()
    }

    pub fn handle_key(&mut self, key: KeyEvent, viewport: Rect) -> Vec<AppCommand> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            self.request_quit();
            return Vec::new();
        }

        if self.modal.is_some() {
            return self.handle_modal_key(key, viewport);
        }

        if self.input_mode {
            return self.handle_input_key(key);
        }

        let narrow = viewport.width < 80;
        let detail_focused = if narrow {
            self.narrow_show_detail
        } else {
            self.focus == FocusPane::Detail
        };
        let mut cmds = Vec::new();
        match key.code {
            KeyCode::Esc => {
                if !self.selected_keys.is_empty() {
                    self.selected_keys.clear();
                    self.status_message = t!("tui.status.cleared_selection");
                } else if self.focus == FocusPane::Detail {
                    self.focus = FocusPane::List;
                } else if narrow && self.narrow_show_detail {
                    self.narrow_show_detail = false;
                } else {
                    self.status_message = t!("tui.status.esc_quit_hint");
                }
            }
            KeyCode::Char('/') | KeyCode::Char('i') => {
                self.view = ViewMode::Search;
                self.focus = FocusPane::List;
                self.narrow_show_detail = false;
                self.input_mode = true;
            }
            KeyCode::Char('1') => self.view = ViewMode::Search,
            KeyCode::Char('2') => self.view = ViewMode::Queue,
            KeyCode::Tab | KeyCode::BackTab => {
                if narrow {
                    self.narrow_show_detail = !self.narrow_show_detail;
                } else {
                    self.focus = match self.focus {
                        FocusPane::List => FocusPane::Detail,
                        FocusPane::Detail => FocusPane::List,
                    };
                }
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if detail_focused {
                    self.detail_scroll = self.detail_scroll.saturating_add(1);
                } else {
                    self.move_selection(1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if detail_focused {
                    self.detail_scroll = self.detail_scroll.saturating_sub(1);
                } else {
                    self.move_selection(-1);
                }
            }
            KeyCode::PageDown => {
                if detail_focused {
                    self.detail_scroll = self.detail_scroll.saturating_add(8);
                } else if self.view == ViewMode::Search
                    && self.selected + 10 >= self.songs.len().saturating_sub(2)
                    && self.songs.len() >= SEARCH_PAGE_SIZE as usize
                    && !self.searching
                {
                    let next_page = self.page + 1;
                    cmds.push(self.start_search(self.current_query.clone(), next_page));
                } else {
                    self.move_selection(10);
                }
            }
            KeyCode::PageUp => {
                if detail_focused {
                    self.detail_scroll = self.detail_scroll.saturating_sub(8);
                } else if self.view == ViewMode::Search
                    && self.selected == 0
                    && self.page > 1
                    && !self.searching
                {
                    let prev_page = self.page - 1;
                    cmds.push(self.start_search(self.current_query.clone(), prev_page));
                } else {
                    self.move_selection(-10);
                }
            }
            KeyCode::Home => {
                if detail_focused {
                    self.detail_scroll = 0;
                } else {
                    self.move_selection_to(0);
                }
            }
            KeyCode::End => {
                if detail_focused {
                    self.detail_scroll = self.detail_max_scroll(viewport);
                } else {
                    let len = self.current_list_len();
                    if len > 0 {
                        self.move_selection_to(len - 1);
                    }
                }
            }
            KeyCode::Char(' ') => {
                if self.view == ViewMode::Search
                    && let Some(song) = self.current_song()
                {
                    let key = song_key(song);
                    if !self.selected_keys.remove(&key) {
                        self.selected_keys.insert(key);
                    }
                    self.move_selection(1);
                }
            }
            KeyCode::Enter => self.open_export_modal(),
            KeyCode::Char('d') => {
                let songs = self.target_songs();
                if !songs.is_empty() {
                    let ov = self.settings.to_overrides(&self.base_cfg);
                    let count = songs.len();
                    self.status_message = tf!("tui.status.enqueued_count", "count" => count);
                    cmds.push(AppCommand::Enqueue {
                        songs,
                        overrides: ov,
                    });
                }
            }
            KeyCode::Char('f') => {
                self.settings.format = match self.settings.format {
                    OutputFormat::Mp3 => OutputFormat::Flac,
                    OutputFormat::Flac => OutputFormat::Source,
                    OutputFormat::Source => OutputFormat::Mp3,
                };
                if self.settings.format == OutputFormat::Flac {
                    self.status_message = t!("tui.status.flac_switched");
                } else {
                    self.status_message =
                        tf!("tui.status.format_now", "format" => self.settings.format_short());
                }
            }
            KeyCode::Char('Q') => {
                self.settings.cycle_quality(true);
                self.status_message =
                    tf!("tui.status.quality_now", "quality" => self.settings.quality_label());
            }
            KeyCode::Char('C') => {
                self.settings.channels = match self.settings.channels {
                    ChannelMode::Source => ChannelMode::Stereo,
                    ChannelMode::Stereo => ChannelMode::Source,
                };
                self.status_message =
                    tf!("tui.status.channels_now", "channels" => self.settings.channels_short());
            }
            KeyCode::Char('L') => {
                self.settings.embed_lyrics = !self.settings.embed_lyrics;
            }
            KeyCode::Char('o') => {
                self.settings.write_lrc = !self.settings.write_lrc;
            }
            KeyCode::Char('p') => {
                self.settings.embed_cover = !self.settings.embed_cover;
            }
            KeyCode::Char('t') => {
                self.detail_tab = self.detail_tab.next();
                self.detail_scroll = 0;
            }
            KeyCode::Char('[') => {
                self.detail_tab = self.detail_tab.prev();
                self.detail_scroll = 0;
            }
            KeyCode::Char(']') => {
                self.detail_tab = self.detail_tab.next();
                self.detail_scroll = 0;
            }
            KeyCode::Char('u') if !self.logout_busy => {
                cmds.push(self.begin_login(&t!("tui.status.receiving_qr")));
            }
            KeyCode::Char('U') if !self.logout_busy => {
                if self.logged_in {
                    self.modal = Some(Modal::Confirm {
                        action: ConfirmAction::Logout,
                        title: tf!(
                            "tui.confirm.logout.title",
                            "platform" => self.platform.app_name()
                        ),
                        detail: t!("tui.confirm.logout.detail"),
                    });
                } else {
                    self.status_message = t!("tui.status.not_logged_in");
                }
            }
            KeyCode::Char('r') if !self.logout_busy => {
                if self.search_error.is_some() && !self.current_query.is_empty() {
                    return vec![self.start_search(self.current_query.clone(), self.page)];
                }
                cmds.push(AppCommand::RefreshAccount { after_login: false });
                if let Some(c) = self.build_preview_command(true) {
                    cmds.push(c);
                }
            }
            KeyCode::Char('x') => {
                if self.view == ViewMode::Queue {
                    self.cancel_current_queue_item();
                } else if let Some(key) = self.current_song_key() {
                    if let Some(task) = self
                        .queue
                        .iter()
                        .find(|t| song_key(&t.song) == key && t.status.is_active())
                    {
                        let id = task.id;
                        self.cancel_task_by_id(id);
                        self.status_message = t!("tui.status.cancel_requested");
                    } else {
                        self.status_message = t!("tui.status.no_active_task");
                    }
                }
            }
            KeyCode::Char('X') => {
                if self.active_task_count() > 0 {
                    self.modal = Some(Modal::Confirm {
                        action: ConfirmAction::CancelAll,
                        title: t!("tui.confirm.cancel_all.title"),
                        detail: t!("tui.confirm.cancel_all.detail"),
                    });
                } else {
                    self.clear_finished_tasks();
                }
            }
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('m') => {
                self.mouse_capture = !self.mouse_capture;
                self.status_message = if self.mouse_capture {
                    t!("tui.status.mouse_on")
                } else {
                    t!("tui.status.mouse_off")
                };
                cmds.push(AppCommand::SetMouseCapture(self.mouse_capture));
            }
            KeyCode::Char('q') => self.request_quit(),
            _ => {}
        }
        self.update_scroll(viewport);
        cmds
    }

    fn invalidate_account_previews(&mut self) {
        self.quality_cache.clear();
        self.preview_epochs.clear();
        self.preview_inflight.clear();
        self.lyric_cache
            .retain(|_, preview| !matches!(preview, LyricPreview::Loading));
        self.cover_cache
            .retain(|_, preview| !matches!(preview, CoverPreview::Loading));
        self.last_preview_key = None;
    }

    fn begin_login(&mut self, status: &str) -> AppCommand {
        self.login_generation = self.login_generation.wrapping_add(1);
        self.account_generation = self.account_generation.wrapping_add(1);
        self.account_loading = false;
        self.login_busy = true;
        self.modal = Some(Modal::Login {
            url: String::new(),
            matrix: Vec::new(),
            status: status.into(),
        });
        AppCommand::StartLogin {
            id: self.login_generation,
        }
    }

    fn detail_max_scroll(&self, viewport: Rect) -> usize {
        let height = compute_regions(viewport, self.view, self.narrow_show_detail)
            .and_then(|regions| regions.detail)
            .map_or(0, |rect| rect.height.saturating_sub(3)) as usize;
        let lines: usize = match self.detail_tab {
            DetailTab::Lyrics => self
                .current_song_key()
                .and_then(|key| self.lyric_cache.get(&key))
                .and_then(|entry| match entry {
                    LyricPreview::Ready(lyrics) => Some(
                        2 + lyrics
                            .plain_text
                            .lines()
                            .filter(|line| !line.trim().is_empty())
                            .count(),
                    ),
                    _ => None,
                })
                .unwrap_or(0),
            DetailTab::Info => 13,
            DetailTab::Quality => {
                return Quality::ALL
                    .len()
                    .saturating_sub(height.saturating_sub(5).max(1));
            }
            DetailTab::Cover => 0,
        };
        lines.saturating_sub(height)
    }

    pub(crate) fn update_scroll(&mut self, viewport: Rect) {
        self.detail_scroll = self.detail_scroll.min(self.detail_max_scroll(viewport));
        if let Some(list) =
            compute_regions(viewport, self.view, self.narrow_show_detail).and_then(|r| r.list)
        {
            let rows = list.height.saturating_sub(3) as usize;
            let row_height = list_row_height(self.view, rows);
            let selected = if self.view == ViewMode::Search {
                self.selected
            } else {
                self.queue_selected
            };
            self.list_scroll = compute_window_scroll(selected, self.list_scroll, rows / row_height);
        }
    }

    fn current_list_len(&self) -> usize {
        match self.view {
            ViewMode::Search => self.songs.len(),
            ViewMode::Queue => self.queue.len(),
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.current_list_len();
        if len == 0 {
            return;
        }
        let cur = match self.view {
            ViewMode::Search => self.selected as isize,
            ViewMode::Queue => self.queue_selected as isize,
        };
        let next = (cur + delta).clamp(0, len as isize - 1) as usize;
        self.move_selection_to(next);
    }

    pub fn move_selection_to(&mut self, next: usize) {
        let len = self.current_list_len();
        if len == 0 {
            return;
        }
        let next = next.min(len - 1);
        let changed = match self.view {
            ViewMode::Search => {
                let c = self.selected != next;
                self.selected = next;
                c
            }
            ViewMode::Queue => {
                let c = self.queue_selected != next;
                self.queue_selected = next;
                c
            }
        };
        if changed {
            self.selection_changed_at = Instant::now();
            self.detail_scroll = 0;
        }
    }

    fn handle_input_key(&mut self, key: KeyEvent) -> Vec<AppCommand> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => {
                self.input_mode = false;
            }
            KeyCode::Enter => {
                let q = self.search_input.trim().to_string();
                if !q.is_empty() {
                    return vec![self.start_search(q, 1)];
                }
                self.input_mode = false;
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let prev = prev_char_boundary(&self.search_input, self.cursor);
                    self.search_input.drain(prev..self.cursor);
                    self.cursor = prev;
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.search_input.len() {
                    let next = next_char_boundary(&self.search_input, self.cursor);
                    self.search_input.drain(self.cursor..next);
                }
            }
            KeyCode::Left => {
                self.cursor = prev_char_boundary(&self.search_input, self.cursor);
            }
            KeyCode::Right => {
                self.cursor = next_char_boundary(&self.search_input, self.cursor);
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.search_input.len(),
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.search_input.len(),
            KeyCode::Char('u') if ctrl => {
                self.search_input.drain(..self.cursor);
                self.cursor = 0;
            }
            KeyCode::Char('k') if ctrl => self.search_input.truncate(self.cursor),
            KeyCode::Char('w') if ctrl => {
                let before = &self.search_input[..self.cursor];
                let trimmed = before.trim_end();
                let start = trimmed
                    .char_indices()
                    .rev()
                    .find(|(_, c)| c.is_whitespace())
                    .map(|(i, c)| i + c.len_utf8())
                    .unwrap_or(0);
                self.search_input.drain(start..self.cursor);
                self.cursor = start;
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.search_input.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            _ => {}
        }
        Vec::new()
    }

    fn handle_modal_key(&mut self, key: KeyEvent, _viewport: Rect) -> Vec<AppCommand> {
        let modal_kind = match &self.modal {
            Some(Modal::Help) => 0,
            Some(Modal::ExportConfig { .. }) => 1,
            Some(Modal::Login { .. }) => 2,
            Some(Modal::Confirm { .. }) => 3,
            Some(Modal::Notice { .. }) => 4,
            None => return Vec::new(),
        };

        match modal_kind {
            0 | 4 => match key.code {
                KeyCode::Esc
                | KeyCode::Char('q')
                | KeyCode::Char('?')
                | KeyCode::Enter
                | KeyCode::Char(' ') => {
                    self.modal = None;
                }
                _ => {}
            },
            3 => {
                let action = match &self.modal {
                    Some(Modal::Confirm { action, .. }) => Some(*action),
                    _ => None,
                };
                match key.code {
                    KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') => self.modal = None,
                    KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                        self.modal = None;
                        if let Some(action) = action {
                            return self.execute_confirm(action);
                        }
                    }
                    _ => {}
                }
            }
            2 => {
                // 扫码登录弹窗
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.modal = None;
                        self.login_busy = false;
                        self.login_generation = self.login_generation.wrapping_add(1);
                        self.status_message = t!("tui.status.closed_login");
                        return vec![AppCommand::RefreshAccount { after_login: false }];
                    }
                    KeyCode::Char('r') => {
                        return vec![self.begin_login(&t!("tui.status.retrying_qr"))];
                    }
                    _ => {}
                }
            }
            1 => {
                return self.handle_export_modal_key(key);
            }
            _ => {}
        }
        Vec::new()
    }

    fn execute_confirm(&mut self, action: ConfirmAction) -> Vec<AppCommand> {
        match action {
            ConfirmAction::Quit => {
                self.cancel_all_tasks();
                self.should_quit = true;
            }
            ConfirmAction::Logout => {
                self.logout_busy = true;
                self.account_loading = false;
                self.account_generation = self.account_generation.wrapping_add(1);
                self.status_message = t!("tui.status.logging_out");
                return vec![AppCommand::Logout {
                    id: self.account_generation,
                }];
            }
            ConfirmAction::CancelAll => {
                self.cancel_all_tasks();
                self.status_message = t!("tui.status.cancel_all_requested");
            }
        }
        Vec::new()
    }

    fn handle_export_modal_key(&mut self, key: KeyEvent) -> Vec<AppCommand> {
        let mut emit_enqueue = None;
        let mut close = false;

        if let Some(Modal::ExportConfig {
            draft,
            cursor,
            edit_dir,
            dir_buf,
            dir_cursor,
            targets,
        }) = self.modal.as_mut()
        {
            if *edit_dir {
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('u') | KeyCode::Char('U'))
                {
                    dir_buf.clear();
                    *dir_cursor = 0;
                    return Vec::new();
                }
                match key.code {
                    KeyCode::Esc => {
                        *edit_dir = false;
                    }
                    KeyCode::Enter => {
                        let trimmed = dir_buf.trim();
                        if !trimmed.is_empty() {
                            let home = || dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
                            let expanded = if trimmed == "~" {
                                home()
                            } else if let Some(rest) = trimmed.strip_prefix("~/") {
                                home().join(rest)
                            } else {
                                PathBuf::from(trimmed)
                            };
                            draft.output_dir = expanded;
                        }
                        *edit_dir = false;
                    }
                    KeyCode::Backspace => {
                        if *dir_cursor > 0 {
                            let prev = prev_char_boundary(dir_buf, *dir_cursor);
                            dir_buf.drain(prev..*dir_cursor);
                            *dir_cursor = prev;
                        }
                    }
                    KeyCode::Delete => {
                        let next = next_char_boundary(dir_buf, *dir_cursor);
                        dir_buf.drain(*dir_cursor..next);
                    }
                    KeyCode::Left => {
                        *dir_cursor = prev_char_boundary(dir_buf, *dir_cursor);
                    }
                    KeyCode::Right => {
                        *dir_cursor = next_char_boundary(dir_buf, *dir_cursor);
                    }
                    KeyCode::Home => *dir_cursor = 0,
                    KeyCode::End => *dir_cursor = dir_buf.len(),
                    KeyCode::Char(c)
                        if !key.modifiers.contains(KeyModifiers::CONTROL)
                            && !key.modifiers.contains(KeyModifiers::ALT) =>
                    {
                        dir_buf.insert(*dir_cursor, c);
                        *dir_cursor += c.len_utf8();
                    }
                    _ => {}
                }
                return Vec::new();
            }

            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => close = true,
                KeyCode::Up | KeyCode::Char('k') => {
                    *cursor = cursor.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    *cursor = (*cursor + 1).min(Modal::export_fields().len() - 1);
                }
                KeyCode::Left | KeyCode::Char('h') => {
                    cycle_export_field(draft, *cursor, -1);
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    cycle_export_field(draft, *cursor, 1);
                }
                KeyCode::Char(' ') => cycle_export_field(draft, *cursor, 1),
                KeyCode::Char('i') if Modal::is_export_field_editable_dir(*cursor) => {
                    *edit_dir = true;
                    *dir_buf = draft.output_dir.display().to_string();
                    *dir_cursor = dir_buf.len();
                }
                KeyCode::Enter => {
                    if Modal::is_export_field_editable_dir(*cursor) {
                        *edit_dir = true;
                        *dir_buf = draft.output_dir.display().to_string();
                        *dir_cursor = dir_buf.len();
                    } else {
                        emit_enqueue = Some((draft.clone(), targets.clone()));
                    }
                }
                _ => {}
            }
        }

        if close {
            self.modal = None;
            return Vec::new();
        }
        if let Some((draft, songs)) = emit_enqueue {
            self.modal = None;
            if songs.is_empty() {
                return Vec::new();
            }
            self.settings = draft.clone();
            let ov = draft.to_overrides(&self.base_cfg);
            self.status_message = tf!("tui.status.export_started", "count" => songs.len());
            return vec![AppCommand::Enqueue {
                songs,
                overrides: ov,
            }];
        }
        Vec::new()
    }

    pub fn handle_mouse(&mut self, ev: MouseEvent, viewport: Rect) -> Vec<AppCommand> {
        if self.modal.is_some() {
            return Vec::new();
        }
        let Some(regions) = compute_regions(viewport, self.view, self.narrow_show_detail) else {
            return Vec::new();
        };
        match ev.kind {
            MouseEventKind::ScrollUp => {
                if regions
                    .detail
                    .is_some_and(|r| point_in(r, ev.column, ev.row))
                {
                    self.detail_scroll = self.detail_scroll.saturating_sub(3);
                    self.update_scroll(viewport);
                    return Vec::new();
                }
                self.move_selection(-3);
            }
            MouseEventKind::ScrollDown => {
                if regions
                    .detail
                    .is_some_and(|r| point_in(r, ev.column, ev.row))
                {
                    self.detail_scroll = self.detail_scroll.saturating_add(3);
                    self.update_scroll(viewport);
                    return Vec::new();
                }
                self.move_selection(3);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if regions
                    .search_box
                    .is_some_and(|r| point_in(r, ev.column, ev.row))
                {
                    self.input_mode = true;
                    self.view = ViewMode::Search;
                    self.focus = FocusPane::List;
                    return Vec::new();
                }
                if let Some(list) = regions.list.filter(|r| point_in(*r, ev.column, ev.row)) {
                    self.input_mode = false;
                    self.focus = FocusPane::List;
                    // 外框 1 行边框 + 1 行列标题行，数据行从 y + 2 开始
                    let inner_y = list.y.saturating_add(2);
                    if ev.row >= inner_y {
                        let visible_rows = list.height.saturating_sub(3) as usize;
                        let row_height = list_row_height(self.view, visible_rows);
                        let visible_rows = visible_rows / row_height;
                        let row_offset = (ev.row - inner_y) as usize / row_height;
                        let sel = match self.view {
                            ViewMode::Search => self.selected,
                            ViewMode::Queue => self.queue_selected,
                        };
                        let scroll = compute_window_scroll(sel, self.list_scroll, visible_rows);
                        let idx = scroll.saturating_add(row_offset);
                        if row_offset < visible_rows && idx < self.current_list_len() {
                            let before = match self.view {
                                ViewMode::Search => self.selected,
                                ViewMode::Queue => self.queue_selected,
                            };
                            self.move_selection_to(idx);
                            if before == idx {
                                self.open_export_modal();
                            }
                            return Vec::new();
                        }
                    }
                }
                if let Some(det) = regions.detail.filter(|r| point_in(*r, ev.column, ev.row)) {
                    self.input_mode = false;
                    self.focus = FocusPane::Detail;
                    // 标签栏位于详情外框第一行内部（y == det.y + 1）或紧凑模式首行
                    let tab_y = det.y.saturating_add(1);
                    if ev.row == tab_y && det.height >= 6 && det.width > 0 {
                        let inner_w = det.width.saturating_sub(2);
                        if inner_w > 0 {
                            let tab_area = Rect::new(det.x + 1, tab_y, inner_w, 1);
                            for (i, r) in detail_tab_rects(tab_area).iter().enumerate() {
                                if point_in(*r, ev.column, ev.row) {
                                    self.detail_tab = DetailTab::ALL[i];
                                    break;
                                }
                            }
                        }
                        self.detail_scroll = 0;
                    }
                }
            }
            _ => {}
        }
        Vec::new()
    }
}

fn point_in(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x.saturating_add(r.width) && y >= r.y && y < r.y.saturating_add(r.height)
}

/// 使选中项始终落在可视窗口内的滚动起点（纯函数，保证渲染与鼠标命中一致）。
pub fn compute_window_scroll(selected: usize, stored: usize, visible: usize) -> usize {
    if visible == 0 {
        return selected;
    }
    stored.clamp(selected.saturating_sub(visible - 1), selected)
}

pub(crate) fn list_row_height(view: ViewMode, rows: usize) -> usize {
    if view == ViewMode::Queue && rows >= 12 {
        2
    } else {
        1
    }
}

/// 详情面板 4 个标签页的精确点击/渲染矩形（宽度均分，余数留给末尾段）。
pub fn detail_tab_rects(inner: Rect) -> [Rect; 4] {
    let w = inner.width as usize;
    let mut rects = [Rect::default(); 4];
    for (i, rect) in rects.iter_mut().enumerate() {
        let x0 = i * w / 4;
        let x1 = (i + 1) * w / 4;
        *rect = Rect::new(
            inner.x.saturating_add(x0 as u16),
            inner.y,
            (x1 - x0) as u16,
            inner.height.min(1),
        );
    }
    rects
}

fn cycle_export_field(draft: &mut ExportSettings, field: usize, dir: i32) {
    let forward = dir >= 0;
    match field {
        0 => {
            draft.format = match (draft.format, forward) {
                (OutputFormat::Mp3, true) => OutputFormat::Flac,
                (OutputFormat::Flac, true) => OutputFormat::Source,
                (OutputFormat::Source, true) => OutputFormat::Mp3,
                (OutputFormat::Mp3, false) => OutputFormat::Source,
                (OutputFormat::Source, false) => OutputFormat::Flac,
                (OutputFormat::Flac, false) => OutputFormat::Mp3,
            };
        }
        1 => draft.cycle_quality(forward),
        2 => {
            draft.channels = match draft.channels {
                ChannelMode::Source => ChannelMode::Stereo,
                ChannelMode::Stereo => ChannelMode::Source,
            };
        }
        3 => {
            draft.embed_lyrics = !draft.embed_lyrics;
        }
        4 => {
            draft.write_lrc = !draft.write_lrc;
        }
        5 => draft.embed_cover = !draft.embed_cover,
        6 => draft.save_cover = !draft.save_cover,
        7 => draft.overwrite = !draft.overwrite,
        8 => draft.fallback = !draft.fallback,
        9 => draft.strict = !draft.strict,
        10 => {
            const RATES: [&str; 4] = ["320k", "256k", "192k", "128k"];
            let pos = RATES.iter().position(|r| *r == draft.bitrate).unwrap_or(0);
            let next = if forward {
                (pos + 1) % RATES.len()
            } else {
                (pos + RATES.len() - 1) % RATES.len()
            };
            draft.bitrate = RATES[next].to_string();
        }
        _ => {}
    }
}

fn prev_char_boundary(s: &str, cursor: usize) -> usize {
    let c = cursor.min(s.len());
    s[..c]
        .char_indices()
        .next_back()
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn next_char_boundary(s: &str, cursor: usize) -> usize {
    let c = cursor.min(s.len());
    if c >= s.len() {
        return s.len();
    }
    c + s[c..].chars().next().map(char::len_utf8).unwrap_or(1)
}

/// 计算搜索框横向滚动后的可见文本片段与光标列偏移（以显示宽度计）。
pub fn visible_input_slice(input: &str, cursor: usize, max_width: usize) -> (String, usize) {
    if max_width == 0 {
        return (String::new(), 0);
    }
    let cursor = cursor.min(input.len());
    let mut start = cursor;
    let mut w_before = 0usize;
    for (idx, ch) in input[..cursor].char_indices().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w_before + cw > max_width.saturating_sub(1) {
            break;
        }
        w_before += cw;
        start = idx;
    }
    let mut acc = String::new();
    let mut w = 0usize;
    for ch in input[start..].chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > max_width {
            break;
        }
        acc.push(ch);
        w += cw;
    }
    let cursor_offset =
        UnicodeWidthStr::width(&input[start..cursor]).min(max_width.saturating_sub(1));
    (acc, cursor_offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn sample_songs(n: usize) -> Vec<Song> {
        (0..n)
            .map(|i| {
                let mut s = Song::from_search_value(&serde_json::json!({
                    "FileHash": format!("HASH{i:028}"),
                    "SongName": format!("歌曲{i}"),
                    "SingerName": "歌手",
                    "Duration": 200,
                }))
                .unwrap();
                s.duration_ms = 200_000;
                s
            })
            .collect()
    }

    #[test]
    fn input_editing_cjk_and_utf8_cursor_are_safe() {
        let mut app = App::new(&AppConfig::default());
        let area = Rect::new(0, 0, 120, 30);
        app.handle_key(key('/'), area);
        assert!(app.input_mode);
        for ch in "晴天 Jay".chars() {
            app.handle_key(key(ch), area);
        }
        assert_eq!(app.search_input, "晴天 Jay");
        assert_eq!(app.cursor, app.search_input.len());
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE), area);
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE), area);
        assert_eq!(app.search_input, "晴天 Jy");
        app.handle_paste(" - 粘贴");
        assert_eq!(app.search_input, "晴天 J - 粘贴y");
        assert!(app.search_input.is_char_boundary(app.cursor));
        let cmds = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), area);
        assert!(!app.input_mode);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(cmds[0], AppCommand::Search { .. }));
    }

    #[test]
    fn esc_never_quits_directly_and_multi_select_works() {
        let mut app = App::new(&AppConfig::default());
        let area = Rect::new(0, 0, 120, 30);
        app.songs = sample_songs(5);
        app.handle_key(key(' '), area);
        assert_eq!(app.selected_keys.len(), 1);
        assert_eq!(app.selected, 1);
        assert_eq!(app.target_songs().len(), 1);
        app.handle_key(KeyCode::Esc.into(), area);
        assert!(app.selected_keys.is_empty());
        assert!(!app.should_quit);
        app.handle_key(KeyCode::Esc.into(), area);
        assert!(!app.should_quit);
        app.handle_key(key('q'), area);
        assert!(app.should_quit);
    }

    #[test]
    fn quitting_with_active_tasks_requires_confirmation_and_cancels_jobs() {
        let mut app = App::new(&AppConfig::default());
        let area = Rect::new(0, 0, 120, 30);
        let songs = sample_songs(1);
        let ids = app.enqueue_songs(songs, &JobOverrides::from_config(&app.base_cfg));
        let cancel_tok = app.queue[0].cancel.clone();
        app.handle_key(key('q'), area);
        assert!(!app.should_quit);
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        app.handle_key(key('y'), area);
        assert!(app.should_quit);
        assert!(cancel_tok.is_cancelled());
        assert_eq!(ids.len(), 1);
    }

    #[test]
    fn stale_search_and_stale_preview_events_are_ignored() {
        let mut app = App::new(&AppConfig::default());
        let c1 = app.start_search("旧关键词".into(), 1);
        let AppCommand::Search { id: id1, .. } = c1 else {
            panic!()
        };
        let c2 = app.start_search("新关键词".into(), 1);
        let AppCommand::Search { id: id2, .. } = c2 else {
            panic!()
        };
        app.apply_event(AppEvent::SearchResult {
            id: id1,
            query: "旧关键词".into(),
            page: 1,
            result: Ok(sample_songs(3)),
        });
        assert!(app.songs.is_empty());
        app.apply_event(AppEvent::SearchResult {
            id: id2,
            query: "新关键词".into(),
            page: 1,
            result: Ok(sample_songs(4)),
        });
        assert_eq!(app.songs.len(), 4);

        let key = song_key(&app.songs[0]);
        app.lyric_cache.insert(key.clone(), LyricPreview::Loading);
        app.preview_epochs.insert(key.clone(), 5);
        app.apply_event(AppEvent::LyricsLoaded {
            key: key.clone(),
            epoch: 4,
            result: Err("旧请求".into()),
        });
        assert!(matches!(
            app.lyric_cache.get(&key),
            Some(LyricPreview::Loading)
        ));
    }

    #[test]
    fn vip_rejection_preserves_completed_qr_login() {
        let mut app = App::new(&AppConfig::default());
        app.handle_key(key('u'), Rect::new(0, 0, 100, 25));
        let session = crate::session::PlatformSession {
            userid: 42,
            token: "fixture-token".into(),
            ..Default::default()
        };

        let commands = app.apply_event(AppEvent::LoginFinished {
            id: app.login_generation,
            result: Ok(session),
            cancelled: false,
        });
        assert_eq!(app.vip_label, "已登录（会员状态待刷新）");
        assert!(matches!(
            commands.as_slice(),
            [AppCommand::RefreshAccount { after_login: true }]
        ));
        app.apply_event(AppEvent::AccountLoaded {
            id: app.account_generation,
            after_login: true,
            result: Err("status=0, error_code=20017".into()),
        });

        assert!(app.modal.is_none());
        assert!(app.logged_in);
        assert_eq!(app.userid, 42);
        assert_eq!(app.vip_label, "会员状态未确认");
        assert!(app.status_message.contains("扫码完成，会话已保存"));
        assert!(app.status_message.contains("20017"));
    }

    #[test]
    fn old_login_events_cannot_cancel_or_reopen_a_new_login() {
        let mut app = App::new(&AppConfig::default());
        let viewport = Rect::new(0, 0, 100, 25);
        app.handle_key(key('u'), viewport);
        let old = app.login_generation;
        app.handle_key(key('r'), viewport);
        let current = app.login_generation;
        assert_ne!(old, current);
        app.apply_event(AppEvent::LoginFinished {
            id: old,
            result: Err("已取消".into()),
            cancelled: true,
        });
        assert!(app.login_busy);
        app.handle_key(KeyCode::Esc.into(), viewport);
        app.apply_event(AppEvent::QrEvent {
            id: current,
            event: crate::api::QrEvent::Created {
                key: "fixture".into(),
                url: "https://example.invalid/qr".into(),
            },
        });
        assert!(app.modal.is_none());
    }

    #[test]
    fn confirmation_keeps_the_original_download_targets() {
        let mut app = App::new(&AppConfig::default());
        let viewport = Rect::new(0, 0, 100, 25);
        app.songs = sample_songs(2);
        let expected = app.songs[0].clone();
        app.open_export_modal();
        app.songs.remove(0);
        let commands = app.handle_key(KeyCode::Enter.into(), viewport);
        assert!(
            matches!(&commands[..], [AppCommand::Enqueue { songs, .. }] if songs == &[expected])
        );
    }

    #[test]
    fn narrow_layout_regions_never_overlap_or_panic() {
        for (w, h) in [
            (39, 20),
            (40, 10),
            (60, 15),
            (79, 24),
            (80, 24),
            (120, 30),
            (20, 5),
        ] {
            let area = Rect::new(0, 0, w, h);
            for view in [ViewMode::Search, ViewMode::Queue] {
                for narrow_detail in [false, true] {
                    let r = compute_regions(area, view, narrow_detail);
                    if w < 40 || h < 10 {
                        assert!(r.is_none());
                    } else {
                        let r = r.unwrap();
                        let occupied = [
                            Some(r.header),
                            r.search_box,
                            r.list,
                            r.detail,
                            Some(r.export_bar),
                            Some(r.status_bar),
                        ];
                        for (i, a) in occupied.iter().enumerate() {
                            let Some(a) = a else {
                                continue;
                            };
                            if a.width == 0 || a.height == 0 {
                                continue;
                            }
                            for b in occupied.iter().skip(i + 1).flatten() {
                                if b.width == 0 || b.height == 0 {
                                    continue;
                                }
                                assert!(
                                    a.right() <= b.x
                                        || b.right() <= a.x
                                        || a.bottom() <= b.y
                                        || b.bottom() <= a.y
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn visible_input_slice_keeps_cursor_in_bounds() {
        let text = "周杰伦 晴天 一个很长很长的搜索词 test".repeat(3);
        for cursor in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
            let (slice, col) = visible_input_slice(&text, cursor, 12);
            assert!(UnicodeWidthStr::width(slice.as_str()) <= 12);
            assert!(col < 12);
        }
    }

    fn press_code(app: &mut App, code: KeyCode, area: Rect) -> Vec<AppCommand> {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE), area)
    }

    fn move_export_cursor_to(app: &mut App, target: usize, area: Rect) {
        for _ in 0..50 {
            let cur = match &app.modal {
                Some(Modal::ExportConfig { cursor, .. }) => *cursor,
                other => panic!("应处于导出弹窗，实际 {other:?}"),
            };
            if cur == target {
                return;
            }
            press_code(
                app,
                if cur < target {
                    KeyCode::Down
                } else {
                    KeyCode::Up
                },
                area,
            );
        }
        panic!("未能在限定步数内移动到导出字段 {target}");
    }

    fn draft_of(app: &App) -> &ExportSettings {
        match &app.modal {
            Some(Modal::ExportConfig { draft, .. }) => draft,
            other => panic!("应处于导出弹窗，实际 {other:?}"),
        }
    }

    fn dir_buf_of(app: &App) -> &str {
        match &app.modal {
            Some(Modal::ExportConfig { dir_buf, .. }) => dir_buf.as_str(),
            other => panic!("应处于导出弹窗，实际 {other:?}"),
        }
    }

    #[test]
    fn export_settings_keep_strict_and_fallback_independent() {
        let cfg = AppConfig {
            strict: true,
            fallback: true,
            ..AppConfig::default()
        };
        let s = ExportSettings::from_config(&cfg);
        assert!(
            s.strict && s.fallback,
            "from_config 不得隐藏 cfg 中已开启的 fallback"
        );
        let ov = s.to_overrides(&cfg);
        assert!(
            ov.strict && ov.fallback,
            "to_overrides 不得因 fallback 静默关闭 strict"
        );

        let strict_idx = Modal::export_fields()
            .iter()
            .position(|f| *f == "严格模式")
            .expect("导出设置弹窗应提供独立的严格模式字段");
        let fallback_idx = Modal::export_fields()
            .iter()
            .position(|f| *f == "允许降档回退")
            .unwrap();
        let dir_idx = Modal::export_fields()
            .iter()
            .position(|f| *f == "输出目录")
            .unwrap();
        assert!(Modal::is_export_field_editable_dir(dir_idx));

        let mut app = App::new(&AppConfig::default());
        let area = Rect::new(0, 0, 120, 32);
        app.songs = sample_songs(1);
        app.settings.strict = false;
        app.settings.fallback = false;
        app.open_export_modal();

        move_export_cursor_to(&mut app, fallback_idx, area);
        press_code(&mut app, KeyCode::Right, area);
        assert!(draft_of(&app).fallback && !draft_of(&app).strict);

        move_export_cursor_to(&mut app, strict_idx, area);
        press_code(&mut app, KeyCode::Right, area);
        assert!(
            draft_of(&app).strict && draft_of(&app).fallback,
            "切换 strict 不应改动 fallback"
        );

        move_export_cursor_to(&mut app, fallback_idx, area);
        press_code(&mut app, KeyCode::Right, area);
        assert!(
            !draft_of(&app).fallback && draft_of(&app).strict,
            "切换 fallback 不应关掉 strict"
        );
        assert!(draft_of(&app).to_overrides(&app.base_cfg).strict);
    }

    #[test]
    fn export_dir_edit_expands_lone_tilde_and_supports_cursor_editing() {
        let mut app = App::new(&AppConfig::default());
        let area = Rect::new(0, 0, 120, 32);
        app.songs = sample_songs(1);
        app.open_export_modal();
        let dir_idx = Modal::export_fields()
            .iter()
            .position(|f| *f == "输出目录")
            .unwrap();
        move_export_cursor_to(&mut app, dir_idx, area);

        press_code(&mut app, KeyCode::Enter, area);
        app.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            area,
        );
        for ch in "~".chars() {
            app.handle_key(key(ch), area);
        }
        press_code(&mut app, KeyCode::Enter, area);
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        assert_eq!(
            draft_of(&app).output_dir,
            home,
            "单独 `~` 应展开为用户主目录"
        );
        assert!(matches!(
            &app.modal,
            Some(Modal::ExportConfig {
                edit_dir: false,
                ..
            })
        ));

        press_code(&mut app, KeyCode::Enter, area);
        app.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            area,
        );
        for ch in "/目录a".chars() {
            app.handle_key(key(ch), area);
        }
        assert_eq!(dir_buf_of(&app), "/目录a");
        press_code(&mut app, KeyCode::Left, area);
        press_code(&mut app, KeyCode::Backspace, area);
        app.handle_key(key('X'), area);
        assert_eq!(
            dir_buf_of(&app),
            "/目Xa",
            "Left 后 Backspace 应删除光标左侧字符"
        );
        app.handle_paste("贴");
        assert_eq!(dir_buf_of(&app), "/目X贴a", "粘贴应插入光标处而非末尾");
        press_code(&mut app, KeyCode::Home, area);
        press_code(&mut app, KeyCode::Delete, area);
        assert_eq!(
            dir_buf_of(&app),
            "目X贴a",
            "Home 后 Delete 应删除光标处字符"
        );
        press_code(&mut app, KeyCode::End, area);
        app.handle_key(key('!'), area);
        assert_eq!(dir_buf_of(&app), "目X贴a!");

        press_code(&mut app, KeyCode::Esc, area);
        assert_eq!(
            draft_of(&app).output_dir,
            home,
            "目录编辑 Esc 应丢弃本次未提交修改"
        );
    }

    #[test]
    fn page_down_fetches_next_page_beyond_ten_pages() {
        let mut app = App::new(&AppConfig::default());
        let area = Rect::new(0, 0, 120, 30);
        app.songs = sample_songs(30);
        app.view = ViewMode::Search;
        app.focus = FocusPane::List;
        app.current_query = "晴天".into();
        app.page = 10;
        app.selected = 28;
        app.searching = false;
        let cmds = press_code(&mut app, KeyCode::PageDown, area);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, AppCommand::Search { page: 11, .. })),
            "第 10 页满 30 条结果且光标接近底部时仍应请求第 11 页"
        );
    }
}
