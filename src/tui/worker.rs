//! TUI 后台任务及完成事件。

use crate::api::KugouClient;
use crate::downloader::{DownloadEvent, JobOverrides, TaskLimiter, download_one};
use crate::error::{Error, Result};
use crate::lyric::fetch_lyrics_for_song;
use crate::metadata::{CoverData, fetch_cover_best};
use crate::model::Song;
use crate::tui::state::{AppEvent, RgbPreview};
use crate::{t, tf};
use futures_util::FutureExt;
use image::imageops::FilterType;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub struct WorkerContext {
    pub tasks: JoinSet<()>,
    client: Arc<KugouClient>,
    tx: Sender<AppEvent>,
    limiter: Arc<TaskLimiter>,
    search: CancellationToken,
    preview: CancellationToken,
    account: CancellationToken,
}

impl WorkerContext {
    pub fn new(client: Arc<KugouClient>, tx: Sender<AppEvent>, concurrency: usize) -> Self {
        Self {
            tasks: JoinSet::new(),
            client,
            tx,
            limiter: Arc::new(TaskLimiter::new(concurrency)),
            search: CancellationToken::new(),
            preview: CancellationToken::new(),
            account: CancellationToken::new(),
        }
    }

    pub fn cancel_requests(&self) {
        self.search.cancel();
        self.preview.cancel();
        self.account.cancel();
    }

    pub fn spawn_search(&mut self, id: u64, query: String, page: u32) {
        self.search.cancel();
        self.search = CancellationToken::new();
        let cancel = self.search.clone();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.tasks.spawn(async move {
            let result = tokio::select! {
                _ = cancel.cancelled() => return,
                result = client.search(&query, page, crate::tui::state::SEARCH_PAGE_SIZE) => result.map_err(|e| e.to_string()),
            };
            let _ = tx
                .send(AppEvent::SearchResult {
                    id,
                    query,
                    page,
                    result,
                })
                .await;
        });
    }

    pub fn spawn_preview(&mut self, key: String, song: Song, epoch: u64) {
        self.preview.cancel();
        self.preview = CancellationToken::new();
        let cancel = self.preview.clone();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.tasks.spawn(async move {
            let privilege = async {
                let result = client
                    .privilege(&song, None)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx
                    .send(AppEvent::PrivilegeLoaded {
                        key: key.clone(),
                        epoch,
                        result,
                    })
                    .await;
            };
            let lyrics = async {
                let result = fetch_lyrics_for_song(&client, &song, false)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx
                    .send(AppEvent::LyricsLoaded {
                        key: key.clone(),
                        epoch,
                        result,
                    })
                    .await;
            };
            let cover = async {
                let result = async {
                    let cover = fetch_cover_best(&client, &song).await?;
                    tokio::task::spawn_blocking(move || cover_data_to_rgb_preview(&cover, 32, 52))
                        .await
                        .map_err(|e| Error::Tag(tf!("tui.error.cover_scale_task", "error" => e)))?
                }
                .await
                .map_err(|e| e.to_string());
                let _ = tx
                    .send(AppEvent::CoverLoaded {
                        key: key.clone(),
                        epoch,
                        result,
                    })
                    .await;
            };
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = async { tokio::join!(privilege, lyrics, cover); } => {}
            }
        });
    }

    pub fn spawn_account_refresh(&mut self, id: u64, after_login: bool) {
        self.account.cancel();
        self.account = CancellationToken::new();
        let cancel = self.account.clone();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.tasks.spawn(async move {
            let work = async {
                let sess = client
                    .session
                    .existing(client.platform())
                    .map_err(|e| e.to_string())?;
                let logged_in = sess.as_ref().is_some_and(|s| s.is_logged_in());
                let userid = sess.map_or(0, |s| s.userid);
                let vip = if logged_in {
                    client.union_vip().await.map_err(|e| e.to_string())?
                } else {
                    crate::model::AccountVipStatus::default()
                };
                Ok((logged_in, userid, vip))
            };
            let result = tokio::select! {
                _ = cancel.cancelled() => return,
                result = work => result,
            };
            let _ = tx
                .send(AppEvent::AccountLoaded {
                    id,
                    after_login,
                    result,
                })
                .await;
        });
    }

    pub fn spawn_logout(&mut self, id: u64) {
        self.account.cancel();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.tasks.spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                client.session.clear_platform(client.platform())
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|res| res.map(|_| ()).map_err(|e| e.to_string()));
            let _ = tx.send(AppEvent::LogoutFinished { id, result }).await;
        });
    }

    pub fn spawn_login(&mut self, id: u64, cancel: CancellationToken) {
        self.account.cancel();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.tasks.spawn(async move {
            let (qr_tx, mut qr_rx) = tokio::sync::mpsc::unbounded_channel();
            let login = client.login_qr(Duration::from_secs(180), move |event| {
                let _ = qr_tx.send(event);
            });
            tokio::pin!(login);
            let result = loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break Err(Error::Cancelled),
                    result = &mut login => break result,
                    Some(event) = qr_rx.recv() => {
                        if tx.send(AppEvent::QrEvent { id, event }).await.is_err() {
                            return;
                        }
                    }
                }
            };
            let cancelled = matches!(result, Err(Error::Cancelled));
            let result = result.map_err(|e| e.to_string());
            let _ = tx
                .send(AppEvent::LoginFinished {
                    id,
                    result,
                    cancelled,
                })
                .await;
        });
    }

    pub fn spawn_download(
        &mut self,
        task_id: u64,
        song: Song,
        ov: JobOverrides,
        cancel: CancellationToken,
    ) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let limiter = self.limiter.clone();
        self.tasks.spawn(async move {
            let work = async {
                let _permit = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    permit = limiter.acquire_owned() => permit,
                };
                let cb = {
                    let tx = tx.clone();
                    move |event: DownloadEvent| {
                        let _ = tx.try_send(AppEvent::DownloadProgress { task_id, event });
                    }
                };
                download_one(&client, &song, &ov, &cb, &cancel).await
            };
            let result = AssertUnwindSafe(work)
                .catch_unwind()
                .await
                .unwrap_or_else(|_| {
                    Err(Error::Verification(t!("tui.error.download_task_crashed")))
                });
            let cancelled = matches!(result, Err(Error::Cancelled));
            let _ = tx
                .send(AppEvent::DownloadFinished {
                    task_id,
                    result: result.map_err(|e| e.to_string()),
                    cancelled,
                })
                .await;
        });
    }
}

pub fn cover_data_to_rgb_preview(
    cover: &CoverData,
    max_cols: u16,
    max_px_rows: u16,
) -> Result<RgbPreview> {
    let img = image::load_from_memory(&cover.bytes)
        .map_err(|e| Error::Tag(tf!("tui.error.cover_decode_failed", "error" => e)))?;
    let (ow, oh) = (img.width().max(1), img.height().max(1));
    let scale = (f64::from(max_cols.max(1)) / f64::from(ow))
        .min(f64::from(max_px_rows.max(1)) / f64::from(oh))
        .min(1.0);
    let cols = (f64::from(ow) * scale).round().max(1.0) as u32;
    let rows = (f64::from(oh) * scale).round().max(1.0) as u32;
    let resized = img.resize_exact(cols, rows, FilterType::Triangle).to_rgb8();
    Ok(RgbPreview {
        cols: cols as u16,
        rows: rows as u16,
        orig_width: cover.width,
        orig_height: cover.height,
        rgb: resized.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_preview_preserves_aspect_and_bounds() {
        let img = image::RgbImage::new(400, 200);
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let cover = CoverData {
            bytes: png.into_inner(),
            mime: "image/png",
            width: 400,
            height: 200,
        };
        let preview = cover_data_to_rgb_preview(&cover, 30, 52).unwrap();
        assert_eq!((preview.cols, preview.rows), (30, 15));
        assert_eq!(preview.rgb.len(), 30 * 15 * 3);
        assert_eq!((preview.orig_width, preview.orig_height), (400, 200));
    }

    #[test]
    fn cover_preview_does_not_upscale_small_images() {
        let img = image::RgbImage::new(16, 10);
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let cover = CoverData {
            bytes: png.into_inner(),
            mime: "image/png",
            width: 16,
            height: 10,
        };
        let preview = cover_data_to_rgb_preview(&cover, 32, 52).unwrap();
        assert_eq!(
            (preview.cols, preview.rows),
            (16, 10),
            "小图不应放大导致模糊"
        );
    }
}
