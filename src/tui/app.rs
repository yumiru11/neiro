//! TUI 事件循环：Tokio 多线程运行时上驱动 crossterm EventStream、worker 通道、定时器与信号处理。

use crate::api::KugouClient;
use crate::config::AppConfig;
use crate::error::{Error, Result};
use crate::session::SessionStore;
use crate::t;
use crate::tui::state::{App, AppCommand, AppEvent};
use crate::tui::term::TerminalGuard;
use crate::tui::ui;
use crate::tui::worker::WorkerContext;
use crossterm::event::{Event, EventStream};
use futures_util::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use std::io::Stdout;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

struct LoopRuntime {
    workers: WorkerContext,
    login_cancel: Option<CancellationToken>,
    signal_tasks: Vec<JoinHandle<()>>,
}

impl LoopRuntime {
    fn execute(&mut self, cmd: AppCommand, app: &mut App, guard: &mut TerminalGuard) {
        match cmd {
            AppCommand::Search { id, query, page } => {
                if !query.trim().is_empty() {
                    self.workers.spawn_search(id, query, page);
                }
            }
            AppCommand::LoadPreview { key, song, epoch } => {
                self.workers.spawn_preview(key, song, epoch);
            }
            AppCommand::Enqueue { songs, overrides } => {
                let ids = app.enqueue_songs(songs, &overrides);
                for id in ids {
                    if let Some(task) = app.queue.iter().find(|t| t.id == id) {
                        self.workers.spawn_download(
                            id,
                            task.song.clone(),
                            task.ov.clone(),
                            task.cancel.clone(),
                        );
                    }
                }
            }
            AppCommand::StartLogin { id } => {
                if let Some(old) = self.login_cancel.take() {
                    old.cancel();
                }
                let token = CancellationToken::new();
                self.login_cancel = Some(token.clone());
                self.workers.spawn_login(id, token);
            }
            AppCommand::Logout { id } => self.workers.spawn_logout(id),
            AppCommand::RefreshAccount { after_login } => {
                app.account_generation = app.account_generation.wrapping_add(1);
                app.account_loading = app.logged_in;
                self.workers
                    .spawn_account_refresh(app.account_generation, after_login);
            }
            AppCommand::SetMouseCapture(on) => {
                guard.set_mouse_capture(on);
            }
        }
    }

    async fn cleanup(&mut self, rx: &mut Receiver<AppEvent>) {
        if let Some(tok) = self.login_cancel.take() {
            tok.cancel();
        }
        self.workers.cancel_requests();
        rx.close();
        for task in &self.signal_tasks {
            task.abort();
        }
        let tasks = &mut self.workers.tasks;
        if tokio::time::timeout(Duration::from_secs(5), async {
            while tasks.join_next().await.is_some() {}
        })
        .await
        .is_err()
        {
            tasks.shutdown().await;
        }
    }
}

pub async fn run_tui(
    cfg: AppConfig,
    session_path: PathBuf,
    initial_query: Option<String>,
) -> Result<()> {
    let session = Arc::new(SessionStore::open(session_path)?);
    let client = Arc::new(KugouClient::new(cfg.clone(), cfg.platform, session)?);
    run_with_client(client, initial_query).await
}

pub(crate) async fn run_with_client(
    client: Arc<KugouClient>,
    initial_query: Option<String>,
) -> Result<()> {
    let cfg = client.cfg.clone();
    let (tx, rx) = channel::<AppEvent>(128);

    let (mut guard, mut terminal) = TerminalGuard::setup(false)?;
    let run_result = run_loop_inner(
        cfg,
        client,
        tx,
        rx,
        &mut terminal,
        &mut guard,
        initial_query,
    )
    .await;

    // 无论正常退出还是中途出错，都先离开 raw/alternate screen 再恢复光标。
    drop(terminal);
    guard.restore();
    run_result
}

async fn run_loop_inner(
    cfg: AppConfig,
    client: Arc<KugouClient>,
    tx: Sender<AppEvent>,
    mut rx: Receiver<AppEvent>,
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    guard: &mut TerminalGuard,
    initial_query: Option<String>,
) -> Result<()> {
    let mut app = App::new(&cfg);
    if let Some(snap) = client.session.existing(client.platform())? {
        app.set_account_snapshot(snap.is_logged_in(), snap.userid);
    }

    // 信号兜底：外部 kill -INT / kill -TERM 也能优雅恢复终端并取消临时任务。
    let (sig_tx, mut sig_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let mut signal_tasks: Vec<JoinHandle<()>> = Vec::new();
    {
        let stx = sig_tx.clone();
        signal_tasks.push(tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                let _ = stx.send(());
            }
        }));
    }
    #[cfg(unix)]
    {
        let stx = sig_tx.clone();
        signal_tasks.push(tokio::spawn(async move {
            if let Ok(mut s) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                s.recv().await;
                let _ = stx.send(());
            }
        }));
    }
    drop(sig_tx);

    let mut rt = LoopRuntime {
        workers: WorkerContext::new(client, tx, cfg.concurrency),
        login_cancel: None,
        signal_tasks,
    };

    if app.logged_in {
        app.account_loading = true;
    }
    rt.workers
        .spawn_account_refresh(app.account_generation, false);

    if let Some(q) = initial_query.filter(|s| !s.trim().is_empty()) {
        app.search_input = q.trim().to_string();
        app.cursor = app.search_input.len();
        let cmd = app.start_search(q.trim().to_string(), 1);
        rt.execute(cmd, &mut app, guard);
    }

    let mut events = EventStream::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(120));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (w0, h0) = crossterm::terminal::size().unwrap_or((120, 32));
    let mut viewport = Rect::new(0, 0, w0, h0);
    let mut dirty = true;

    let loop_res: Result<()> = async {
        loop {
            if !app.login_busy
                && let Some(tok) = rt.login_cancel.take() {
                    tok.cancel();
                }
            if app.should_quit {
                app.cancel_all_tasks();
                break;
            }

            if let Some(cmd) = app.poll_preview_debounce(Instant::now()) {
                rt.execute(cmd, &mut app, guard);
                dirty = true;
            }
            if dirty {
                app.update_scroll(viewport);
                terminal
                    .draw(|f| ui::render(f, &app))
                    .map_err(|e| Error::Io {
                        path: "<tui draw>".into(),
                        source: e,
                    })?;
                dirty = false;
            }

            tokio::select! {
                ev = events.next() => {
                    match ev {
                        Some(Ok(event)) => {
                            dirty = true;
                            match event {
                                Event::Key(k) => {
                                    let cmds = app.handle_key(k, viewport);
                                    for c in cmds { rt.execute(c, &mut app, guard); }
                                }
                                Event::Paste(s) => {
                                    for c in app.handle_paste(&s) { rt.execute(c, &mut app, guard); }
                                }
                                Event::Mouse(m) if app.mouse_capture => {
                                    for c in app.handle_mouse(m, viewport) { rt.execute(c, &mut app, guard); }
                                }
                                Event::Resize(w, h) => {
                                    viewport = Rect::new(0, 0, w, h);
                                }
                                _ => {}
                            }
                        }
                        Some(Err(e)) => {
                            return Err(Error::Io { path: "<tty event>".into(), source: e });
                        }
                        None => {
                            app.should_quit = true;
                        }
                    }
                }
                ev = rx.recv() => {
                    match ev {
                        Some(first) => {
                            let mut cmds = app.apply_event(first);
                            for _ in 0..31 {
                                let Ok(next) = rx.try_recv() else { break; };
                                cmds.extend(app.apply_event(next));
                            }
                            for c in cmds {
                                rt.execute(c, &mut app, guard);
                            }
                            dirty = true;
                        }
                        None => { /* worker 通道关闭通常只在退出阶段 */ }
                    }
                }
                result = rt.workers.tasks.join_next(), if !rt.workers.tasks.is_empty() => {
                    if matches!(result, Some(Err(_))) {
                        app.status_message = t!("tui.status.worker_crashed");
                        dirty = true;
                    }
                }
                _ = ticker.tick() => {
                    app.spinner_tick = app.spinner_tick.wrapping_add(1);
                    dirty |= app.searching || app.login_busy || app.account_loading
                        || app.active_task_count() > 0 || !app.preview_inflight.is_empty();
                }
                Some(()) = sig_rx.recv() => {
                    app.handle_interrupt();
                    dirty = true;
                }
            }

            if app.should_quit {
                app.cancel_all_tasks();
                break;
            }
        }
        Ok(())
    }
    .await;

    app.cancel_all_tasks();
    rt.cleanup(&mut rx).await;
    loop_res
}
