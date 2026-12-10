//! What the desktop is doing: is the user away, is the screen locked, is media playing?
//!
//! Port of `bot/desktop.py`. Everything here only reads state. Audio is looked at per application
//! (Core Audio sessions), so the game's own music does not count as "media playing".

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETSCREENSAVERRUNNING, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::Interface;

/// `GetTickCount` value of the last mouse or key input anywhere on the system.
pub fn last_input_tick() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        let _ = GetLastInputInfo(&mut info);
    }
    info.dwTime
}

fn seconds_since(tick: u32) -> f64 {
    unsafe { GetTickCount() }.wrapping_sub(tick) as f64 / 1000.0
}

/// Seconds since the last mouse or key input anywhere on the system.
pub fn idle_seconds() -> f64 {
    seconds_since(last_input_tick())
}

/// True while the lock screen or the screen saver is up: then real input goes nowhere.
pub fn screen_locked() -> bool {
    unsafe {
        let mut running = windows::core::BOOL(0);
        let _ = SystemParametersInfoW(
            SPI_GETSCREENSAVERRUNNING,
            0,
            Some((&mut running as *mut windows::core::BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if running.as_bool() {
            return true;
        }
        // No access to the input desktop: the secure (lock) desktop has it.
        let Ok(desk) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else {
            return true;
        };
        let mut name = [0u16; 64];
        let ok = GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desk.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            (name.len() * 2) as u32,
            None,
        );
        let _ = CloseDesktop(desk);
        if ok.is_err() {
            return true;
        }
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        !String::from_utf16_lossy(&name[..end]).eq_ignore_ascii_case("default")
    }
}

/// (process id, current peak level 0..1) of every audio session on the default output.
fn sessions() -> windows::core::Result<Vec<(u32, f32)>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let list = manager.GetSessionEnumerator()?;
        let mut out = Vec::new();
        for i in 0..list.GetCount()? {
            let Ok(control) = list.GetSession(i) else { continue };
            let pid = control.cast::<IAudioSessionControl2>().and_then(|c| c.GetProcessId()).unwrap_or(0);
            let peak = control.cast::<IAudioMeterInformation>().and_then(|m| m.GetPeakValue()).unwrap_or(0.0);
            out.push((pid, peak));
        }
        Ok(out)
    }
}

/// Is any application other than `ignore_pids` making sound? Sampled for about a second and a half.
/// Process id 0 is the system sounds session; a beep there is not media.
pub fn media_playing(ignore_pids: &[u32]) -> bool {
    for _ in 0..6 {
        match sessions() {
            Ok(list) => {
                if list.iter().any(|&(pid, peak)| pid != 0 && !ignore_pids.contains(&pid) && peak > 0.01) {
                    return true;
                }
            }
            Err(_) => return true, // cannot tell: assume someone is listening
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

// --- the bot's own real input -----------------------------------------------------------
// Real (SendInput) clicks reset the system's last-input time just like the user's own. The tick
// of the bot's last real input is kept, so that input does not look like the user coming back.

/// A real-mouse stretch is running right now.
pub static REAL_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Bit 32 set = valid; low 32 bits: last-input tick right after the bot's own real input.
static OWN_TICK: AtomicU64 = AtomicU64::new(0);
/// The user's last input tick from before that (same encoding).
static USER_TICK: AtomicU64 = AtomicU64::new(0);
const VALID: u64 = 1 << 32;

/// Call right after the bot used the real mouse; `user_tick_before` = `user_last_tick()` from
/// just before it started.
pub fn note_own_input(user_tick_before: u32) {
    OWN_TICK.store(VALID | last_input_tick() as u64, Ordering::SeqCst);
    USER_TICK.store(VALID | user_tick_before as u64, Ordering::SeqCst);
}

/// Tick of the user's last real input, leaving out the bot's own real clicks.
pub fn user_last_tick() -> u32 {
    let tick = last_input_tick();
    let (own, user) = (OWN_TICK.load(Ordering::SeqCst), USER_TICK.load(Ordering::SeqCst));
    if own & VALID != 0 && user & VALID != 0 && own as u32 == tick {
        return user as u32;
    }
    tick
}

/// Seconds since the user's own last mouse or key input anywhere on the system.
pub fn user_idle_seconds() -> f64 {
    seconds_since(user_last_tick())
}

/// May the bot take the real mouse now? Only while the user is away and nothing is playing.
pub fn may_use_real_mouse(game_pid: u32, idle_needed: f64) -> (bool, String) {
    let idle = user_idle_seconds();
    if idle < idle_needed {
        return (false, format!("user active {idle:.0}s ago"));
    }
    if screen_locked() {
        return (false, "screen locked".into());
    }
    if media_playing(&[game_pid]) {
        return (false, "media playing".into());
    }
    (true, format!("user away {:.0} min", idle / 60.0))
}


/// The process's AppUserModelID: the taskbar groups and labels its windows by it (Python's GUI sets
/// "Melvor2Bot.Gui", so the taskbar shows its own icon instead of Python's).
pub fn set_app_id(id: &str) {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(windows::core::PCWSTR(wide.as_ptr()));
    }
}

/// Write a Windows shortcut (.lnk): `target` with `args`, started in `workdir`, with `icon` (an .ico or exe).
pub fn create_shortcut(
    link: &std::path::Path,
    target: &std::path::Path,
    args: &str,
    workdir: &std::path::Path,
    icon: &std::path::Path,
    description: &str,
) -> anyhow::Result<()> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, IPersistFile};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        sl.SetPath(&HSTRING::from(target.as_os_str()))?;
        sl.SetArguments(&HSTRING::from(args))?;
        sl.SetWorkingDirectory(&HSTRING::from(workdir.as_os_str()))?;
        sl.SetIconLocation(&HSTRING::from(icon.as_os_str()), 0)?;
        sl.SetDescription(&HSTRING::from(description))?;
        if let Some(dir) = link.parent() {
            std::fs::create_dir_all(dir)?;
        }
        sl.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)?;
    }
    Ok(())
}

/// The answer to `ask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    Cancel,
}

/// A Yes/No question in a topmost message box (Yes/No/Cancel with `cancel`), so it never hides behind
/// other windows.
pub fn ask(title: &str, text: &str, cancel: bool) -> Answer {
    use windows::Win32::UI::WindowsAndMessaging::{
        IDNO, IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MB_YESNOCANCEL, MessageBoxW,
    };
    use windows::core::HSTRING;
    let kind = if cancel { MB_YESNOCANCEL } else { MB_YESNO };
    let r = unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), kind | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND) };
    if r == IDYES {
        Answer::Yes
    } else if r == IDNO {
        Answer::No
    } else {
        Answer::Cancel
    }
}

/// A message box with OK, topmost.
pub fn tell(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW};
    use windows::core::HSTRING;
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | MB_ICONINFORMATION | MB_TOPMOST | MB_SETFOREGROUND);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_input_is_left_out() {
        let tick = last_input_tick();
        note_own_input(tick.wrapping_sub(5000));
        assert_eq!(user_last_tick(), tick.wrapping_sub(5000));
        assert!(user_idle_seconds() >= 5.0);
    }
}
