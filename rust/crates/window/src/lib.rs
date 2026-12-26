//! Find the Melvor Idle 2 window and capture it without touching the real mouse or keyboard.
//!
//! Capture uses `PrintWindow` with `PW_CLIENTONLY | PW_RENDERFULLCONTENT`, so the game may be
//! covered by other windows. It must not be minimized: a minimized window has no client area.
//!
//! Input is posted window messages (`input`), so the real mouse never moves; `RealMouse` is the
//! exception for menus that ignore posted input. `desktop` says whether the user is away and
//! `guard` keeps a second bot off the game.

pub mod desktop;
pub mod dock;
pub mod guard;
pub mod input;

pub use input::{Action, InputTarget, Key, RealMouse, front_not_given_back};

use anyhow::{Context, Result};
use image::RgbImage;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetWindowDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::HiDpi::{PROCESS_PER_MONITOR_DPI_AWARE, SetProcessDpiAwareness};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetClientRect, IsIconic, IsWindow};
use windows::core::HSTRING;

pub const WINDOW_TITLE: &str = "Melvor2";
const PW_CLIENTONLY_RENDERFULL: u32 = 3; // PW_CLIENTONLY | PW_RENDERFULLCONTENT

/// Why the window could not be read. The bot reacts per kind (wait, restore, restart the game).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowErrorKind {
    NotFound,
    Minimized,
    CaptureFailed,
}

#[derive(Debug)]
pub struct WindowError {
    pub kind: WindowErrorKind,
    pub message: String,
}

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WindowError {}

fn fail(kind: WindowErrorKind, message: &str) -> anyhow::Error {
    WindowError { kind, message: message.to_string() }.into()
}

/// Client pixels must be physical pixels, as in the Python bot (`SetProcessDpiAwareness(2)`).
/// Call once at start, before any window is measured. A second call fails harmlessly.
pub fn set_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE);
    }
}

/// Seconds since the user's last input while the game window (found by title) is in front; None
/// when another window is in front or the game is not found. For guards that cannot hold the window.
pub fn game_user_idle(title: &str) -> Option<f64> {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetForegroundWindow};
    let game = unsafe { FindWindowW(None, &HSTRING::from(title)) }.ok()?;
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() || (front != game && unsafe { GetAncestor(front, GA_ROOT) } != game) {
        return None;
    }
    Some(desktop::user_idle_seconds())
}

/// Process id of the window titled `title`; None when there is no such window.
pub fn window_pid(title: &str) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let hwnd = unsafe { FindWindowW(None, &HSTRING::from(title)) }.ok()?;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// Something that yields raw game frames: the live window, or a saved picture for tests.
pub trait FrameSource {
    /// The client area as RGB, at the game's own size.
    fn capture(&mut self) -> Result<RgbImage>;
    /// Client size in pixels (width, height).
    fn size(&mut self) -> Result<(u32, u32)>;
}

/// The live game window. The handle is found lazily, so the bot can start before the game.
pub struct GameWindow {
    pub title: String,
    hwnd: HWND,
}

impl Default for GameWindow {
    fn default() -> Self {
        Self::new(WINDOW_TITLE)
    }
}

impl GameWindow {
    pub fn new(title: &str) -> Self {
        Self { title: title.to_string(), hwnd: HWND::default() }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn refresh(&mut self) -> Result<()> {
        let hwnd = unsafe { FindWindowW(None, &HSTRING::from(self.title.as_str())) }.unwrap_or_default();
        if hwnd.is_invalid() {
            return Err(fail(
                WindowErrorKind::NotFound,
                &format!("Window '{}' not found. Is the game running?", self.title),
            ));
        }
        self.hwnd = hwnd;
        Ok(())
    }

    fn ensure(&mut self) -> Result<()> {
        if self.hwnd.is_invalid() || !unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            self.refresh()?;
        }
        Ok(())
    }

    pub fn minimized(&self) -> bool {
        unsafe { IsIconic(self.hwnd) }.as_bool()
    }
}

impl FrameSource for GameWindow {
    fn size(&mut self) -> Result<(u32, u32)> {
        self.ensure()?;
        let mut rect = RECT::default();
        unsafe { GetClientRect(self.hwnd, &mut rect) }.context("GetClientRect")?;
        Ok(((rect.right - rect.left).max(0) as u32, (rect.bottom - rect.top).max(0) as u32))
    }

    fn capture(&mut self) -> Result<RgbImage> {
        self.ensure()?;
        if self.minimized() {
            return Err(fail(
                WindowErrorKind::Minimized,
                "Game window is minimized; restore it (it may stay behind other windows).",
            ));
        }
        let (w, h) = self.size()?;
        if w == 0 || h == 0 {
            return Err(fail(WindowErrorKind::CaptureFailed, "Game window has no client area"));
        }
        let bgra = unsafe { print_window(self.hwnd, w as i32, h as i32) }?;
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in bgra.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        Ok(RgbImage::from_raw(w, h, rgb).expect("buffer matches the size"))
    }
}

/// PrintWindow into a memory bitmap and read it back top-down as BGRA.
unsafe fn print_window(hwnd: HWND, w: i32, h: i32) -> Result<Vec<u8>> {
    unsafe {
        let hdc = GetWindowDC(Some(hwnd));
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        let result = (|| {
            if !PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(PW_CLIENTONLY_RENDERFULL)).as_bool() {
                return Err(fail(WindowErrorKind::CaptureFailed, "PrintWindow failed"));
            }
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down rows
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (w * h * 4) as usize];
            // The bitmap must not be selected into a DC while GetDIBits reads it.
            SelectObject(mem, old);
            let rows = GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
            if rows != h {
                return Err(fail(WindowErrorKind::CaptureFailed, "GetDIBits failed"));
            }
            Ok(buf)
        })();
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        ReleaseDC(Some(hwnd), hdc);
        result
    }
}

/// A saved frame (PNG) that stands in for the window: for tests and for comparing with the Python bot.
pub struct ImageSource {
    pub image: RgbImage,
    /// Input sent to the picture, in order (see `InputTarget for ImageSource`).
    pub actions: Vec<Action>,
}

impl ImageSource {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let image = image::open(path).with_context(|| format!("open {}", path.display()))?.to_rgb8();
        Ok(Self { image, actions: Vec::new() })
    }

    pub fn from_image(image: RgbImage) -> Self {
        Self { image, actions: Vec::new() }
    }
}

impl FrameSource for ImageSource {
    fn capture(&mut self) -> Result<RgbImage> {
        Ok(self.image.clone())
    }

    fn size(&mut self) -> Result<(u32, u32)> {
        Ok(self.image.dimensions())
    }
}

/// Python's `round()`: halves go to the even neighbour. Sizes and offsets must match the Python bot.
pub fn py_round(v: f64) -> i64 {
    v.round_ties_even() as i64
}

/// The game window as the bot wants to see it: every frame resized by `factor`.
///
/// The user can set the game's UI scale to anything. Every text height, offset and OCR setting
/// was tuned at one scale (`TUNED_SCALE` in the game crate), so the frame is brought to that scale
/// and click positions are mapped back (`to_raw`).
pub struct ScaledWindow<S: FrameSource> {
    pub raw: S,
    pub factor: f64,
    /// While set, a frame younger than this is handed out again instead of a new capture (one capture
    /// costs ~85 ms; a fight tick read the window about fifteen times). Any input drops the kept frame.
    pub reuse: Option<std::time::Duration>,
    kept: Option<(std::time::Instant, f64, RgbImage)>,
}

impl<S: FrameSource> ScaledWindow<S> {
    pub fn new(raw: S) -> Self {
        Self { raw, factor: 1.0, reuse: None, kept: None }
    }

    /// Forget the kept frame: the next capture is a new one.
    pub fn drop_frame(&mut self) {
        self.kept = None;
    }

    pub fn size(&mut self) -> Result<(u32, u32)> {
        let (w, h) = self.raw.size()?;
        Ok((py_round(w as f64 * self.factor) as u32, py_round(h as f64 * self.factor) as u32))
    }

    pub fn capture(&mut self) -> Result<RgbImage> {
        if let (Some(max), Some((at, factor, img))) = (self.reuse, &self.kept)
            && at.elapsed() < max
            && *factor == self.factor
        {
            return Ok(img.clone());
        }
        let img = self.capture_new()?;
        if self.reuse.is_some() {
            self.kept = Some((std::time::Instant::now(), self.factor, img.clone()));
        }
        Ok(img)
    }

    fn capture_new(&mut self) -> Result<RgbImage> {
        let img = self.raw.capture()?;
        if (self.factor - 1.0).abs() < 0.01 {
            return Ok(img);
        }
        let (w, h) = img.dimensions();
        let (nw, nh) = (py_round(w as f64 * self.factor) as u32, py_round(h as f64 * self.factor) as u32);
        // PIL's BICUBIC is a Catmull-Rom style cubic as well.
        Ok(image::imageops::resize(&img, nw, nh, image::imageops::FilterType::CatmullRom))
    }

    /// A point in scaled-frame coordinates as a point in the raw window.
    pub fn to_raw(&self, x: f64, y: f64) -> (i32, i32) {
        (py_round(x / self.factor) as i32, py_round(y / self.factor) as i32)
    }
}

/// Input in scaled-frame coordinates, mapped back to the raw window.
impl<S: FrameSource + InputTarget> ScaledWindow<S> {
    pub fn click(&mut self, x: f64, y: f64, settle: std::time::Duration) -> Result<()> {
        self.kept = None;
        let (rx, ry) = self.to_raw(x, y);
        self.raw.click(rx, ry, settle)
    }

    pub fn move_to(&mut self, x: f64, y: f64) -> Result<()> {
        self.kept = None;
        let (rx, ry) = self.to_raw(x, y);
        self.raw.move_to(rx, ry)
    }

    pub fn scroll(&mut self, x: f64, y: f64, notches: i32) -> Result<()> {
        self.kept = None;
        let (rx, ry) = self.to_raw(x, y);
        self.raw.scroll(rx, ry, notches)
    }

    pub fn hold(&mut self, x: f64, y: f64, seconds: f64) -> Result<()> {
        self.kept = None;
        let (rx, ry) = self.to_raw(x, y);
        self.raw.hold(rx, ry, seconds)
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        self.kept = None;
        self.raw.type_text(text)
    }

    pub fn key(&mut self, key: Key) -> Result<()> {
        self.kept = None;
        self.raw.key(key)
    }

    pub fn user_idle_seconds(&mut self) -> Option<f64> {
        self.raw.user_idle_seconds()
    }

    pub fn clear_topmost(&mut self) -> bool {
        self.raw.clear_topmost()
    }

    pub fn restore(&mut self) -> Result<()> {
        self.kept = None;
        self.raw.restore()
    }

    pub fn close(&mut self) {
        self.kept = None;
        self.raw.close()
    }

    /// A real-mouse stretch that takes scaled-frame coordinates.
    pub fn real_mouse(&mut self) -> Result<RealMouse> {
        self.kept = None;
        let mut m = self.raw.real_mouse()?;
        m.factor = self.factor;
        Ok(m)
    }
}
