//! Install for this Windows user, as `bot/install.py` does for MelvorBot.exe, but under its own names so it
//! never touches the Python bot's install: the exe goes to `%LOCALAPPDATA%\Programs\MelvorRustBot`, with a
//! Start menu shortcut "Melvor Rust Bot" and an entry in Windows' app list (`HKCU\...\Uninstall\MelvorRustBot`),
//! all per user, no admin. Only on request: `--install` (quiet) or `--uninstall` (asks first; the app list runs
//! it). A plain start never offers to install: a `cargo run` would ask every time. The data folder (config,
//! logs, state) is shared with the Python bot and is never removed.
//!
//! No self-update: there is no release channel for the Rust build, and it must never fetch MelvorBot.exe.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

pub const NAME: &str = "Melvor Rust Bot";
const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\MelvorRustBot";
const EXE: &str = "melvor-rust-gui.exe";
const DETACHED: u32 = 0x0000_0008; // DETACHED_PROCESS
const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW

pub fn install_dir() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    local.join("Programs").join("MelvorRustBot")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join(EXE)
}

fn menu_link() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join(format!("{NAME}.lnk"))
}

pub fn running_installed() -> bool {
    let (Ok(me), Ok(there)) = (std::env::current_exe().and_then(|p| p.canonicalize()), installed_exe().canonicalize()) else {
        return false;
    };
    me == there
}

fn reg(args: &[&str]) -> Result<()> {
    let out = Command::new("reg").args(args).creation_flags(NO_WINDOW).output().context("running reg.exe")?;
    if !out.status.success() {
        bail!("reg {}: {}", args.first().copied().unwrap_or(""), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

fn register(exe: &Path) -> Result<()> {
    let exe_s = exe.display().to_string();
    let size_kb = std::fs::metadata(exe).map(|m| m.len() / 1024).unwrap_or(0).to_string();
    let uninstall = format!("\"{exe_s}\" --uninstall");
    let icon = format!("{exe_s},0");
    let dir = install_dir().display().to_string();
    for (name, kind, value) in [
        ("DisplayName", "REG_SZ", NAME),
        ("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION")),
        ("Publisher", "REG_SZ", NAME),
        ("DisplayIcon", "REG_SZ", icon.as_str()),
        ("InstallLocation", "REG_SZ", dir.as_str()),
        ("UninstallString", "REG_SZ", uninstall.as_str()),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
        ("EstimatedSize", "REG_DWORD", size_kb.as_str()),
    ] {
        reg(&["add", KEY, "/v", name, "/t", kind, "/d", value, "/f"])?;
    }
    Ok(())
}

/// Copy this exe into place, add the Start menu shortcut and the app entry, and open the installed copy.
pub fn install() -> Result<()> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir)?;
    let target = installed_exe();
    let me = std::env::current_exe()?;
    if target.exists() {
        // A running copy keeps its file open: move it aside (allowed for a running exe); the next start removes it.
        let old = target.with_extension("exe.old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&target, &old).with_context(|| format!("moving {} aside", target.display()))?;
    }
    std::fs::copy(&me, &target).with_context(|| format!("copying to {}", target.display()))?;
    let icon = dir.join("melvor-rust-bot.ico");
    crate::icon::write_ico(&icon)?;
    let link = menu_link();
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    melvor_window::desktop::create_shortcut(&link, &target, "", &dir, &icon, "Melvor Idle 2 helper bot (Rust)")?;
    register(&target)?;
    if crate::autostart::enabled() {
        crate::autostart::set_enabled_for(&target)?; // point an existing autostart shortcut at the installed exe
    }
    // Opened, not started: while the port runs next to the Python bot, Start stays the user's call.
    Command::new(&target).current_dir(&dir).creation_flags(DETACHED).spawn()?;
    Ok(())
}

/// Remove the shortcuts and the app entry; the data folder stays. The program folder goes in
/// `remove_folder_later`, right before this process exits.
pub fn uninstall() -> Result<()> {
    crate::autostart::set_enabled(false)?;
    let _ = std::fs::remove_file(menu_link());
    let _ = reg(&["delete", KEY, "/f"]);
    Ok(())
}

/// The running exe cannot delete itself: a shell removes the folder a few seconds after this process has
/// exited. Called last: with the "uninstalled" box still open the folder stayed behind. The shell is
/// created through WMI, so it is nobody's child: started from a job that closes with this process (seen
/// when the uninstall itself came through WMI) a plain child shell died before it got to the folder.
fn remove_folder_later() -> Result<()> {
    let dir = install_dir();
    if !dir.exists() {
        return Ok(());
    }
    let shell = format!("cmd /c ping -n 4 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display());
    let tmp = std::env::temp_dir().display().to_string();
    let ps = format!(
        "Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine='{}'; CurrentDirectory='{}'}} | Out-Null",
        shell.replace('\'', "''"),
        tmp.replace('\'', "''")
    );
    let via_wmi = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .creation_flags(NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success());
    if !via_wmi {
        Command::new("cmd")
            .raw_arg(shell.trim_start_matches("cmd "))
            .current_dir(std::env::temp_dir())
            .creation_flags(DETACHED | NO_WINDOW)
            .spawn()?;
    }
    Ok(())
}

/// Run the step this start asks for. True: the program should exit now.
pub fn handle_start(install_flag: bool, uninstall_flag: bool) -> bool {
    use melvor_window::desktop::{Answer, ask, tell};
    if uninstall_flag {
        let data = melvor_store::data_dir();
        if ask(NAME, &format!("Uninstall {NAME}?\n\nYour settings and logs stay in\n{}", data.display()), false) == Answer::Yes {
            match uninstall() {
                Ok(()) => {
                    tell(NAME, &format!("{NAME} is uninstalled."));
                    if let Err(e) = remove_folder_later() {
                        tell(NAME, &format!("The program folder could not be removed: {e:#}"));
                    }
                }
                Err(e) => tell(NAME, &format!("Uninstall failed: {e:#}")),
            }
        }
        return true;
    }
    if install_flag {
        if let Err(e) = install() {
            tell(NAME, &format!("Install failed: {e:#}"));
        }
        return true;
    }
    if running_installed() {
        let _ = std::fs::remove_file(installed_exe().with_extension("exe.old")); // left by a reinstall
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_never_meet_the_python_install() {
        let dir = install_dir();
        assert!(dir.ends_with("Programs\\MelvorRustBot"));
        assert_ne!(installed_exe().file_name().unwrap(), "MelvorBot.exe");
        assert!(KEY.ends_with("\\MelvorRustBot"));
        assert!(menu_link().ends_with("Melvor Rust Bot.lnk"));
    }
}
