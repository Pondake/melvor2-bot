//! Input to the game without the real mouse: posted window messages (port of `GameWindow` input in
//! `bot/window.py`). The real mouse never moves and the game may be covered. `RealMouse` is the
//! exception for menus that ignore posted input; it is only used while the user is away.
//!
//! There is no Escape key on purpose: on most pages it opens the game menu.

use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetShellWindow, GetWindowLongW, GetWindowThreadProcessId,
    HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, IsGUIThread, IsWindow, PostMessageW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCursorPos, SetForegroundWindow,
    SetWindowPos, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WS_EX_TOPMOST,
};

use crate::{GameWindow, ImageSource, desktop};

const MK_LBUTTON: usize = 0x0001;
const WHEEL_DELTA: i32 = 120;

/// Keys the bot may press. No Escape: see the module comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Backspace,
    Enter,
    Delete,
}

impl Key {
    fn codes(self) -> (usize, isize) {
        match self {
            Key::Backspace => (0x08, 0x0E),
            Key::Enter => (0x0D, 0x1C),
            Key::Delete => (0x2E, 0x153), // 0x100: an extended key, else it is the dot of the number pad
        }
    }
}

/// One input action, as recorded by `ImageSource` (tests, dry runs over saved frames).
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Move(i32, i32),
    Click(i32, i32),
    Scroll(i32, i32, i32),
    Hold(i32, i32, f64),
    Type(String),
    Key(Key),
}

/// Something that takes input in raw client pixels: the live window, or a recorder for tests.
pub trait InputTarget {
    fn move_to(&mut self, x: i32, y: i32) -> Result<()>;
    /// Left click; `settle` is the pause before the press and before the release.
    fn click(&mut self, x: i32, y: i32, settle: Duration) -> Result<()>;
    /// Negative notches scroll down.
    fn scroll(&mut self, x: i32, y: i32, notches: i32) -> Result<()>;
    /// Press, keep the button down for `seconds`, release ("Hold to Buy").
    fn hold(&mut self, x: i32, y: i32, seconds: f64) -> Result<()>;
    /// Type into the focused field with posted characters.
    fn type_text(&mut self, text: &str) -> Result<()>;
    fn key(&mut self, key: Key) -> Result<()>;
    /// Seconds since the user's last input while the game is in front; None when it is not
    /// (then the user is not playing).
    fn user_idle_seconds(&mut self) -> Option<f64>;
    /// A short stretch of real mouse input. Only while `desktop::may_use_real_mouse` allows it.
    fn real_mouse(&mut self) -> Result<RealMouse>;
    /// Take the game off "always on top" when a real-mouse stretch left it there; true when cleared.
    fn clear_topmost(&mut self) -> bool {
        false
    }
    /// Put a minimized game back, behind the other windows and without the focus.
    fn restore(&mut self) -> Result<()> {
        Ok(())
    }
    /// Ask the game to quit (WM_CLOSE), as its close button does.
    fn close(&mut self) {}
}

fn lparam_xy(x: i32, y: i32) -> LPARAM {
    LPARAM((((y as u32 & 0xFFFF) << 16) | (x as u32 & 0xFFFF)) as isize)
}

impl GameWindow {
    fn post(&self, msg: u32, wparam: usize, lparam: LPARAM) -> Result<()> {
        unsafe { PostMessageW(Some(self.hwnd), msg, WPARAM(wparam), lparam) }.context("PostMessage")
    }

    fn ready(&mut self) -> Result<HWND> {
        if self.hwnd.is_invalid() || !unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            self.refresh()?;
        }
        Ok(self.hwnd)
    }

    /// Bring a minimized game window back without the focus, behind every other window. It only has
    /// to be drawn for the bot to read it; it should not land on top of what the user is doing.
    pub fn restore(&mut self) -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow};
        let hwnd = self.ready()?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)
                .context("SetWindowPos")
        }
    }

    /// Ask the game to quit (as the window's close button does), so it can save first.
    pub fn close(&mut self) {
        use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;
        if !self.hwnd.is_invalid() && unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            let _ = self.post(WM_CLOSE, 0, LPARAM(0));
        }
        self.hwnd = HWND::default();
    }

    /// The game's process id (0 when the window is not found).
    pub fn pid(&mut self) -> u32 {
        use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
        let Ok(hwnd) = self.ready() else { return 0 };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        pid
    }

    fn topmost(&self) -> bool {
        is_topmost(self.hwnd)
    }

    /// Take the game off "always on top" when no real-mouse stretch runs. `RealMouse` lifts it for a
    /// moment; a refused reset or a bot stopped in between left it over the user's windows for hours.
    /// Returns true when it had to be cleared.
    pub fn clear_topmost(&mut self) -> bool {
        if desktop::REAL_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) || self.ready().is_err() || !self.topmost() {
            return false;
        }
        unsafe {
            SetWindowPos(self.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).is_ok()
        }
    }

    fn to_screen(&self, x: i32, y: i32) -> (i32, i32) {
        let mut p = POINT { x, y };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut p);
        }
        (p.x, p.y)
    }
}

impl InputTarget for GameWindow {
    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        self.ready()?;
        self.post(WM_MOUSEMOVE, 0, lparam_xy(x, y))
    }

    fn click(&mut self, x: i32, y: i32, settle: Duration) -> Result<()> {
        self.move_to(x, y)?;
        sleep(settle);
        self.post(WM_LBUTTONDOWN, MK_LBUTTON, lparam_xy(x, y))?;
        sleep(settle);
        self.post(WM_LBUTTONUP, 0, lparam_xy(x, y))
    }

    fn scroll(&mut self, x: i32, y: i32, notches: i32) -> Result<()> {
        self.move_to(x, y)?;
        sleep(Duration::from_millis(30));
        let (sx, sy) = self.to_screen(x, y); // WM_MOUSEWHEEL uses screen coordinates
        let step = notches.signum();
        for _ in 0..notches.unsigned_abs() {
            let delta = ((step * WHEEL_DELTA) as u32 & 0xFFFF) as usize;
            self.post(WM_MOUSEWHEEL, delta << 16, lparam_xy(sx, sy))?;
            sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    fn hold(&mut self, x: i32, y: i32, seconds: f64) -> Result<()> {
        self.move_to(x, y)?;
        sleep(Duration::from_millis(80));
        self.post(WM_LBUTTONDOWN, MK_LBUTTON, lparam_xy(x, y))?;
        let end = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
        while Instant::now() < end {
            // keep the pointer "alive" on the button while holding
            sleep(Duration::from_millis(250));
            self.post(WM_MOUSEMOVE, MK_LBUTTON, lparam_xy(x, y))?;
        }
        self.post(WM_LBUTTONUP, 0, lparam_xy(x, y))
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.ready()?;
        for unit in text.encode_utf16() {
            self.post(WM_CHAR, unit as usize, LPARAM(1))?;
            sleep(Duration::from_millis(70));
        }
        Ok(())
    }

    fn key(&mut self, key: Key) -> Result<()> {
        self.ready()?;
        let (vk, scan) = key.codes();
        self.post(WM_KEYDOWN, vk, LPARAM(1 | (scan << 16)))?;
        self.post(WM_KEYUP, vk, LPARAM(1 | (scan << 16) | (0xC0 << 24)))?;
        sleep(Duration::from_millis(50));
        Ok(())
    }

    fn user_idle_seconds(&mut self) -> Option<f64> {
        use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor};
        let front = unsafe { GetForegroundWindow() };
        if front.is_invalid() || self.hwnd.is_invalid() {
            return None;
        }
        if front != self.hwnd && unsafe { GetAncestor(front, GA_ROOT) } != self.hwnd {
            return None;
        }
        Some(desktop::user_idle_seconds())
    }

    fn real_mouse(&mut self) -> Result<RealMouse> {
        RealMouse::begin(self)
    }

    fn clear_topmost(&mut self) -> bool {
        GameWindow::clear_topmost(self)
    }

    fn restore(&mut self) -> Result<()> {
        GameWindow::restore(self)
    }

    fn close(&mut self) {
        GameWindow::close(self)
    }
}

/// A saved frame takes input by writing it down.
impl InputTarget for ImageSource {
    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        self.actions.push(Action::Move(x, y));
        Ok(())
    }
    fn click(&mut self, x: i32, y: i32, _settle: Duration) -> Result<()> {
        self.actions.push(Action::Click(x, y));
        Ok(())
    }
    fn scroll(&mut self, x: i32, y: i32, notches: i32) -> Result<()> {
        self.actions.push(Action::Scroll(x, y, notches));
        Ok(())
    }
    fn hold(&mut self, x: i32, y: i32, seconds: f64) -> Result<()> {
        self.actions.push(Action::Hold(x, y, seconds));
        Ok(())
    }
    fn type_text(&mut self, text: &str) -> Result<()> {
        self.actions.push(Action::Type(text.to_string()));
        Ok(())
    }
    fn key(&mut self, key: Key) -> Result<()> {
        self.actions.push(Action::Key(key));
        Ok(())
    }
    fn user_idle_seconds(&mut self) -> Option<f64> {
        None
    }
    fn real_mouse(&mut self) -> Result<RealMouse> {
        anyhow::bail!("a saved frame has no real mouse")
    }
}

fn send_mouse(flags: MOUSE_EVENT_FLAGS, data: i32) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    };
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
}

/// A short stretch of real mouse input on the game window, for menus that ignore posted messages
/// (crop picker, bait list). The game is lifted above every window while it lasts; on drop the
/// cursor, the window in front and the game's place at the bottom are put back, and the input is
/// noted as the bot's own. It holds only the window handle, so the bot can read frames meanwhile.
/// Coordinates are raw client pixels; `factor` maps scaled-frame points (see `ScaledWindow`).
pub struct RealMouse {
    hwnd: HWND,
    user_tick: u32,
    /// The displays were off (or dimmed) before: turn them off again after.
    screens_were_off: bool,
    cursor: POINT,
    front: HWND,
    /// Scaled-frame px per raw px (`ScaledWindow::factor`); 1.0 for raw coordinates.
    pub factor: f64,
}

impl RealMouse {
    fn begin(win: &mut GameWindow) -> Result<Self> {
        desktop::REAL_ACTIVE.store(true, std::sync::atomic::Ordering::SeqCst);
        let user_tick = desktop::user_last_tick();
        let screens_were_off = desktop::displays_on() == Some(false);
        desktop::publish_own_input(true, user_tick, None);
        let front = unsafe { GetForegroundWindow() };
        let mut me =
            Self { hwnd: HWND::default(), user_tick, screens_were_off, cursor: POINT::default(), front, factor: 1.0 };
        // `me` exists before anything can fail, so Drop undoes whatever half happened.
        unsafe { GetCursorPos(&mut me.cursor) }.context("GetCursorPos")?;
        me.hwnd = win.ready()?;
        if win.minimized() {
            win.restore()?;
        }
        unsafe { SetWindowPos(me.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE) }
            .context("SetWindowPos topmost")?;
        sleep(Duration::from_millis(300));
        Ok(me)
    }

    fn to_screen(&self, x: f64, y: f64) -> (i32, i32) {
        let mut p = POINT { x: crate::py_round(x / self.factor) as i32, y: crate::py_round(y / self.factor) as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut p);
        }
        (p.x, p.y)
    }

    pub fn hover(&mut self, x: f64, y: f64, settle: Duration) -> Result<()> {
        let (sx, sy) = self.to_screen(x, y);
        // two steps: the page reacts to movement, not to a jump
        unsafe { SetCursorPos(sx - 3, sy) }.context("SetCursorPos")?;
        sleep(Duration::from_millis(50));
        unsafe { SetCursorPos(sx, sy) }.context("SetCursorPos")?;
        sleep(settle);
        Ok(())
    }

    pub fn click(&mut self, x: f64, y: f64, settle: Duration) -> Result<()> {
        self.hover(x, y, Duration::from_millis(150))?;
        send_mouse(MOUSEEVENTF_LEFTDOWN, 0);
        sleep(Duration::from_millis(60));
        send_mouse(MOUSEEVENTF_LEFTUP, 0);
        sleep(settle);
        Ok(())
    }

    pub fn scroll(&mut self, x: f64, y: f64, notches: i32) -> Result<()> {
        self.hover(x, y, Duration::from_millis(100))?;
        send_mouse(MOUSEEVENTF_WHEEL, WHEEL_DELTA * notches);
        sleep(Duration::from_millis(300));
        Ok(())
    }
}

fn is_topmost(hwnd: HWND) -> bool {
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
}

/// The game was on top again a moment after it was lowered, also when the check right after said it was not. It then
/// covered the user's windows until the next tick, up to 80 seconds. So look for a second more.
fn stay_lowered(hwnd: HWND) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    for _ in 0..5 {
        sleep(Duration::from_millis(200));
        if is_topmost(hwnd) {
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
            }
        }
    }
}

/// Give the front back to the window the user had there (the desktop when that one is gone), if the bot's clicks left
/// the game in front. Windows refuses `SetForegroundWindow` from a process that is not in front itself, without a word:
/// the game stayed in front for half an hour. Attached to the front window's input it is allowed.
fn give_front_back(before: HWND, game: HWND) -> bool {
    unsafe {
        let to = if !before.is_invalid() && IsWindow(Some(before)).as_bool() { before } else { GetShellWindow() };
        for _ in 0..3 {
            if to == game || GetForegroundWindow() != game {
                return true;
            }
            let _ = IsGUIThread(true); // a thread needs an input queue to attach
            let (me, other) = (GetCurrentThreadId(), GetWindowThreadProcessId(game, None));
            let attached = AttachThreadInput(me, other, true).as_bool();
            let _ = SetForegroundWindow(to);
            if attached {
                let _ = AttachThreadInput(me, other, false);
            }
            sleep(Duration::from_millis(100));
        }
        GetForegroundWindow() != game
    }
}

/// The game was left in front after real mouse input; reading it clears it.
pub fn front_not_given_back() -> bool {
    FRONT_KEPT.swap(false, std::sync::atomic::Ordering::SeqCst)
}

static FRONT_KEPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Drop for RealMouse {
    fn drop(&mut self) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let hwnd = self.hwnd;
        if !hwnd.is_invalid() {
            // Every step on its own: a refused call (screen locked) must not skip the rest.
            // Checked, not assumed: a call that returned fine still left the game on top once.
            for _ in 0..3 {
                unsafe {
                    let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                }
                if !is_topmost(hwnd) {
                    break;
                }
                sleep(Duration::from_millis(300));
            }
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
            }
        }
        unsafe {
            let _ = SetCursorPos(self.cursor.x, self.cursor.y);
        }
        if !hwnd.is_invalid() && !give_front_back(self.front, hwnd) {
            FRONT_KEPT.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if !hwnd.is_invalid() {
            stay_lowered(hwnd);
        }
        desktop::note_own_input(self.user_tick);
        if self.screens_were_off {
            // The input woke them; the power plan would keep them on for its whole timeout.
            desktop::displays_off();
        }
        desktop::REAL_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lparam_packs_like_makelong() {
        assert_eq!(lparam_xy(10, 20).0, (20 << 16) | 10);
        assert_eq!(lparam_xy(-1, 0).0, 0xFFFF);
    }
}
