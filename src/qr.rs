//! 本地二维码生成与终端渲染（不依赖上游返回的二维码图片，支持 Nerd Font 无关环境）。

use crate::error::{Error, Result};
use qrcode::{Color, QrCode};

/// 生成二维码布尔矩阵，`true` 表示深色模块；四周包含 `quiet_zone` 宽的白边。
pub fn qr_matrix(content: &str, quiet_zone: usize) -> Result<Vec<Vec<bool>>> {
    let code = QrCode::new(content.as_bytes())
        .map_err(|e| Error::InvalidArgument(format!("二维码编码失败：{e}")))?;
    let width = code.width();
    let colors = code.into_colors();
    let total = width + quiet_zone * 2;
    let mut grid = vec![vec![false; total]; total];
    for y in 0..width {
        for x in 0..width {
            grid[y + quiet_zone][x + quiet_zone] =
                matches!(colors[y * width + x], Color::Dark);
        }
    }
    Ok(grid)
}

/// CLI 渲染：用 ANSI 显式前景/背景色配合 `▀` 半块字符，保证在深色或浅色终端下都是
/// 「深色模块在浅底上」的正向二维码，手机扫码识别率最高。
pub fn render_qr_ansi(content: &str) -> Result<String> {
    let grid = qr_matrix(content, 2)?;
    let mut out = String::new();
    let rows = grid.len();
    let mut y = 0;
    while y < rows {
        out.push_str("\x1b[0m");
        for x in 0..grid[y].len() {
            let top_dark = grid[y][x];
            let bot_dark = if y + 1 < rows { grid[y + 1][x] } else { false };
            // fg 控制上半块颜色，bg 控制下半块颜色
            let fg = if top_dark { 30 } else { 97 };
            let bg = if bot_dark { 40 } else { 107 };
            out.push_str(&format!("\x1b[{fg};{bg}m▀"));
        }
        out.push_str("\x1b[0m\n");
        y += 2;
    }
    Ok(out)
}

/// 纯文本回退（无 ANSI 色）：`█` 表示深色模块，` ` 表示浅色模块。
pub fn render_qr_plain(content: &str) -> Result<String> {
    let grid = qr_matrix(content, 2)?;
    let mut out = String::new();
    for row in grid {
        for cell in row {
            out.push_str(if cell { "██" } else { "  " });
        }
        out.push('\n');
    }
    Ok(out)
}

/// 将二维码保存为 PNG 图片文件（方便终端字体不理想时扫码）。
pub fn save_qr_png(content: &str, path: &std::path::Path) -> Result<()> {
    let grid = qr_matrix(content, 4)?;
    let scale = 8usize;
    let side = grid.len() * scale;
    let mut buf = image::ImageBuffer::<image::Luma<u8>, Vec<u8>>::from_pixel(
        side as u32,
        side as u32,
        image::Luma([255u8]),
    );
    for (y, row) in grid.iter().enumerate() {
        for (x, &dark) in row.iter().enumerate() {
            if dark {
                for dy in 0..scale {
                    for dx in 0..scale {
                        buf.put_pixel(
                            (x * scale + dx) as u32,
                            (y * scale + dy) as u32,
                            image::Luma([0u8]),
                        );
                    }
                }
            }
        }
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io_path(parent, e))?;
        }
    }
    image::save_buffer(path, buf.as_raw(), side as u32, side as u32, image::ColorType::L8)
        .map_err(|e| Error::Tag(format!("保存二维码 PNG 失败：{e}")))?;
    Ok(())
}

pub fn qr_login_url(key: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(key.trim().as_bytes()).collect();
    format!("https://h5.kugou.com/apps/loginQRCode/html/index.html?qrcode={encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_is_square_and_renderers_produce_output() {
        let url = qr_login_url("test-key-123");
        assert!(url.starts_with("https://h5.kugou.com/"));
        assert!(url.contains("qrcode=test-key-123"));
        let m = qr_matrix(&url, 2).unwrap();
        assert!(m.len() > 20);
        assert_eq!(m.len(), m[0].len());
        assert!(m.iter().flatten().any(|&b| b) && m.iter().flatten().any(|&b| !b));
        let plain = render_qr_plain(&url).unwrap();
        assert!(plain.contains('█'));
        let ansi = render_qr_ansi(&url).unwrap();
        assert!(ansi.contains("\x1b[0m"));
    }
}
