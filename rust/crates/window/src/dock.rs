//! "Dock left of the game" (the magnet in the window's header, `_dock` in `bot/gui.py`): keep the bot's
//! window as tall as the game and against its left edge, on the game's monitor. Without room there the
//! game slides right (as far as its monitor allows; the bot works in client coordinates, so that is safe).
//! Docked, the two act as one: the one brought to the front pulls the other right behind it.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
};
use windows::core::BOOL;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// Where the docked window's visible frame goes, and how far the game must slide right first.
/// `game` and `me` are visible frames, `work` the game monitor's work area.
pub fn dock_place(game: Rect, me: Rect, work: Rect) -> (i32, Rect) {
    let width = me.width();
    let short = work.left - (game.left - width);
    let shift = if short > 0 { short.min((work.right - game.right).max(0)) } else { 0 };
    let left = (game.left + shift - width).max(work.left);
    (shift, Rect { left, top: game.top, right: left + width, bottom: game.top + game.height().max(400) })
}

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

/// The visible frame of a window, without the invisible resize border.
fn frame_rect(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&mut r as *mut RECT).cast(), size_of::<RECT>() as u32)
    };
    if ok.is_ok() {
        return Some(r.into());
    }
    outer_rect(h)
}

fn outer_rect(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r) }.ok()?;
    Some(r.into())
}

/// A visible top-level window of this process with exactly this title.
pub fn own_window(title: &str) -> Option<isize> {
    struct Find {
        title: Vec<u16>,
        pid: u32,
        found: isize,
    }
    unsafe extern "system" fn each(h: HWND, data: windows::Win32::Foundation::LPARAM) -> BOOL {
        let find = unsafe { &mut *(data.0 as *mut Find) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if pid == find.pid && unsafe { IsWindowVisible(h) }.as_bool() {
            let mut buf = [0u16; 256];
            let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
            if buf[..n] == find.title[..] {
                find.found = h.0 as isize;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut find = Find { title: title.encode_utf16().collect(), pid: std::process::id(), found: 0 };
    unsafe {
        let _ = EnumWindows(Some(each), windows::Win32::Foundation::LPARAM(&mut find as *mut Find as isize));
    }
    (find.found != 0).then_some(find.found)
}

/// The magnet's memory between looks.
#[derive(Default)]
pub struct Docker {
    last: Option<(Rect, Rect)>,
    front_last: isize,
}

impl Docker {
    /// Place again at the next look (the width changed, or docking was switched on).
    pub fn reset(&mut self) {
        self.last = None;
    }

    /// One look: link the z-order and follow the game when it moved or resized. Does nothing while
    /// either window is minimized or the game is gone. `me` is the bot window's handle.
    pub fn step(&mut self, me: isize, game_title: &str) {
        let me = hwnd(me);
        let Ok(game) = (unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(None, &windows::core::HSTRING::from(game_title)) })
        else {
            return;
        };
        if unsafe { IsIconic(game).as_bool() || IsIconic(me).as_bool() } {
            return;
        }
        let front = unsafe { GetForegroundWindow() };
        if front.0 as isize != self.front_last {
            self.front_last = front.0 as isize;
            let flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE;
            unsafe {
                // The window brought up pulls the other right behind it; the focus stays where the user clicked.
                if front == game {
                    let _ = SetWindowPos(me, Some(game), 0, 0, 0, 0, flags);
                } else if front == me {
                    let _ = SetWindowPos(game, Some(me), 0, 0, 0, 0, flags);
                }
            }
        }
        let (Some(g), Some(mine), Some(outer)) = (frame_rect(game), frame_rect(me), outer_rect(me)) else { return };
        if self.last == Some((g, mine)) {
            return;
        }
        let monitor = unsafe { MonitorFromWindow(game, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            return;
        }
        let (shift, place) = dock_place(g, mine, info.rcWork.into());
        if shift > 0
            && let Some(go) = outer_rect(game)
        {
            unsafe {
                let _ = SetWindowPos(game, None, go.left + shift, go.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        // SetWindowPos places the outer window, which includes the invisible resize border.
        let (pad_l, pad_t) = (mine.left - outer.left, mine.top - outer.top);
        let (pad_r, pad_b) = (outer.right - mine.right, outer.bottom - mine.bottom);
        unsafe {
            let _ = SetWindowPos(
                me,
                None,
                place.left - pad_l,
                place.top - pad_t,
                place.width() + pad_l + pad_r,
                place.height() + pad_t + pad_b,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.last = frame_rect(game).zip(frame_rect(me));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }

    #[test]
    fn docks_left_and_slides_the_game_when_short() {
        let work = r(0, 0, 2560, 1400);
        // Room enough: no slide, as tall as the game.
        assert_eq!(dock_place(r(900, 50, 2500, 1350), r(0, 0, 460, 800), work), (0, r(440, 50, 900, 1350)));
        // The game at the left edge: it slides right by the window's width (room allows 60 only).
        assert_eq!(dock_place(r(0, 50, 2500, 1350), r(0, 0, 460, 800), work), (60, r(0, 50, 460, 1350)));
    }
}
