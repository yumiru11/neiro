//! 本地二维码生成与终端渲染（不依赖上游返回的二维码图片，支持 Nerd Font 无关环境）。

use crate::error::{Error, Result};
use crate::tf;
use qrcode::{Color, QrCode};

/// 生成二维码布尔矩阵，`true` 表示深色模块；四周包含 `quiet_zone` 宽的白边。
pub fn qr_matrix(content: &str, quiet_zone: usize) -> Result<Vec<Vec<bool>>> {
    let code = QrCode::new(content.as_bytes())
        .map_err(|e| Error::InvalidArgument(tf!("domain.qr.encode_failed", "error" => e)))?;
    let width = code.width();
    let colors = code.into_colors();
    let total = width + quiet_zone * 2;
    let mut grid = vec![vec![false; total]; total];
    for y in 0..width {
        for x in 0..width {
            grid[y + quiet_zone][x + quiet_zone] = matches!(colors[y * width + x], Color::Dark);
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
        for (x, &top_dark) in grid[y].iter().enumerate() {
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
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| Error::io_path(parent, e))?;

    // 先在内存编码，再写同目录临时文件原子替换，避免覆盖途中失败留下半张图或直接写穿符号链接
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageLuma8(buf)
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| Error::Tag(tf!("domain.qr.png_save_failed", "error" => e)))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| Error::io_path(parent, e))?;
    {
        use std::io::Write;
        tmp.write_all(png.get_ref())
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(|e| Error::io_path(tmp.path(), e))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| Error::io_path(tmp.path(), e))?;
    }
    tmp.persist(path)
        .map_err(|e| Error::io_path(path, e.error))?;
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

    #[cfg(unix)]
    #[test]
    fn save_qr_png_writes_private_0600_and_replaces_loose_existing_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/qr.png");
        let url = qr_login_url("perm-test-key");
        save_qr_png(&url, &path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "新建二维码 PNG 权限应为 0600，实际 {mode:o}");

        // 预先存在 0644 普通文件时，重存也应原子替换为 0600 且内容仍是有效 PNG
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_qr_png(&url, &path).unwrap();
        let data = std::fs::read(&path).unwrap();
        assert!(data.starts_with(b"\x89PNG\r\n\x1a\n"));
        let mode_after = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode_after, 0o600,
            "覆盖重存后二维码 PNG 权限仍应为 0600，实际 {mode_after:o}"
        );
        let entries = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(entries, 1, "目录中不应残留临时文件");
    }
}
