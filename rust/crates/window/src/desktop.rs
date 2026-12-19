//! What the desktop is doing: is the user away, is the screen locked, is media playing?
//!
//! Port of `bot/desktop.py`. Everything here only reads state. Audio is looked at per application
//! (Core Audio sessions), so the game's own music does not count as "media playing".

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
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

/// Is this session locked, by Windows' own session state? None: Windows does not say.
fn session_locked() -> Option<bool> {
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SESSION, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
    };
    let mut buf = windows::core::PWSTR::null();
    let mut len = 0u32;
    unsafe {
        WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buf, &mut len).ok()?;
        if buf.is_null() {
            return None;
        }
        let flags = (len as usize >= size_of::<WTSINFOEXW>()).then(|| {
            let info = buf.0.cast::<WTSINFOEXW>().read_unaligned();
            (info.Level == 1).then(|| info.Data.WTSInfoExLevel1.SessionFlags)
        });
        WTSFreeMemory(buf.0.cast());
        match flags.flatten()? {
            0 => Some(true), // WTS_SESSIONSTATE_LOCK
            1 => Some(false),
            _ => None,
        }
    }
}

/// True while the lock screen or the screen saver is up: then real input goes nowhere.
///
/// The lock screen's picture (LockApp) sits on the ordinary input desktop: only the sign-in page behind it is on the
/// secure one. Going by the desktop alone, the bot clicked on the lock screen for hours and no crop or bait list opened.
pub fn screen_locked() -> bool {
    if session_locked() == Some(true) {
        return true;
    }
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
    let own = last_input_tick();
    OWN_TICK.store(VALID | own as u64, Ordering::SeqCst);
    USER_TICK.store(VALID | user_tick_before as u64, Ordering::SeqCst);
    publish_own_input(false, user_tick_before, Some(own));
}

/// Where the bot tells other tools about its own real input: `%LOCALAPPDATA%\MelvorBot\last-real-input.json`.
pub fn own_input_file() -> std::path::PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_default();
    local.join("MelvorBot").join("last-real-input.json")
}

fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Write the file other tools read (an idle script that must not take the bot's SendInput for the user):
/// `active` while a stretch runs, `user_tick` = the user's own last-input tick (GetLastInputInfo dwTime)
/// from before it, `own_tick` = the last-input tick right after it. Written whole and then renamed.
pub fn publish_own_input(active: bool, user_tick: u32, own_tick: Option<u32>) {
    if cfg!(test) {
        return; // never tell other tools about input that did not happen
    }
    let path = own_input_file();
    let now = unix_now();
    let started = if active { now } else { f64::from_bits(STRETCH_STARTED.load(Ordering::SeqCst)) };
    if active {
        STRETCH_STARTED.store(now.to_bits(), Ordering::SeqCst);
    }
    let own = own_tick.map_or("null".to_string(), |t| t.to_string());
    let ended = if active { "null".to_string() } else { format!("{now:.3}") };
    let text = format!(
        "{{\"active\": {active}, \"user_tick\": {user_tick}, \"own_tick\": {own}, \"started\": {started:.3}, \"ended\": {ended}, \"pid\": {}}}\n",
        std::process::id()
    );
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

static STRETCH_STARTED: AtomicU64 = AtomicU64::new(0);

// --- the displays ---------------------------------------------------------------------------
// Real input wakes the monitors (and resets the idle time an idle script or a lock rule goes by).
// A hidden window gets GUID_CONSOLE_DISPLAY_STATE notifications, so the bot knows whether the screens
// are on before it takes the mouse, and can turn them off again after.

/// 0 off, 1 on, 2 dimmed; `UNKNOWN` until the first notification.
static DISPLAY: AtomicU32 = AtomicU32::new(UNKNOWN);
const UNKNOWN: u32 = u32::MAX;
/// The hidden window that gets the notifications (0 = none).
static DISPLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static DISPLAY_WATCH: std::sync::Once = std::sync::Once::new();

/// GUID_CONSOLE_DISPLAY_STATE {6FE69556-704A-47A0-8F24-C28D936FDA47}.
const CONSOLE_DISPLAY_STATE: windows::core::GUID = windows::core::GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);

unsafe extern "system" fn display_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::System::Power::POWERBROADCAST_SETTING;
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, PBT_POWERSETTINGCHANGE, WM_POWERBROADCAST};
    if msg == WM_POWERBROADCAST && wp.0 as u32 == PBT_POWERSETTINGCHANGE && lp.0 != 0 {
        let setting = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
        if setting.PowerSetting == CONSOLE_DISPLAY_STATE && setting.DataLength >= 1 {
            DISPLAY.store(setting.Data[0] as u32, Ordering::SeqCst);
        }
        return windows::Win32::Foundation::LRESULT(1);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Start following the display state (once; a thread with a hidden window and its message loop).
pub fn watch_displays() {
    DISPLAY_WATCH.call_once(|| {
        std::thread::spawn(|| unsafe {
            use windows::Win32::System::LibraryLoader::GetModuleHandleW;
            use windows::Win32::System::Power::RegisterPowerSettingNotification;
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DispatchMessageW, GetMessageW, MSG, RegisterClassW,
                TranslateMessage, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPED,
            };
            use windows::core::w;
            let Ok(module) = GetModuleHandleW(None) else { return };
            let class = WNDCLASSW {
                lpfnWndProc: Some(display_proc),
                hInstance: module.into(),
                lpszClassName: w!("MelvorRustBotDisplayWatch"),
                ..Default::default()
            };
            RegisterClassW(&class);
            // A top-level window that is never shown: it gets power notifications and handles SC_MONITORPOWER.
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("MelvorRustBotDisplayWatch"),
                w!(""),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module.into()),
                None,
            ) else {
                return;
            };
            DISPLAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            let handle = windows::Win32::Foundation::HANDLE(hwnd.0);
            if RegisterPowerSettingNotification(handle, &CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE).is_err() {
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
    });
}

/// Are the displays on? None until the watch has heard the first state.
pub fn displays_on() -> Option<bool> {
    watch_displays();
    match DISPLAY.load(Ordering::SeqCst) {
        UNKNOWN => None,
        state => Some(state == 1),
    }
}

/// Put the displays to sleep (as the power plan's display timeout does). The next real input wakes them.
pub fn displays_off() {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, PostMessageW, SC_MONITORPOWER, WM_SYSCOMMAND};
    let own = DISPLAY_HWND.load(Ordering::SeqCst);
    let target = if own != 0 { HWND(own as _) } else { HWND_BROADCAST };
    unsafe {
        let _ = PostMessageW(Some(target), WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
    }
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

/// When the bot may use real input (`real_mouse.when` in the config).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealWhen {
    /// Whenever the user is away, also with the displays off (they wake, and go off again after).
    Always,
    /// Only while the displays are on: never wakes them (the default).
    ScreensOn,
    /// Never on its own; only when the user asks for it (Choose crops).
    Never,
}

impl RealWhen {
    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "always" => Self::Always,
            "never" | "off" => Self::Never,
            _ => Self::ScreensOn,
        }
    }
}

/// May the bot take the real mouse now? Only while the user is away and nothing is playing; with
/// `ScreensOn` only while the displays are on (real input would wake them).
pub fn may_use_real_mouse(game_pid: u32, idle_needed: f64, when: RealWhen) -> (bool, String) {
    if when == RealWhen::Never {
        return (false, "real input is off in the settings".into());
    }
    let idle = user_idle_seconds();
    if idle < idle_needed {
        return (false, format!("user active {idle:.0}s ago"));
    }
    if screen_locked() {
        return (false, "screen locked".into());
    }
    if when == RealWhen::ScreensOn && displays_on() != Some(true) {
        let state = if displays_on().is_none() { "display state unknown" } else { "displays off" };
        return (false, format!("{state} - real input would wake them"));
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
    fn real_when_parses_with_screens_on_as_default() {
        assert_eq!(RealWhen::parse("always"), RealWhen::Always);
        assert_eq!(RealWhen::parse("Never"), RealWhen::Never);
        assert_eq!(RealWhen::parse("screens_on"), RealWhen::ScreensOn);
        assert_eq!(RealWhen::parse(""), RealWhen::ScreensOn);
    }

    #[test]
    fn own_input_is_left_out() {
        let tick = last_input_tick();
        note_own_input(tick.wrapping_sub(5000));
        assert_eq!(user_last_tick(), tick.wrapping_sub(5000));
        assert!(user_idle_seconds() >= 5.0);
    }
}
