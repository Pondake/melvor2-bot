//! The bot's "M" icon (window, taskbar, shortcut), drawn as `icon_image` in `bot/autostart.py` does:
//! a green rounded square with a white Segoe UI Semibold "M".

use std::path::Path;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use image::{Rgba, RgbaImage};

/// The window's green (Python `gui.GREEN`).
const GREEN: [u8; 3] = [0x1e, 0x87, 0x4b];

/// Coverage (0..1) of a rounded rectangle at pixel centre (x, y), with one pixel of soft edge.
fn rounded_cover(x: f32, y: f32, lo: f32, hi: f32, r: f32) -> f32 {
    let cx = x.clamp(lo + r, hi - r);
    let cy = y.clamp(lo + r, hi - r);
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    (r - d + 0.5).clamp(0.0, 1.0)
}

pub fn icon_image(size: u32) -> RgbaImage {
    let s = size as f32;
    let (lo, hi) = ((size / 32) as f32, s - 1.0 - (size / 32) as f32);
    let r = s * 7.0 / 32.0;
    let mut im = RgbaImage::from_fn(size, size, |x, y| {
        let a = rounded_cover(x as f32 + 0.5, y as f32 + 0.5, lo, hi + 1.0, r);
        Rgba([GREEN[0], GREEN[1], GREEN[2], (a * 255.0).round() as u8])
    });
    let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into())).join("Fonts");
    let Some(font) = std::fs::read(dir.join("seguisb.ttf")).ok().and_then(|b| FontVec::try_from_vec(b).ok()) else {
        return im;
    };
    let scale = PxScale::from(s * 5.0 / 8.0);
    let scaled = font.as_scaled(scale);
    let glyph = scaled.scaled_glyph('M');
    let Some(outlined) = font.outline_glyph(glyph.clone()) else { return im };
    let b = outlined.px_bounds();
    // Centred on (size/2, size*15/32), as PIL's anchor "mm".
    let (dx, dy) = (s / 2.0 - (b.min.x + b.max.x) / 2.0, s * 15.0 / 32.0 - (b.min.y + b.max.y) / 2.0);
    let glyph = ab_glyph::Glyph { position: point(dx, dy), ..glyph };
    if let Some(outlined) = font.outline_glyph(glyph) {
        let b = outlined.px_bounds();
        outlined.draw(|gx, gy, c| {
            let (x, y) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
            if x >= 0 && y >= 0 && (x as u32) < size && (y as u32) < size {
                let p = im.get_pixel_mut(x as u32, y as u32);
                for i in 0..3 {
                    p.0[i] = (p.0[i] as f32 + (255.0 - p.0[i] as f32) * c).round() as u8;
                }
            }
        });
    }
    im
}

/// The window icon for eframe.
pub fn window_icon() -> eframe::egui::IconData {
    let im = icon_image(64);
    eframe::egui::IconData { width: im.width(), height: im.height(), rgba: im.into_raw() }
}

/// An .ico with PNG entries (16 to 256 px), for shortcuts.
pub fn write_ico(path: &Path) -> anyhow::Result<()> {
    let sizes = [16u32, 24, 32, 48, 64, 256];
    let mut pngs = Vec::new();
    for s in sizes {
        let mut buf = std::io::Cursor::new(Vec::new());
        icon_image(s).write_to(&mut buf, image::ImageFormat::Png)?;
        pngs.push(buf.into_inner());
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, png) in sizes.iter().zip(&pngs) {
        let dim = if *s >= 256 { 0 } else { *s as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0, 1, 0, 32, 0]);
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        out.extend_from_slice(png);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, out)?;
    Ok(())
}
