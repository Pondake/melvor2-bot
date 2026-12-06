//! Never two bots on the game at once.
//!
//! A Rust bot holds a named mutex while it runs. The Python bot holds none, so it is recognised by
//! its process (`MelvorBot.exe`, the installed build) or its control window ("Melvor Bot ...", also
//! when started from source). The Python CLI (`python -m bot.main`) has neither and is not seen:
//! stop it by hand before a test.

use anyhow::{Result, bail};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{BOOL, w};

/// Process name of the shipped Python bot. A Rust build must never use it (the self-updater would
/// install it).
pub const PYTHON_EXE: &str = "MelvorBot.exe";
/// Start of the Python control window's title.
pub const PYTHON_TITLE: &str = "Melvor Bot";

/// Held while this bot runs; released on drop.
pub struct OneBot(HANDLE);

impl Drop for OneBot {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Claim the game for this process, or say which other bot has it.
pub fn claim() -> Result<OneBot> {
    if let Some(other) = other_bot() {
        bail!("another bot is running ({other}); stop it first");
    }
    let handle = unsafe { CreateMutexW(None, true, w!("Local\\MelvorBotRust")) }?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(handle);
        }
        bail!("another Rust bot is running");
    }
    Ok(OneBot(handle))
}

/// A Python bot that is running now, if any: "MelvorBot.exe (pid 123)" or the window title.
pub fn other_bot() -> Option<String> {
    let me = unsafe { GetCurrentProcessId() };
    if let Some(pid) = process_ids(PYTHON_EXE).into_iter().find(|&p| p != me) {
        return Some(format!("{PYTHON_EXE} (pid {pid})"));
    }
    python_window(me)
}

/// Ids of the running processes with this executable name (case ignored).
pub fn process_ids(exe: &str) -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut entry).is_ok();
        while ok {
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case(exe) {
                out.push(entry.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

struct Search {
    me: u32,
    found: Option<String>,
}

unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut Search) };
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return BOOL(1);
    }
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) }.max(0) as usize;
    let title = String::from_utf16_lossy(&buf[..n]);
    if title.starts_with(PYTHON_TITLE) {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != search.me {
            search.found = Some(format!("window '{title}' (pid {pid})"));
            return BOOL(0);
        }
    }
    BOOL(1)
}

fn python_window(me: u32) -> Option<String> {
    let mut search = Search { me, found: None };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize));
    }
    search.found
}
