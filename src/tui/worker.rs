//! 后台任务运行时：搜索、防抖预览（权益/歌词/封面）、扫码登录、账号会员查询与并发下载。
//!
//! 所有结果通过 `mpsc::UnboundedSender<AppEvent>` 非阻塞发回主循环，绝不阻塞 UI 渲染线程。

use crate::api::{KugouClient, QrEvent};
use crate::downloader::{JobOverrides, TaskLimiter, download_one};
use crate::error::{Error, Result};
use crate::lyric::fetch_lyrics_for_song;
use crate::metadata::{CoverData, fetch_cover_best};
use crate::model::Song;
use crate::tui::state::{AppEvent, RgbPreview};
use image::imageops::FilterType;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct WorkerContext {
    pub client: Arc<KugouClient>,
    pub tx: UnboundedSender<AppEvent>,
    api_sem: Arc<Semaphore>,
    limiter: Arc<TaskLimiter>,
}

impl WorkerContext {
    pub fn new(
        client: Arc<KugouClient>,
        tx: UnboundedSender<AppEvent>,
        concurrency: usize,
    ) -> Self {
        let limiter = Arc::new(TaskLimiter::new(concurrency));
        Self {
            client,
            tx,
            api_sem: Arc::new(Semaphore::new(5)),
            limiter,
        }
    }

    pub fn spawn_search(&self, id: u64, query: String, page: u32) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let sem = self.api_sem.clone();
        tokio::spawn(async move {
            let result = async {
                let _permit = sem
                    .acquire_owned()
                    .await
                    .map_err(|_| "任务调度器已关闭".to_string())?;
                client
                    .search(&query, page, 30)
                    .await
                    .map_err(|e| e.to_string())
            }
            .await;
            let _ = tx.send(AppEvent::SearchResult {
                id,
                query,
                page,
                result,
            });
        });
    }

    pub fn spawn_preview(&self, key: String, song: Song, epoch: u64) {
        // 1) 音质权益
        {
            let client = self.client.clone();
            let tx = self.tx.clone();
            let sem = self.api_sem.clone();
            let song = song.clone();
            let key = key.clone();
            tokio::spawn(async move {
                let result = async {
                    let _permit = sem
                        .acquire_owned()
                        .await
                        .map_err(|_| "预览调度器已关闭".to_string())?;
                    client
                        .privilege(&song, None)
                        .await
                        .map_err(|e| e.to_string())
                }
                .await;
                let _ = tx.send(AppEvent::PrivilegeLoaded { key, epoch, result });
            });
        }
        // 2) 歌词（严格选优与时长/版本身份校验）
        {
            let client = self.client.clone();
            let tx = self.tx.clone();
            let sem = self.api_sem.clone();
            let song = song.clone();
            let key = key.clone();
            tokio::spawn(async move {
                let result = async {
                    let _permit = sem
                        .acquire_owned()
                        .await
                        .map_err(|_| "预览调度器已关闭".to_string())?;
                    fetch_lyrics_for_song(&client, &song, false)
                        .await
                        .map_err(|e| e.to_string())
                }
                .await;
                let _ = tx.send(AppEvent::LyricsLoaded { key, epoch, result });
            });
        }
        // 3) 封面（解码并预缩放为半块像素矩阵）
        {
            let client = self.client.clone();
            let tx = self.tx.clone();
            let sem = self.api_sem.clone();
            tokio::spawn(async move {
                let result = async {
                    let _permit = sem
                        .acquire_owned()
                        .await
                        .map_err(|_| "预览调度器已关闭".to_string())?;
                    let cover = fetch_cover_best(&client, &song)
                        .await
                        .map_err(|e| e.to_string())?;
                    tokio::task::spawn_blocking(move || cover_data_to_rgb_preview(&cover, 32, 52))
                        .await
                        .map_err(|e| format!("封面缩放任务异常：{e}"))?
                        .map_err(|e| e.to_string())
                }
                .await;
                let _ = tx.send(AppEvent::CoverLoaded { key, epoch, result });
            });
        }
    }

    pub fn spawn_account_refresh(&self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = async {
                let sess = client
                    .session
                    .snapshot(client.platform())
                    .map_err(|e| e.to_string())?;
                let logged_in = sess.is_logged_in();
                let vip = client.union_vip().await.map_err(|e| e.to_string())?;
                Ok((logged_in, sess.userid, vip))
            }
            .await;
            let _ = tx.send(AppEvent::AccountLoaded { result });
        });
    }

    pub fn spawn_logout(&self) {
        let client = self.client.clone();
        tokio::spawn(async move {
            let _ = client.session.clear_platform(client.platform());
        });
    }

    pub fn spawn_login(&self, cancel: CancellationToken) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let tx_cb = tx.clone();
            let fut = client.login_qr(Duration::from_secs(180), move |ev: QrEvent| {
                let _ = tx_cb.send(AppEvent::QrEvent(ev));
            });
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = tx.send(AppEvent::LoginFinished {
                        result: Err("已取消扫码登录".into()),
                        cancelled: true,
                    });
                }
                res = fut => {
                    match res {
                        Ok(sess) => {
                            let vip = client.union_vip().await.ok();
                            let cancelled = cancel.is_cancelled();
                            let _ = tx.send(AppEvent::LoginFinished {
                                result: if cancelled { Err("已取消扫码登录".into()) } else { Ok((sess, vip)) },
                                cancelled,
                            });
                        }
                        Err(e) => {
                            let cancelled = cancel.is_cancelled();
                            let _ = tx.send(AppEvent::LoginFinished {
                                result: Err(e.to_string()),
                                cancelled,
                            });
                        }
                    }
                }
            }
        });
    }

    pub fn spawn_download(
        &self,
        task_id: u64,
        song: Song,
        ov: JobOverrides,
        cancel: CancellationToken,
    ) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let limiter = self.limiter.clone();
        tokio::spawn(async move {
            // 等待并发额度时也可被取消，避免取消排队任务后仍进入下载。
            let permit = tokio::select! {
                _ = cancel.cancelled() => None,
                p = limiter.acquire_owned() => Some(p),
            };
            let Some(_permit) = permit else {
                let _ = tx.send(AppEvent::DownloadFinished {
                    task_id,
                    result: Err("已取消".into()),
                    cancelled: true,
                });
                return;
            };
            if cancel.is_cancelled() {
                let _ = tx.send(AppEvent::DownloadFinished {
                    task_id,
                    result: Err("已取消".into()),
                    cancelled: true,
                });
                return;
            }

            let tx_cb = tx.clone();
            let cb = move |ev| {
                let _ = tx_cb.send(AppEvent::DownloadProgress { task_id, event: ev });
            };
            let res = download_one(&client, &song, &ov, &cb, &cancel).await;
            let cancelled = cancel.is_cancelled() || matches!(res, Err(Error::Cancelled));
            let mapped = if cancelled {
                Err("已取消".to_string())
            } else {
                res.map_err(|e| e.to_string())
            };
            let _ = tx.send(AppEvent::DownloadFinished {
                task_id,
                result: mapped,
                cancelled,
            });
        });
    }
}

/// 将已验证的封面图片等比缩放为终端半块像素矩阵（每个像素视觉上接近正方形）。
pub fn cover_data_to_rgb_preview(
    cover: &CoverData,
    max_cols: u16,
    max_px_rows: u16,
) -> Result<RgbPreview> {
    let img = image::load_from_memory(&cover.bytes)
        .map_err(|e| Error::Tag(format!("封面解码失败：{e}")))?;
    let (ow, oh) = (img.width().max(1), img.height().max(1));
    let mut cols = max_cols.max(2) as u32;
    let mut rows = ((cols as f64) * (oh as f64) / (ow as f64)).round().max(1.0) as u32;
    if rows > max_px_rows.max(2) as u32 {
        rows = max_px_rows.max(2) as u32;
        cols = ((rows as f64) * (ow as f64) / (oh as f64))
            .round()
            .clamp(1.0, max_cols.max(2) as f64) as u32;
    }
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
        let mut buf = image::RgbImage::new(400, 200);
        for y in 0..200 {
            for x in 0..400 {
                buf.put_pixel(x, y, image::Rgb([x as u8, y as u8, 128]));
            }
        }
        let mut png = std::io::Cursor::new(Vec::new());
        buf.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let bytes = png.into_inner();
        let cover = CoverData {
            bytes,
            mime: "image/png",
            width: 400,
            height: 200,
        };
        let preview = cover_data_to_rgb_preview(&cover, 30, 52).unwrap();
        assert!(preview.cols <= 30);
        assert!(preview.rows <= 52);
        assert_eq!(
            preview.rgb.len(),
            preview.cols as usize * preview.rows as usize * 3
        );
        // 2:1 原图 -> 像素高度约为宽度的一半
        assert!((preview.rows as f32 - preview.cols as f32 * 0.5).abs() <= 1.5);
        assert_eq!((preview.orig_width, preview.orig_height), (400, 200));
    }
}
