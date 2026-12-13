# Melvor Idle 2 helper bot

Screen-reading click bot for Melvor Idle 2 (Steam, Windows). It keeps the character busy: follows a
rotation of skills, picks the best unlocked option, tends the farm, cooks, smelts and sells by rule.
It reads the game window with Windows' built-in OCR and the game's save file (read-only), and clicks
with posted messages; no game files are changed.

The bot is written in Rust (`rust/`). The Python bot in `bot/` is deprecated and kept only as reference.

## Build and run

Needs a Rust toolchain (stable, MSVC) on Windows.

```powershell
cd rust
cargo build --release -p melvor-gui
target\release\melvor-rust-gui.exe
```

`--start` starts the bot right away. The window ("Melvor Rust Bot") has the status, the journal and the
settings. Settings, logs and state live in `%LOCALAPPDATA%\MelvorBot` (`config.json`, `logs\`).

Hotkeys: Ctrl+Alt+P pause/resume, Ctrl+Alt+Q stop. Settings > General has "Start the bot when I sign
in to Windows".

Other entry points:

- `cargo run --release -p melvor-bot -- [--dry-run] [--ticks N] [-v]`: the bot without a window.
- `cargo run --release -p melvor-probe`: read-only check of the live status bar.
- `melvor-rust-gui.exe --install` / `--uninstall`: install for this Windows user in
  `%LOCALAPPDATA%\Programs\MelvorRustBot` with a Start menu entry (no admin).

## Releases

There are no Rust releases yet. The old `MelvorBot.exe` releases (`v*` tags) are the deprecated Python
bot, and its release workflow is gone: an installed Python copy updates itself from the latest `v*`
release, so a Rust build is never published under a `v*` tag.

## Docs

- `rust/ARCHITECTURE.md`: crates and design notes.
- `rust/SAVE_FORMAT.md`: the save file format.
- `CLAUDE.md`: the game's pitfalls the bot works around.
