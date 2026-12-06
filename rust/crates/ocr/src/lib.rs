//! Text recognition with the OCR engine built into Windows (`Windows.Media.Ocr`, no install).
//!
//! Same contract as `bot/ocr.py`: OCR an RGB image, optionally a region of it and enlarged by a
//! scale, and return text lines with boxes in source-image coordinates.

use anyhow::{Context, Result, anyhow};
use image::{RgbImage, imageops};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::HSTRING;

/// One line of text with its bounding box in source-image pixels.
#[derive(Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Line {
    pub fn cx(&self) -> i32 {
        self.x + self.w.div_euclid(2)
    }

    pub fn cy(&self) -> i32 {
        self.y + self.h.div_euclid(2)
    }
}

impl std::fmt::Debug for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Line({:?} @ {},{} {}x{})", self.text, self.x, self.y, self.w, self.h)
    }
}

/// A region of an image: x, y, width, height in pixels.
pub type Region = (i32, i32, i32, i32);

pub struct Ocr {
    engine: OcrEngine,
    max_dim: u32,
}

impl Ocr {
    /// English OCR (en-US, else en-GB, else the user's profile languages).
    pub fn new() -> Result<Self> {
        unsafe {
            // Already initialised (by us or the host) is fine; a different apartment is too for agile objects.
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let mut engine = None;
        for tag in ["en-US", "en-GB"] {
            let lang = Language::CreateLanguage(&HSTRING::from(tag))?;
            if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
                engine = OcrEngine::TryCreateFromLanguage(&lang).ok();
                if engine.is_some() {
                    break;
                }
            }
        }
        let engine = match engine {
            Some(e) => e,
            None => OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| anyhow!("No Windows OCR language installed"))?,
        };
        let max_dim = OcrEngine::MaxImageDimension().unwrap_or(10_000);
        Ok(Self { engine, max_dim })
    }

    /// OCR `img` (optionally the region x, y, w, h), enlarged by `scale` first.
    pub fn read(&self, img: &RgbImage, region: Option<Region>, scale: f64) -> Result<Vec<Line>> {
        let (iw, ih) = (img.width() as i32, img.height() as i32);
        let (ox, oy, crop) = match region {
            Some((x, y, w, h)) => {
                // numpy slicing clamps to the image; do the same.
                let x0 = x.clamp(0, iw);
                let y0 = y.clamp(0, ih);
                let x1 = (x + w).clamp(x0, iw);
                let y1 = (y + h).clamp(y0, ih);
                let view = imageops::crop_imm(img, x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
                (x, y, view.to_image())
            }
            None => (0, 0, img.clone()),
        };
        if crop.width() == 0 || crop.height() == 0 {
            return Ok(Vec::new());
        }
        let crop = if (scale - 1.0).abs() > f64::EPSILON { resize_cubic(&crop, scale, self.max_dim) } else { crop };
        let (w, h) = crop.dimensions();
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for px in crop.pixels() {
            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        let writer = DataWriter::new()?;
        writer.WriteBytes(&rgba)?;
        let buffer = writer.DetachBuffer()?;
        let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Rgba8, w as i32, h as i32)?;
        let result = self.engine.RecognizeAsync(&bmp)?.join().context("OCR recognize")?;
        let mut lines = Vec::new();
        for line in result.Lines()? {
            let words: Vec<_> = line.Words()?.into_iter().collect();
            if words.is_empty() {
                continue;
            }
            let rects: Vec<_> = words.iter().map(|wd| wd.BoundingRect()).collect::<windows::core::Result<_>>()?;
            let x0 = rects.iter().map(|r| r.X).fold(f32::INFINITY, f32::min) as f64;
            let y0 = rects.iter().map(|r| r.Y).fold(f32::INFINITY, f32::min) as f64;
            let x1 = rects.iter().map(|r| r.X + r.Width).fold(f32::NEG_INFINITY, f32::max) as f64;
            let y1 = rects.iter().map(|r| r.Y + r.Height).fold(f32::NEG_INFINITY, f32::max) as f64;
            lines.push(Line {
                text: line.Text()?.to_string_lossy(),
                // int() in Python truncates toward zero; boxes are never negative here.
                x: (x0 / scale) as i32 + ox,
                y: (y0 / scale) as i32 + oy,
                w: ((x1 - x0) / scale) as i32,
                h: ((y1 - y0) / scale) as i32,
            });
        }
        Ok(lines)
    }
}

/// `cv2.resize(img, None, fx=scale, fy=scale, interpolation=cv2.INTER_CUBIC)`.
///
/// The Python bot enlarges OCR input with OpenCV's cubic (a = -0.75, half-pixel centres, edge
/// pixels repeated). The `image` crate's Catmull-Rom (a = -0.5) is softer, and Windows OCR then
/// missed a GP rate the Python bot read on the same frame. Every OCR threshold was tuned on
/// OpenCV's output, so this is the same filter.
pub fn resize_cubic(img: &RgbImage, scale: f64, max_dim: u32) -> RgbImage {
    let (sw, sh) = img.dimensions();
    let dw = ((sw as f64 * scale).round_ties_even() as u32).clamp(1, max_dim);
    let dh = ((sh as f64 * scale).round_ties_even() as u32).clamp(1, max_dim);
    let taps = |dst: u32, src: u32| -> Vec<([usize; 4], [f32; 4])> {
        const A: f64 = -0.75;
        (0..dst)
            .map(|d| {
                let f = (d as f64 + 0.5) / scale - 0.5;
                let s = f.floor();
                let x = f - s;
                let w0 = ((A * (x + 1.0) - 5.0 * A) * (x + 1.0) + 8.0 * A) * (x + 1.0) - 4.0 * A;
                let w1 = ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0;
                let w2 = ((A + 2.0) * (1.0 - x) - (A + 3.0)) * (1.0 - x) * (1.0 - x) + 1.0;
                let w3 = 1.0 - w0 - w1 - w2;
                let idx = |k: i64| (s as i64 + k).clamp(0, src as i64 - 1) as usize;
                ([idx(-1), idx(0), idx(1), idx(2)], [w0 as f32, w1 as f32, w2 as f32, w3 as f32])
            })
            .collect()
    };
    let (xt, yt) = (taps(dw, sw), taps(dh, sh));
    let src = img.as_raw();
    // Horizontal pass into floats, then vertical pass with rounding and clamping.
    let mut mid = vec![0f32; (dw * sh * 3) as usize];
    for y in 0..sh as usize {
        let row = &src[y * sw as usize * 3..(y + 1) * sw as usize * 3];
        for (x, (ix, wx)) in xt.iter().enumerate() {
            for c in 0..3 {
                let mut acc = 0f32;
                for k in 0..4 {
                    acc += row[ix[k] * 3 + c] as f32 * wx[k];
                }
                mid[(y * dw as usize + x) * 3 + c] = acc;
            }
        }
    }
    let mut out = vec![0u8; (dw * dh * 3) as usize];
    let stride = dw as usize * 3;
    for (y, (iy, wy)) in yt.iter().enumerate() {
        for i in 0..stride {
            let mut acc = 0f32;
            for k in 0..4 {
                acc += mid[iy[k] * stride + i] * wy[k];
            }
            out[y * stride + i] = acc.round().clamp(0.0, 255.0) as u8;
        }
    }
    RgbImage::from_raw(dw, dh, out).expect("buffer matches the size")
}
