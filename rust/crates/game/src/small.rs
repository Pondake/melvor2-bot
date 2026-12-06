//! Small numbers OCR skips or misreads, ported from `bot/game.py` (`sentence_read`, `soft_number`,
//! `read_small_number`, `parse_amount`).
//!
//! OCR skips a short lone number and reads "/ 45" as "1 45". Set between two words ("Count 45 left")
//! the same glyphs come back right. Soft edges matter: a hard black-and-white mask of 9 px digits
//! turned "40,000" into "4-0n", the same digits with their anti-aliasing read right every time.

use std::sync::LazyLock;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use image::{Rgb, RgbImage, imageops};
use melvor_ocr::Ocr;
use melvor_window::FrameSource;
use regex::Regex;

use crate::Game;

/// How strongly each pixel belongs to the glyphs, 0..1, row by row.
#[derive(Clone, Debug)]
pub struct Ink {
    pub w: usize,
    pub h: usize,
    pub data: Vec<f32>,
}

impl Ink {
    pub fn new(w: usize, h: usize) -> Self {
        Self { w, h, data: vec![0.0; w * h] }
    }

    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.w + x]
    }

    /// Columns `x0..x1` only.
    pub fn columns(&self, x0: usize, x1: usize) -> Ink {
        let mut out = Ink::new(x1 - x0, self.h);
        for y in 0..self.h {
            for x in x0..x1 {
                out.data[y * out.w + x - x0] = self.at(x, y);
            }
        }
        out
    }

    /// Columns holding any pixel above `level`.
    pub fn used_columns(&self, level: f32) -> Vec<usize> {
        (0..self.w).filter(|&x| (0..self.h).any(|y| self.at(x, y) > level)).collect()
    }

    /// Build from a crop: `f(r, g, b)` gives the ink of one pixel.
    pub fn from_crop(img: &RgbImage, x: i32, y: i32, w: i32, h: i32, f: impl Fn(f32, f32, f32) -> f32) -> Option<Ink> {
        let (iw, ih) = (img.width() as i32, img.height() as i32);
        let (x0, y0) = (x.max(0), y.max(0));
        let (x1, y1) = ((x + w).min(iw), (y + h).min(ih));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let mut ink = Ink::new((x1 - x0) as usize, (y1 - y0) as usize);
        for yy in y0..y1 {
            for xx in x0..x1 {
                let p = img.get_pixel(xx as u32, yy as u32);
                ink.data[(yy - y0) as usize * ink.w + (xx - x0) as usize] = f(p[0] as f32, p[1] as f32, p[2] as f32);
            }
        }
        Some(ink)
    }
}

/// White text with its soft edges: bright and unsaturated (`soft_number`, the white "/ need").
pub fn white_ink(r: f32, g: f32, b: f32) -> f32 {
    let (lo, hi) = (r.min(g).min(b), r.max(g).max(b));
    if hi - lo < 60.0 { ((lo - 70.0) / 150.0).clamp(0.0, 1.0) } else { 0.0 }
}

static FONT: LazyLock<Option<FontVec>> = LazyLock::new(|| {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let bytes = std::fs::read(std::path::Path::new(&windir).join(r"Fonts\segoeuib.ttf")).ok()?;
    FontVec::try_from_vec(bytes).ok()
});

const PAPER: [f32; 3] = [205.0, 190.0, 160.0];
const PEN: [f32; 3] = [60.0, 50.0, 40.0];

fn blend(alpha: f32) -> Rgb<u8> {
    let a = alpha.clamp(0.0, 1.0);
    Rgb(std::array::from_fn(|i| (PAPER[i] * (1.0 - a) + PEN[i] * a) as u8))
}

/// Draw `text` with its ascender line at `top`; returns the x after the last glyph.
fn draw_text(canvas: &mut RgbImage, font: &FontVec, scale: PxScale, x: f32, top: f32, text: &str) -> f32 {
    let scaled = font.as_scaled(scale);
    let baseline = top + scaled.ascent();
    let mut caret = x;
    for ch in text.chars() {
        let glyph = scaled.scaled_glyph(ch);
        let advance = scaled.h_advance(glyph.id);
        let glyph = ab_glyph::Glyph { position: point(caret, baseline), ..glyph };
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let (px, py) = (bounds.min.x as i32 + gx as i32, bounds.min.y as i32 + gy as i32);
                if px >= 0 && py >= 0 && (px as u32) < canvas.width() && (py as u32) < canvas.height() {
                    let old = canvas.get_pixel(px as u32, py as u32);
                    let before = (PAPER[0] - old[0] as f32) / (PAPER[0] - PEN[0]);
                    *canvas.get_pixel_mut(px as u32, py as u32) = blend(before.max(cov));
                }
            });
        }
        caret += advance;
    }
    caret
}

/// Glyph heights (px) `sentence_read` tries in turn: OCR sometimes drops a long number ("10,000,000") or a
/// short one ("2,000") at one size and reads it at another.
const SENTENCE_SIZES: [(u32, f64, f32); 10] = [
    (44, 2.0, 1.0),
    (34, 2.0, 1.0),
    (54, 2.0, 1.0),
    (28, 2.0, 1.0),
    (44, 3.0, 1.0),
    (44, 2.0, 0.6),
    (34, 2.0, 0.6),
    (54, 2.0, 0.6),
    (44, 2.0, 1.6),
    (34, 2.0, 1.6),
];

/// Raw text of some glyphs, read inside a rendered sentence ("Count <glyphs> left"). The first size that
/// gives something with a digit in it wins.
pub fn sentence_read(ocr: &Ocr, ink: &Ink) -> Option<String> {
    let mut last = None;
    for (size, ocr_scale, gamma) in SENTENCE_SIZES {
        let read = sentence_read_at(ocr, ink, size, ocr_scale, gamma);        if read.as_deref().is_some_and(|t| t.chars().any(|c| c.is_ascii_digit())) {
            return read;
        }
        last = last.or(read);
    }
    last
}

fn sentence_read_at(ocr: &Ocr, ink: &Ink, size: u32, ocr_scale: f64, gamma: f32) -> Option<String> {
    static BETWEEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Count\s*(.+?)\s*left").unwrap());
    let font = FONT.as_ref()?;
    // Trim to the glyphs plus one pixel.
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
    for y in 0..ink.h {
        for x in 0..ink.w {
            if ink.at(x, y) > 0.35 {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
        }
    }
    if x0 == usize::MAX {
        return None;
    }
    let (x0, y0) = (x0.saturating_sub(1), y0.saturating_sub(1));
    let (x1, y1) = ((x1 + 2).min(ink.w), (y1 + 2).min(ink.h));
    let mut glyph = RgbImage::new((x1 - x0) as u32, (y1 - y0) as u32);
    for y in y0..y1 {
        for x in x0..x1 {
            glyph.put_pixel((x - x0) as u32, (y - y0) as u32, blend(ink.at(x, y).clamp(0.0, 1.0).powf(gamma)));
        }
    }
    let gw = (glyph.width() * size / glyph.height()).max(1);
    let glyph = imageops::resize(&glyph, gw, size, imageops::FilterType::Lanczos3);

    // PIL's truetype size is the em size in pixels.
    let em = (size as f32 * 1.25).trunc();
    let scale = PxScale::from(em * font.height_unscaled() / font.units_per_em().unwrap_or(2048.0));
    let scaled = font.as_scaled(scale);
    let mut canvas = RgbImage::from_pixel(gw + 420, size + 40, blend(0.0));
    draw_text(&mut canvas, font, scale, 15.0, 8.0, "Count");
    let space: f32 = "Count ".chars().map(|c| scaled.h_advance(scaled.glyph_id(c))).sum();
    let gx = 20 + space as u32;
    // The glyph's top on the top of a "0", as PIL's `font.getbbox("0")[1]` places it.
    let zero_top = font
        .outline_glyph(scaled.scaled_glyph('0'))
        .map_or(0.0, |o| o.px_bounds().min.y + scaled.ascent());
    let gy = 8 + zero_top.max(0.0) as u32;
    imageops::overlay(&mut canvas, &glyph, gx as i64, gy as i64);
    draw_text(&mut canvas, font, scale, (gx + gw + 12) as f32, 8.0, "left");
    let lines = ocr.read(&canvas, None, ocr_scale).ok()?;
    let text = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
    BETWEEN.captures(&text).map(|c| c[1].to_string())
}

/// Look-alike letters OCR gives for digits.
fn digit_lookalikes(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'O' | 'o' | 'Q' | 'D' => '0',
            'I' | 'l' | '|' => '1',
            'S' | 's' => '5',
            'B' => '8',
            other => other,
        })
        .collect()
}

/// Amount as the game prints it: "1,234" is 1234 and "1.32K" is 1320.
pub fn parse_amount(text: &str) -> Option<i64> {
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*([\d,.]+)\s*([KkMm]?)\s*$").unwrap());
    let c = AMOUNT.captures(text)?;
    let digits = &c[1];
    let mult = match c[2].to_ascii_lowercase().as_str() {
        "k" => 1_000.0,
        "m" => 1_000_000.0,
        _ => 1.0,
    };
    if mult > 1.0 {
        let v: f64 = digits.replace(',', "").parse().ok()?;
        Some((v * mult) as i64)
    } else {
        digits.replace([',', '.'], "").parse().ok()
    }
}

/// Amount ("45", "15,000", "4.13K") of some glyphs, read with `sentence_read`.
pub fn sentence_amount(ocr: &Ocr, ink: &Ink) -> Option<i64> {
    static FRONT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^\dOoQDIl|SsB]+").unwrap());
    let raw = sentence_read(ocr, ink)?;
    let raw = FRONT.replace(&raw, ""); // an icon edge in front reads as ":" or a letter
    parse_amount(&digit_lookalikes(&raw).replace(' ', ""))
}

/// The first run of columns of `cols` (sorted), ending at a gap wider than `gap`.
fn first_run(cols: &[usize], gap: i32) -> Option<(usize, usize)> {
    let first = *cols.first()?;
    let mut end = first;
    for &c in &cols[1..] {
        if c as i32 - end as i32 > gap {
            break;
        }
        end = c;
    }
    Some((first, end))
}

impl<S: FrameSource> Game<S> {
    pub(crate) fn frame(&mut self) -> anyhow::Result<RgbImage> {
        match &self.img {
            Some(img) => Ok(img.clone()),
            None => self.snap(),
        }
    }

    /// A small white number at a known spot (last frame), read with its soft edges. Only the first
    /// run of glyph columns counts: after a gap wider than `gap` px comes something else.
    pub fn soft_number(&mut self, x: i32, y: i32, w: i32, h: i32, gap: f64) -> anyhow::Result<Option<i64>> {
        let img = self.frame()?;
        let Some(white) = Ink::from_crop(&img, x, y, w, h, white_ink) else { return Ok(None) };
        let gap = self.px(gap)?;
        let Some((a, b)) = first_run(&white.used_columns(0.5), gap) else { return Ok(None) };
        Ok(sentence_amount(&self.ocr, &white.columns(a, b + 1)))
    }

    /// A lone small number (OCR skips a single digit on its own), read inside a rendered sentence.
    /// `light`: white digits on a dark background.
    pub fn read_small_number(&mut self, x: i32, y: i32, w: i32, h: i32, light: bool, gap: f64) -> anyhow::Result<Option<i64>> {
        let img = self.frame()?;
        let ink = if light {
            // Light text is near-white and unsaturated; that keeps coloured icon pixels out.
            Ink::from_crop(&img, x, y, w, h, |r, g, b| {
                let (lo, hi) = (r.min(g).min(b), r.max(g).max(b));
                if lo > 150.0 && hi - lo < 40.0 { 1.0 } else { 0.0 }
            })
        } else {
            Ink::from_crop(&img, x, y, w, h, |r, g, b| (r + g + b) / 3.0).map(|mut gray| {
                let top = gray.data.iter().cloned().fold(f32::MIN, f32::max);
                for v in gray.data.iter_mut() {
                    *v = if *v < top - 60.0 { 1.0 } else { 0.0 };
                }
                gray
            })
        };
        let Some(ink) = ink else { return Ok(None) };
        let gap = self.px(gap)?;
        let Some((a, b)) = first_run(&ink.used_columns(0.5), gap) else { return Ok(None) };
        let Some(raw) = sentence_read(&self.ocr, &ink.columns(a, b + 1)) else { return Ok(None) };
        let digits = digit_lookalikes(&raw).replace([' ', ','], "");
        Ok(if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) { digits.parse().ok() } else { None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_like_python() {
        assert_eq!(parse_amount("1,234"), Some(1234));
        assert_eq!(parse_amount("1.32K"), Some(1320));
        assert_eq!(parse_amount(" 2M "), Some(2_000_000));
        assert_eq!(parse_amount("abc"), None);
    }

    /// Draw "40,000" in white on dark, cut it out as ink and read it back.
    #[test]
    fn reads_a_rendered_number() {
        let Some(font) = FONT.as_ref() else { return };
        let ocr = Ocr::new().unwrap();
        for text in ["0", "7", "45", "40,000"] {
            let scale = PxScale::from(14.0 * font.height_unscaled() / font.units_per_em().unwrap());
            let mut img = RgbImage::from_pixel(80, 20, Rgb([205, 190, 160]));
            draw_text(&mut img, font, scale, 2.0, 1.0, text);
            let ink = Ink::from_crop(&img, 0, 0, 80, 20, |r, _, _| ((205.0 - r) / 145.0).clamp(0.0, 1.0)).unwrap();
            assert_eq!(sentence_amount(&ocr, &ink), Some(text.replace(',', "").parse().unwrap()), "{text}");
        }
    }
}
