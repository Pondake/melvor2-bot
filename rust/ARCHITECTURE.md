# Rust port: architecture

The Python bot in `bot/` is the production version and stays so until the Rust version does
everything it does. This workspace grows next to it and replaces nothing until then. Every
pitfall in the top-level `CLAUDE.md` applies to the port: it is the specification. Where the
Rust code deliberately differs from the Python code, a comment says why.

## Size of what is being ported

| Python module | Lines | What it is |
|---|---:|---|
| `bot/game.py` | 4,495 | every read and action on the game's pages (OCR heuristics, card grids, skills, bank, shop) |
| `bot/main.py` | 3,766 | the `Bot` loop: rotation, errands, food, gear, selling, journal, state file |
| `bot/gui.py` | 2,283 | tkinter control window |
| `bot/window.py` | 352 | find, capture (`PrintWindow`), posted input, real mouse, `ScaledWindow` |
| `bot/desktop.py`, `steam.py`, `update.py`, `install.py`, `autostart.py`, `paths.py`, `ocr.py` | ~790 | idle time, Steam manifest, self-update, installer, OCR wrapper |
| total | ~11,800 | |

## Crates

```
rust/
  crates/
    window/   capture and (later) input: FindWindow, PrintWindow, PostMessage, SendInput, ScaledWindow
    ocr/      Windows.Media.Ocr on RGB frames; the OpenCV cubic resize the bot's OCR was tuned on
    game/     reads and actions on the game's pages, built on window + ocr (Python: game.py)
    store/    config.json and logs/state.json, compatible with the Python bot
    save/     the game's own save file: levels, bank, current action, food, HP without OCR
    probe/    `probe` binary: read-only facts from the live game or a saved frame
  (later)
    bot/      the loop: rotation, errands, food, gear, selling, journal (Python: main.py)
    desktop/  user idle time, locked screen, other apps playing sound, Steam manifest and launch
    gui/      the control window
    app/      MelvorBot.exe: entry point, install / uninstall, self-update, autostart
```

Dependencies point one way: `app -> gui -> bot -> game -> (window, ocr)`, and `store` beside them.
The game crate never knows about the rotation; the bot crate never touches pixels or OCR directly.

### window

- `FrameSource` trait: `capture()` and `size()`. `GameWindow` is the live window, `ImageSource` a saved PNG.
  Every read in `game` works on either, so saved frames are test fixtures.
- `ScaledWindow` resizes every frame to the tuned UI scale (0.866) and maps points back (`to_raw`).
- Capture: `GetWindowDC` + `PrintWindow(PW_CLIENTONLY | PW_RENDERFULLCONTENT)` into a memory bitmap,
  `GetDIBits` top-down BGRA, converted to RGB. Works while the game is covered; not while minimized.
- The process is per-monitor DPI aware (`SetProcessDpiAwareness`), so client pixels are physical pixels.
- Later: posted input (`WM_MOUSEMOVE`, `WM_LBUTTONDOWN/UP`, `WM_MOUSEWHEEL` with screen coordinates,
  `WM_CHAR`, `WM_KEYDOWN/UP`), hold, `restore` (no activation, `HWND_BOTTOM`), `close`, and the
  `RealMouse` guard (topmost lift, `SendInput`, everything put back in `Drop`, which also covers a panic).
  Input stays out of this crate until the bot crate exists, so nothing built now can click.

### ocr

- `Ocr::read(img, region, scale) -> Vec<Line>`: the same contract as `bot/ocr.py`, boxes in source pixels,
  a line's box is the union of its word boxes.
- The enlargement is OpenCV's `INTER_CUBIC` (a = -0.75, half-pixel centres, replicated edges), ported in
  `resize_cubic`. With the `image` crate's Catmull-Rom the Windows OCR missed a GP rate the Python bot read
  on the same frame; with the OpenCV filter both read the same text.
- `RoInitialize(MTA)` once; `RecognizeAsync(...).join()` blocks the calling thread (the bot thread).

### game

- `text`: `norm`, `similar` (a port of `difflib.SequenceMatcher.ratio`, autojunk included, unit-tested
  against numbers printed by Python), `find`, `find_vs`, `split_merged_skill`.
- `Game<S: FrameSource>`: `ui()` (scale from the sidebar pitch, re-measured every 10 min, 15 s back-off
  without a sidebar), `px`, `ocr_scale`, `read`, `read_union`, `status`, `gp_per_hour`, `skill_levels`.
- Later one module per area, mirroring `game.py`: `grid` (card grids, `GridSpec`), `fishing`, `recipes`
  (Cooking frame, Smithing, Firemaking), `farm`, `ranch`, `thieving`, `combat`, `agility`, `hunting`,
  `bank`, `shop`, `quests`, `popups`. Each keeps its Python function names so a pitfall in `CLAUDE.md`
  can be found in both code bases.
- Rules that carry over: Python's `round()` is round-half-even (`py_round`); `int()` truncates; regions
  are fractions of the scaled frame; lookaround regexes (not in the `regex` crate) are written out by hand.

### store

- Same files, same folder: `%LOCALAPPDATA%\MelvorBot\config.json` and `logs\state.json`.
- Typed serde views for what the Rust code uses, `#[serde(flatten)] rest: Map<String, Value>` for
  everything else, so a load + save never drops a key (a test round-trips `config.default.json`).
- `serde_json` with `preserve_order`, so the files keep the key order the Python bot wrote. Numbers that
  may be written as integers stay `serde_json::Number`, not `f64` (8 must not come back as 8.0).
- Saves go through a temp file and a rename.
- New keys get defaults on read, so a state file from the Python bot is always a valid start.

### bot (later)

- One thread runs the loop (`tick`, as in Python: status, the rotation's own step, then the errands).
- `Controls` (pause, stop, skip, choose crops) as atomics plus a condvar for the waits; hotkeys with
  `RegisterHotKey` on a small message-loop thread.
- The user guard (`UserActive`) becomes an error variant that unwinds the tick with `?`.
- The GUI gets a snapshot (`Bot.view`, an `Arc<Mutex<Snapshot>>`, filled by `Bot::publish` after every
  loop pass, while paused and at stop); it never calls into the game.
- Logging: `tracing` with a file writer in the same line format as `logs/bot.log`.
- Game start (`bot/src/steam.rs`): no window and no `Melvor2.exe` opens `steam://rungameid/3218350` at most
  every `game_launch.retry_minutes`; a window unreadable for `restart_hung_minutes` gets `WM_CLOSE`, then
  `taskkill`; a window that appears is watched (`start_screen`) until the game or Character Selection shows.
- Rotation guards as in Python: `every_hours` (`RustState.step_runs`), the bank guard (`SAFE_WHEN_FULL`,
  `known_card` for card skills, Cooking only food in stock) and the Woodcutting / Mining watchdog
  (`card_mismatch`, `mismatch_minutes`).
- Thieving "uniques" (`unique_target`): facts from the game's exe (`bot/src/gamedata.rs`, read-only, cached in
  `logs/gamedata.json` in the same format as the Python bot, so either can reuse the other's cache) and
  `Save::ever_had` (bank stacks, Toolbelt slots, bank statistics). `examples/gamedata_check.rs` compares the
  Rust parse with the Python cache.
- Herb-seed turn: while the last farm visit left herb plots without seeds (`FarmMemory.seedless_tabs`), a Thieving
  step without its own minimum goes to `thieving.herb_seeds` (Herbalist, Farmers Market, 45%) before "uniques",
  the stall turn and the usual best target.
- Sacrificial Anvil (`anvil_allowed`): only a Smithing step with "anvil": true, no until goal, and for gear no
  bars another step stockpiles; every other Smithing create (smelting, gear, quests) turns the tick off first.
  Unlike Python, a bar target ("Iron Bar") is allowed: its own name reserved the bars there, so the anvil never came on.
- Herblore vials (`supply_vials`): with no potion ready, at most hourly, buy Bucket of Sand when short, smelt
  Molten Glass and craft `herblore.vial_packs` Pack of Vials. Woodcutting goal targets also cut a tree whose farm
  plot has no seeds (`seedless_crops`).
- Window chrome: the title bar follows the theme at once (`ViewportCommand::SetTheme`; Python only at start), the
  "M" icon is drawn as in `bot/autostart.py` (`gui/src/icon.rs`), AppUserModelID `Melvor2Bot.RustGui`.
- Status card facts, Shop and Ores tabs (`bot/src/view.rs`, `Snapshot.facts`): as Python's `_update_overview`:
  Activity (rotation, HP, food equipped, Slayer task, smelting, a farm table per tab with "no seeds" in red),
  Stock (gold, bank, cooked food, Cooking level and waiting fish, logs to burn), Upkeep (ranch lands table, worn
  Toolbelt gear), plus Earnings. Shop: every upgrade of the last look and what it lacks; Ores: ore per bar vs rule.
- The Mill (Rust only; `game/src/mill.rs`, `Bot::tend_mill_now` in the farm errand, every `mill.check_minutes`):
  Farming > Farm Buildings > The Mill. Makes `mill.product` (Quality Grain), tops its crop up to `mill.keep` (1000)
  when under half (amount typed into the box, checked before Deposit; the text cursor reads as a trailing 1) and
  starts the mill when stopped. A product change stops and collects first. Settings > Smelting and farming.
- Real input and the displays (Rust only; `window/src/desktop.rs`): a hidden window follows GUID_CONSOLE_DISPLAY_STATE.
  `real_mouse.when`: "screens_on" (default: no real input while the displays are off, it would wake them and keep
  an idle script or a lock rule from seeing the user away), "always" (a stretch that woke them turns them off
  again with SC_MONITORPOWER), "never" (only Choose crops). Each stretch is published in
  `%LOCALAPPDATA%\MelvorBot\last-real-input.json` (`active`, `user_tick` = the user's GetLastInputInfo tick before
  it, `own_tick` = the tick right after it, `started`/`ended` unix seconds, `pid`) so other tools can tell it from
  the user. A plot whose crop picker offered nothing with enough seeds is not opened again for 6 h (`crop_rest`).
- Install (`gui/src/install.rs`): `--install` copies the exe to `%LOCALAPPDATA%\Programs\MelvorRustBot`, adds a
  Start menu shortcut "Melvor Rust Bot" and an app-list entry (`HKCU\...\Uninstall\MelvorRustBot`), and opens the
  installed copy (not started); `--uninstall` asks, removes those and the folder, keeps the shared data folder.
  Own names throughout, so it never meets MelvorBot.exe's install. No prompt on a plain start (unlike Python).
  No self-update on purpose: the Rust build has no release channel and must never fetch MelvorBot.exe.
- Stone look (`gui/src/stone.rs`, theme "game"): panels and buttons with chipped edges, a dark outline and drop
  shadow, a flagstone pattern behind the window, parchment for the selected tab, centred group titles between rules,
  red Stop and dark "Create"-style buttons, smaller than the game's. All vectors, so it scales; the edge chips are
  seeded per widget id and stay put between frames. The light theme draws the same helpers as plain rounded shapes.
- Fold and dock (header icon buttons, `melvor_window::dock`): folded, the window narrows to the left column with a
  "Recently" feed; the magnet keeps the window against the game's left edge at its height (four looks a second,
  the game slides right without room, the z-order is linked). Kept in `config.json` > `rust_gui`, not Python's
  `gui`: two docked windows would fight over the same place.
- Autostart (`gui/src/autostart.rs`, Settings > General): its own Startup shortcut "Melvor Rust Bot" running the
  window with `--start`; refused while the Python bot's shortcut exists (two bots would race at sign-in).
- Log file (`melvor_store::logfile`): GUI and CLI write `logs/rust_bot.log` (local time, as Python's `bot.log`);
  past 20 MB it moves to `rust_bot.log.1` at the next start. The Technical log tab has Open log file and Clear window.
- "Choose crops" (`Controls::choose_crops`, `force_real_until`): shown in the status card while plots wait for
  seeds (`Snapshot.seedless`); the next tick tends the farm and the real mouse counts as allowed for 180 s, idle
  or not (never on a locked screen).
- Agility food (`start_agility`, `needs_agility_food`): a course below 100% success with fewer than
  `agility.min_food` pieces in the Agility slot (the save; unreadable counts as none) gets food from the bank
  (`food_choices`, up to three tries), so the game's auto-eat covers the failed runs.
- "Action for you" (`RustState.user_action`, `set_user_action`): quest steps the bot leaves to the user, shown
  as an amber block in the status card.

### gui

- First slice (`crates/gui`, bin `melvor-rust-gui`): the left column (state, Start / Pause / Stop, dry run,
  the status card with "Next activity", facts in groups) and a notebook with the journal (filter, 24 h
  summary, rows by day) and the technical log (`tracing` into a ring buffer). The bot runs on its own
  thread with the shared `Controls`; Start refuses while another bot runs (`guard::other_bot`). Its state
  file is `logs/rust_state.json`, so the Python state stays untouched. `--screenshot <png>` draws one frame
  and exits (layout checks; `--tab settings --page <title>` opens a settings page).
- Settings (`settings.rs` the form as data, `settings_view.rs` the drawing): every field is a spec with its
  path in `config.json`; Save reads the file as it is on disk and merges the form into it, so keys without
  a field and the siblings of every field stay. The config is shared with the Python bot. A running Rust bot
  takes a saved config over through `Bot.inbox` (`update_config`). The rotation editor has drag handles
  (arrow keys on a focused handle), for/until, target boxes that suggest what either bot's state file has
  seen, templates, and per row the bot's `StepNote` (progress, skip reason, done with a line through).
  Autostart is left out (the Python shortcut starts `MelvorBot.exe`).
- Still to come: fold and dock, shop, farm and ranch tables, the dark title bar.
- `eframe` / `egui`: immediate mode redraws only what changed and has none of Tk's widget create and
  destroy cost (the "window speed" pitfall). Custom painting replaces the PIL-drawn checkboxes and arrows.
  The `THEMES` tokens ("game", "light") become an egui `Visuals` per theme; the dark title bar through
  `DwmSetWindowAttribute`. Docking next to the game is plain Win32 (`SetWindowPos`) on the same thread.

### app (later)

- One static exe: `MelvorBot.exe`, built with `-C target-feature=+crt-static` and a resource file
  (icon, manifest with per-monitor DPI awareness) via `winresource` in `build.rs`. No unpack folder, so the
  PyInstaller `_MEI` trap (0.2.1) cannot happen, and starting a second copy needs no special environment.
- Version: the release tag, passed in as an environment variable at build time (`env!`), not a file in git.
- Same command line as the Python exe: `--start`, `--install`, `--uninstall`, `--portable`,
  `--updated-from <old>`; same install folder, Start menu shortcut and Apps entry.

## Self-update and the switch-over

The Python updater installs whatever `MelvorBot.exe` the latest GitHub release carries (after checking
`SHA256SUMS.txt`), then starts it with `--updated-from <old> --start`. So:

- The switch from Python to Rust is one release: a `v*` tag whose `MelvorBot.exe` is the Rust build. The
  installed Python bot updates itself into the Rust bot; data and settings stay where they are.
- Until the port is complete no Rust build may be published under a `v*` tag or as `MelvorBot.exe`:
  the user's machine would install it within the hour. Development builds stay local (or use another
  tag prefix and asset name, which the updater ignores).
- The Rust updater does the same as `bot/update.py`: GitHub API (`ureq` with rustls), size limit,
  SHA-256 (`sha2`), rename the running exe to `.exe.old`, move the new one in, start it detached, exit.
- The release workflow then runs `cargo build --release` in `rust/` instead of PyInstaller.

## Data sources besides the screen

The screen stays the only way to know where to click. For state (numbers the bot decides on) there
are better sources than OCR, in this order of value:

1. **The save file** (approved by the user for this use; read since 2026-12-06 by `crates/save`,
   format in `rust/SAVE_FORMAT.md`). It is Brotli without encryption, so no key is involved. The game rewrites
   `<save folder>\save_<uuid>.sav` (~176 KB) every 10 s. It holds the whole game state: skill levels
   and xp, bank counts, the current action, equipped food, probably HP. The file is binary with an
   entropy of 8.0, so compressed or encrypted (not plain zlib or JSON). The format is found by reading
   the game's own serializer (the managed `GamesByMalcs.Melvor2.dll`, e.g. with `ilspycmd`). Rules:
   - Read-only. Always work on a copy of the `.sav`; never write to the save or the game folder.
   - No key, user id or save id in this public repository. If a key is needed, derive it at runtime
     the way the game does, or read it from the game's own files at runtime.
   - Decompiled game code stays outside the repository (it was only read to learn the format).
   - What it should replace first: equipped food count and HP (a misread food count once let the
     character die), skill levels (the sidebar read is fragile, see the 0.976 bug), bank counts
     (today learned piece by piece from item notices), the current action (status bar).
   - The save is up to 10 s old. Use it for decisions that tolerate that (levels, stock, food
     planning); keep the screen for anything within a fight or a click sequence.
   - A game update can change the format: the decoder checks a version field (or fails loudly) and
     the bot falls back to OCR.
2. **Glyph matching for numbers** (approved). The game draws its numbers in one fixed font. Template
   matching of digit glyphs (cut from saved frames, per UI scale, after `ScaledWindow` brings frames to
   the tuned scale) is fast and exact where Windows OCR drops a lone "0", turns "/" into "1" or loses a
   decimal point. Windows OCR stays the fallback and stays the reader for words.
3. **`godot.log`** (`%APPDATA%\Games By Malcs\Melvor Idle 2\logs\godot.log`): written live, e.g.
   `Loading Game Page: '"MelvorBase:Thieving"'` and `Page Loaded in 00:00:00.06`. It only reports
   after the fact, so it is a cheap confirmation that a page change happened (instead of an OCR pass
   over the title), never a source for decisions. Tail the content; the file's mtime does not change.

Ruled out: UI Automation (the Godot window exposes no elements) and reading process memory (brittle
across updates and intrusive).

## Never two bots on the game

The installed Python bot plays around the clock. Until the switch-over:

- Read-only tools (`probe`: capture and OCR, no input) may run beside it.
- The Rust bot, once it exists, refuses to start while another bot runs (a named mutex that both bots
  take, plus a process check for `MelvorBot.exe` and `pythonw -m bot.gui` for the Python versions that
  have no mutex).
- Live tests with clicks are allowed (the user's OK), with the Python bot stopped for exactly as long
  as the test needs:
  1. Make sure no fight runs and Thieving is not below 45% HP; otherwise press Stop in the game first.
  2. `Stop-Process -Name MelvorBot`.
  3. Run the test. Never press Escape in the game.
  4. Start the bot again detached: `Invoke-CimMethod -ClassName Win32_Process -MethodName Create
     -Arguments @{CommandLine='"<LOCALAPPDATA>\Programs\MelvorBot\MelvorBot.exe" --start';
     CurrentDirectory='<LOCALAPPDATA>\Programs\MelvorBot'}`.

## Testing

- Unit tests for the text helpers against values printed by Python (`difflib`).
- Saved frames as fixtures: `probe --save <png>` stores the raw frame it read; `probe --frame <png>` reads
  it again. Golden outputs come from the Python bot's own functions run on the same frames (read-only),
  so a difference is either a port bug or a documented deliberate change.
- Live checks only with read-only tools while the Python bot runs.

## Crate choices

| Crate | Why |
|---|---|
| `windows` | Microsoft's own bindings: Win32 (`PrintWindow`, `PostMessage`, `SendInput`, DPI) and WinRT (`Windows.Media.Ocr`, `SoftwareBitmap`) in one crate, the same OCR engine the Python bot uses |
| `image` (png only) | frames, crops, PNG load/save for fixtures and debug pictures (`stuck.png`) |
| `regex` | the bot's text parsing is regex-heavy; linear time, no catastrophic backtracking |
| `serde`, `serde_json` (`preserve_order`) | config and state files, key order kept, unknown keys kept |
| `anyhow` | error context up to the loop; typed errors (`WindowError`) where the bot reacts per kind |
| `eframe`/`egui` (glow) | GUI, see above |
| later: `tracing` | logs |
| later: `ureq` + `sha2` | self-update without an async runtime |
| later: `winresource` | icon and manifest in the exe |
