# Melvor Idle 2 helper bot

Screen-reading click bot for Melvor Idle 2 (Godot 4 / C#, Steam, Windows). It keeps the
character busy: follows a rotation of skills, picks the best unlocked option, smelts ore
into bars by rule. No game files are modified.

## Status

**The Rust bot (`rust/`) is the bot.** Since 2026-12-11 the Python bot (`bot/`, `MelvorBot.exe`) is deprecated:
everything it did is in the Rust port. Build, fix and test only in Rust; never port a fix back to Python and never
start the Python bot. `bot/` stays as reference: many pitfalls below name its functions, and the Rust code keeps
those names (`tend_farm`, `read_union`, `choose_crop`, ...). Design notes per area: `rust/ARCHITECTURE.md`.

Work goes on from `main`: start a new branch there and bring it back to `main` when it is done.

## Run

- GUI: `cargo build --release -p melvor-gui`, then `rust\target\release\melvor-rust-gui.exe [--start]` (window
  title "Melvor Rust Bot"). From an agent session start it in the app's Terminal pane (`run_in_terminal`), working
  directory `%LOCALAPPDATA%\MelvorBot`: never through WMI, and a child of the session's shell dies with the session.
  Never two bots on the game at once.
- CLI: `cargo run --release -p melvor-bot -- [--dry-run] [--ticks N] [-v]` (exe `melvor-rust-bot`).
- Read-only probe: `cargo run --release -p melvor-probe` reads the live status bar (`--frame <png>` reads a saved
  frame, `--save <png>` keeps the frame it read).
- Restart after a build: press Stop in the window (UI Automation InvokePattern on "Stop"; posted mouse clicks
  do not reach egui) and wait for "bot stopped" in the log, end the process, build, start again.
- Data folder `%LOCALAPPDATA%\MelvorBot` (`store::data_dir`): `config.json` (shared with the old Python bot,
  unknown keys are kept), `logs\rust_state.json`, `logs\rust_bot.log`, `last-real-input.json`.
  `config.default.json` is the shipped copy, made into `config.json` when that is missing.
- Install: `melvor-rust-gui.exe --install` copies it to `%LOCALAPPDATA%\Programs\MelvorRustBot` with a Start menu
  shortcut and an app-list entry; `--uninstall` removes them and keeps the data folder. Autostart is a checkbox
  in Settings > General ("Melvor Rust Bot" in the Startup folder).
- No release channel and no self-update yet. Never publish a Rust build under a `v*` tag or as `MelvorBot.exe`:
  an installed copy of the old Python exe would install it within the hour.
- Processes started from the Claude desktop app (Bash, PowerShell) may see a private copy of AppData; the Terminal
  pane writes to the real profile, so install and start the bot there.
- Never run `cargo fmt`: there is no rustfmt.toml and it rewrites whole crates.

## Layout (Rust, `rust/crates`)

- `window`: find the game window (title `Melvor2`), capture with `PrintWindow`, posted input, the real mouse
  (`RealMouse`), `desktop` (user idle time, lock screen, media, display state, the bot's own input).
- `ocr`: Windows built-in OCR (WinRT). `game`: game actions on OCR text (status bar, pages, card grids, farm,
  mill, bank, shop, ...). `save`: the save file, read-only (`rust/SAVE_FORMAT.md`). `store`: config, state, log.
- `bot`: the `Bot` loop (rotation, errands, journal), one module per area. `gui`: the egui control window
  (theme "game" with the stone look, status card, journal, settings). `probe`: read-only checks.

## Old Python bot (deprecated, reference only)

- `bot/window.py`, `ocr.py`, `game.py`, `main.py`, `gui.py`: the same parts in Python; `start_gui.cmd` started it.
  `MelvorBot.exe` came from a `v*` tag (PyInstaller, `.github/workflows/release.yml`), installed itself in
  `%LOCALAPPDATA%\Programs\MelvorBot` and updated itself from GitHub releases.

## Pitfalls

Written while the Python bot ran; the function names are Python's, the Rust code keeps them. The game
behaviour they describe holds for the Rust bot.

- The UI scale is **measured**, not derived from the window width: `Game.ui` takes it from the
  pitch of the skill rows in the sidebar (`SIDEBAR_PITCH`). At 2426 px wide the real scale is
  0.866, not 1. Every pixel offset is in reference px and goes through `Game.px()`;
  `Game.ocr_scale()` enlarges OCR on small scales. Offsets written before the scale was measured
  were real px at 0.866: the shop card window was too small for that reason and missed
  "Hold to Buy". Below ~1800 px wide OCR gets unreliable.
- `dry_run` skips only clicks that change the character's action (`click(..., action=True)`);
  navigation clicks still happen.
- Small white digits over artwork (ore counts) need `read_white_text` (threshold + upscale).
  A lone small digit (bait count) needs `read_small_number`: OCR skips a bare "0".
- One OCR pass over a full page drops lines at random (a whole row of cards once). Card grids
  use `read_union` (several scales + bands). Do not go back to a single `read` there.
- Never accept "the first match above 0.8": "Oak Tree"/"Teak Tree" score 0.82 and
  "Start Fishing"/"Stop Fishing" exactly 0.8. Take the best match, and use `find_vs` for
  start/stop pairs.
- Pointer parking (`park_mouse`) must stay on the empty strip between the logo and "Bank". Further right the
  Quests button shows a "Locked" tooltip that covers half the sidebar.
- The status bar shows "Farming" while the Farming page is open (`PAGE_SKILLS`); the bot
  always leaves that page after tending the farm.
- Card grids differ per skill (`GRIDS` / `GridSpec` in `bot/game.py`): Mining has
  "Start Mining" / "Stop" on the card; Woodcutting has "Cut" on every card and shows the
  running tree in the side panel ("Stop Cutting"); Astrology's "Select" opens a detail view
  where "Study" starts it and "Change Constellation" goes back.
- Targets: "best" = last unlocked card in reading order (locked cards have no button, so
  this is the level check); "best Tree" / "best Ore Vein" filter on type (`Card.kind`, or the
  type's first word in the name); "least" = lowest `GridSpec.stat` (Astrology knowledge);
  "random"; or a name.
- The bot checks the target at start, on a level-up of the skill (status bar level) and every
  `reselect_minutes`. Fishing re-surveys on a level-up and moves only for a new best spot.
- Rotation `minutes` is a number, `[min, max]` (random per run) or 0 (stay). On the first tick
  the bot continues what the game is already doing if that skill is in the rotation.
- Clicks land on a random point inside the button's text box; waits are jittered.
- Fishing: spot xp comes from the hover tooltip of each location card (`survey_fishing`). The
  spot dropdown in the right panel is found by its label "Select Spot:" (`_current_spot_line`); the
  panel has two "Output" headers, and anchoring on "Output" once clicked "Special Items" for the
  list, so no spot was ever selected.
  The bait list cannot be clicked in the background: it closes on the press without selecting
  (hover works). The bot only reads the selected bait and its count.
- Cooking panel (`_recipe_panel`) is read from 0.545 of the width: at UI 0.68 it starts at 0.56 and
  "Heals for" was cut off, so no food was read. OCR also gives "Heals for. +281".
- Food chain: Fishing gives raw fish, Cooking turns it into food (`survey_cooking` reads raw
  count, healing and cooked stock per recipe; the bot cooks the best-healing recipe it has
  ingredients for), Thieving spends it. `Bot.food` is the stock the GUI shows.
- The bank's item panel is read from `BANK_PANEL_X` (0.685): at 2140 px wide it starts at 0.69, and from
  0.72 the slot headers ("Combat" under Equip Food, "Equip Item") were cut: no food or gear went on.
- Food is equipped per activity (Combat / Agility / Thieving) in the Bank: search the item,
  select it, press "Equip" under that activity (`equip_food`). The same panel holds the Sell
  controls: only ever click the "Equip" line found under the slot header and above "Sell Item".
- Typing works with posted `WM_CHAR` (`GameWindow.type_text`), e.g. the bank search box.
- Thieving has its own layout (`thieving_targets`): the button stays "Start" while running
  (an "Active" label appears), so the running NPC comes from the status bar. HP and the
  equipped food ("+53 HP [chest] 65") are in the page header (`read_vitals`); the bot stays on
  the Thieving page, eats below `eat_below` % HP and leaves when the food is gone.
- Cooking gates fish: a recipe unlocks at a Cooking level, so raw fish can pile up uncooked.
  `survey_fish` reads which fish every spot gives and the pieces in the bank (slow, about 100 s:
  cached in `Bot.fish_table`, refreshed every 3 h or when a new spot appears). A fish with no
  unlocked recipe and `backlog_limit` or more pieces is "waiting" (`waiting_fish`): its spots
  count for little in `choose_spot`, spots with cookable fish count double, and Cooking runs
  until its ingredients are gone. Skill levels come from the sidebar (`skill_level`).
- Firemaking: the three recipe categories are icons without text; logs is the first, clicked by
  position left of the list (`survey_firemaking`). Recipes are in unlock order; the bot burns the
  highest one it has logs for and stops when they run out. Tested live with Normal Log.
- Recipe pages (Fletching, Runecrafting, Crafting, Herblore; `RECIPE_SKILLS`) share Cooking's
  frame: `survey_recipes` / `create_recipe`. Only the first ingredient's have/need is read, so
  `start_recipe_skill` checks the status bar after Create and tries the next recipe if nothing
  started. A target like "level 5" (or `until_level`) makes the activity skip once reached.
- A rotation step with `"only_while_below": ["Fletching", 5]` is a helper for another skill's
  goal and is skipped once that level is reached. A level is the wrong trigger for supplies:
  Fletching still runs on Normal Logs (Arrow Shaft, Normal Bow) at level 11, so the Normal Tree
  step ended at 5 and Fletching starved. That step now uses `"only_while_stock_below": ["Normal
  Log", 300]` (`Bot.known_count`: the stock list, which the Firemaking page also fills; unknown
  means run).
- `"every_hours": 4` on a rotation step makes it low priority: it starts at most once per that
  many hours (`Bot.step_runs`, kept in the state file) and is skipped otherwise. The bush step
  (for Herblore later) runs so, 3-5 min.
- Counts on recipe cards: one OCR read is not enough ("509 / 1" came back as "509M");
  `_count_below` takes the first of several reads that parses.
- Page check is `on_page` (best matching line in the top bar); the joined title text fails for
  long names because the game title sits right above them.
- Bank guard: with `bank.block_free` or fewer free slots (`Bot.bank_full`) only `SAFE_WHEN_FULL`
  skills run, card skills only on a card done before (`known_targets`, no upgrades) and Cooking
  only food already in stock. A new kind of item is lost when the bank is full.
- A Woodcutting until step names a tree ("Teak Tree"): `until_item` counts its logs ("Teak Log"). Counting the
  card name found nothing, and an unknown count restarted the stall timer every tick, so "Teak until 5000" never
  ended. The running card is the best match over all grid pages, and a re-scrolled card counts as running only
  with a Stop button: with Oak running, Teak (0.82 alike) was marked as running and the bot cut Oak for 10 hours.
- Coal of an until step is never smelted either: Steel and better bars are skipped while "Coal until N" is in the
  rotation (every errand round turned the Coal mined since into Mithril Bars, the goal of 6000 never came closer).
- An until step's item is never smelted (`until_gathering`), also after its goal is reached (3,000 Iron Ore went into bars right after), and its 30-minute stall clock runs only while the
  step's skill runs: "Iron Ore until 3250" lost 304 ore to Steel Bars, spent 33 of 47 minutes smelting, and
  ended "for no ore".
- Item notices are often cut or misread ("Iron O", "Iron ure"); `track_drop` maps them to the one goal item
  (else stock-list name) whose last word they cut or resemble at equal length ("Teak Log" stays apart from
  "Teak Logs"). Without that the "Iron Ore" count never rose and the until step stalled. The smelt hold
  returns before the until check, so it holds the stall clock itself.
- Watchdog (Woodcutting, Mining): when the status bar shows another card than the step started (`target_name`)
  for `mismatch_minutes` (15), the journal gets a warning and the target check runs again.
- "until" steps (`"until": 1000`, target = the item, or `item`): the step runs until the bank holds that
  many (`Bot.until_reached`, counts from the item notices), and is skipped while it does; with no new
  pieces for `until_stall_minutes` (30) it moves on. Sales keep those items up to the goal. Smithing is a
  recipe skill now: a named target reads only its category (`recipe_location`), and the smelting errand
  leaves a Smithing step alone. The GUI has a for/until switch per row, target boxes that suggest the
  cards and recipes the bot has seen (type to filter), and rotation templates (`rotation_templates`).
- Ranged upgrades (with a Ranged Combat step): `_check_bow` puts on the best "<tier> Bow" the Ranged level
  allows (tiers from the Fletching recipe index, levels from the recipe or `BOW_GUESS`), fletched when missing;
  a bow from elsewhere stays on. `ammo.arrows` "best" (default) follows the Ranged level (`best_arrows`).
  A Shop item with bow/arrow/quiver/ranged in its name gets one journal note (`ranged_shop_seen`).
- Combat styles (2026-12-12): a Combat step names its style with `"loadout": "Ranged"` / `"Magic"` (the GUI row has a
  style box; Melee is the default). The game has only the loadouts Melee and Ranged; a third ("Battle Loadout", Shop >
  Combat Upgrades, Attack/Ranged/Magic 10 and 10K GP) is bought by the user and named "Magic". Until then Magic is cast
  from the Ranged loadout: `prepare_magic` puts on the staff or wand of the best standard spell the Magic level and the
  runes in the save allow (`plan_magic`, spells and weapons from the game exe, `magic.min_casts` 50) and selects it in
  the Magic Spells tab (`select_spell`: the cell turns green; spells can only be picked with a staff or wand on). The
  next Ranged turn sees "Combat Style Magic" in the stats tab (`combat_style`) and puts the bow back (`check_bow`).
  A worn wand leaves a 0 placeholder in the bank: that counts as owned. Ranged and Magic steps fight the fixed monster
  (`combat.area` / `combat.monster`), not the Slayer task, and their turn length follows their own level.
- Supplies list (`supplies.rs`, under the rotation in Settings, config `supplies`: item, min, goal; "all potions" = the
  scarcest potion of the skills the rotation trains): the bot fills it by itself since 2026-12-17 (the user's decision; before
  that it only watched). An item under its minimum gets a turn of 10-20 min between two rotation steps, up to its goal
  (`Bot.supply`, the step from `supply_step`: item name -> skill, else the recipe index), also when no rotation step makes it.
  After a real turn the rotation's step comes first, and a turn that brought nothing in rests the item for an hour. `idx`
  stays at the step the turn stands before: use `current()` for what runs. Supplies are never sold below their goal, and
  ore in the list counts like an ore row for the bars (`feeds::kept`). `turn_over` sorts the reasons a step ends with in
  `turn_end`: a new skip reason that is no failure belongs in its `IDLE` list.
- Shop at UI scale 0.659 (2026-12-17): the first card column was cut off and the bright green "Buy" was not read, so an
  upgrade in reach was "not found" at every look. Cards are read from `CARDS_X`, green buttons on their own.
- "Death Rune" and "Earth Rune" score 0.9: compare item names with `same_item` / `other_item`, never `similar` alone.
- `cargo build --examples -p melvor-gui` builds no exe: build `-p melvor-gui` on its own before an install.
- The sidebar names the list (tag Rotation or Supplies), the item and how far it is (`lane_text`); `publish` also runs when
  a turn starts, because a start can take minutes.
- Recipe counts at UI scale 0.73: "1K / 1" read as "1K/l" or not at all, so Air, Mind and Body Rune and half of the
  potions were missing from the list and the step was skipped as "nothing to make". `count_below` takes a lone l after
  the slash as 1 and then reads plain crops, two equal reads deciding. To see which read fails: `--example recipe_lines`
  on a frame saved with `probe --save`. A named step takes only a recipe with the same first word (`named_recipes`).
- Arrows never put on (2026-12-16): the bank search for "Mithril Arrows" took "Mithril Arrowtips" (0.9 alike, in an
  earlier tab), "has no Equip To line" was only logged, and ten Ranged turns fought with an empty quiver. A bank result
  now also needs a last word of the same length give or take one letter (`is_result`), `ensure_ammo` says no when
  nothing went on and the save shows an empty quiver, and a fight without combat xp for 4 minutes (`XpWatch`; also out of
  runes: "3 / 4" Air Runes under Rune Costs, damage 0.00 in the status bar) starts again once and then ends the turn as
  a failure. Zero kills in a combat turn is never normal: compare the Slayer counter or the xp in the save.
- A worn stack leaves no bank stack, so `stock_count("Mithril Arrows")` took the Arrowtips too: `same_last_word`. The
  quiver has to last the turn (`arrows_for`, about 950 an hour).
- Crop names from the save (2026-12-16): the picker's tooltip title read as "ant", "No Con" or "No Compost applied", so
  Corn counted as a crop without stock and won every plot. `known_tip` takes the crop by name, else by its seed count in
  the save. A lost click on Select left the picker closed and the plot was passed over for 6 h: it is checked and clicked
  again, and a picker that stays closed rests nothing.
- UI scale 0.659 (2026-12-17): `bar_extent` was thrown away because the scaled frame had another width, so "298/530" read
  as "25/530" was believed (ten needless meals) and no auto-eat line was read. The bar's ends hold at any UI scale
  (`same_bar`). Check a saved frame with `--example hp_bar`. The recipe card gave "Mthril" for Mithril Arrowtips, so no
  arrows were made and the quiver ran dry: `whole_input`.
- "Repair All Possible" also "works" with a material missing: repaired means the maintenance bar went up. Cows & Sheep
  Pasture VI needs Adamantite Bars besides Normal Logs.
- A fight may wait for the farm only with a known max hit (`fight_may_wait`). A weak monster has no marker on the HP bar,
  so it comes from its stats panel (`learn_max_hit`); the farm, ranch and mill are also tended before each Combat turn.
  HP only has to be above the auto-eat line (`auto_eat_covers`): it does not regenerate, so 60% was rarely met.
- A bar step may mine its own ore (`feeds.rs`, `"mine": true` on a Smithing until step on a bar; the line under its row
  in Settings): a Mining turn (`Bot.sub`, at most 20-30 min) stands in for the step until the ore for the bars still
  short is in, then the bars are smelted. What Mining rows of their own keep comes on top and is never smelted ("Bar until
  50" + "Ore until 100" = 150 ore, 100 stay). Ingredients come from the game's data (`gamedata` "bars"), so Coal counts
  too. Such bars are a stock to use: `bar_reserved` lets armour take them. `current()` is the Mining step while it runs;
  use `cfg.rotation[idx]` for the step itself.
- A Cooking until step on a fish food (a "Sea Bream" supply: Cooking > Basic Food, Raw Sea Bream from Sea Edge) fishes its
  raw fish first (`feeds::cooks`, `raw_fish` from the fish table, a Fishing sub turn of at most 30 min), then cooks. Before,
  the supply turn only cooked, found no raw fish and rested an hour every round.
- Following the Slayer task during a fight goes by the save's monster name (`other_monster`): the status bar check took
  "Mind Golbin" for "Golbin Ambusher" (both hold "Golbin") and fought on for 17 minutes without a Slayer kill.
- The armour check asks the save first (`gear_absent`): a bank search for a piece that is not there clicks every result
  twice, and the check took 16 minutes. At UI scale 0.659 the Sell block's "All"
  reads as "AJI" and its header as "sell Item": check a frame with `--example bank_panel`.
- Magic spends the strong spell first (`turn_damage`): out of runes the turn goes on with the next one. A whole turn of
  Air Strike gave 4,400 Magic xp an hour while runes for 144 Air Waves lay in the bank.
- Gear names need the same first word (`same_gear`): a worn Fire Battlestaff counted as the Air Battlestaff.
- The running monster comes from the save header (`name_fight`): a finished Slayer task goes on with the next one by
  itself, and the status bar cuts names ("IL"). Rainbow Slime ate the food and Blue Slime was kept out for a day.
- Max HP in a fight is checked against the Hitpoints level (`hp_max_level`): "25/50" at 530 came back three times.
- "Will Replace" reads as "WII Replace" at UI scale 0.659 (`WILL_REPLACE`): the worn scarecrow was put on every 10 min.
- The Creating panel's "Stop" sits at 0.52 of the height at UI scale 0.659: look for it from 0.25, not 0.55.
- Out of arrows or runes is seen in the save at once (`out_of_shots`) and the turn picks another spell or arrows with the
  time left; `XpWatch` (four minutes without xp) is the backstop for every other cause.
- The Ranching badge is also handled during a fight that may wait (`fight_may_wait`), at most every 30 min: with three
  Combat steps in a row the fences waited for two hours.
- The status bar also shows "Ranching" while its page is open (`PAGE_SKILLS`): a fight looked ended when the user had
  looked at the ranch.
- Combat's Toolbelt in the save lists the selected loadout first and the others after it (`Save::toolbelt` reads all).
- Potion batches (2026-12-16): one Herblore batch takes about 30 s (Preparing, Heating, Stirring, Bottling) for 10 or
  more potions. The all-potions top-up worked out its wait from a speed (17 s for 50) and stopped every batch before the
  end: no potion came in for two days, each logged as "ran but none came in". It now waits until the save shows the
  goal (`topup_seconds`, with the batch time read from the panel: Farming Potion takes 142 s), and a tier that does not start falls back to the one below (`lower_tier`).
- Max HP is 10 per Hitpoints level, at most 990: `parse_hp` takes a four-digit maximum ("303/5207" for 520) as the bar's
  edge read as a digit. It made the max hit ten times too high (442 for 44), and the bot ate at full HP and fled.
- The Slayer Masters popup has a Fight Now of its own in the right panel once a master is selected ("Base Reward: 26 per
  kill"): `slayer_masters` reads no card right of 0.76 of the width.
- Slayer masters (2026-12-14): Ranged and Magic steps fight the task of another master than Melee's, the one fought
  longest ago (`pick_master`, `master_runs` in the state; `combat.vary_masters` false turns it off), via "Slayer
  Masters" on the Combat page and the card's Fight Now (dark = cannot start, skipped). The popup closes with the red
  "X" top right, above the band `close_popup` reads (`close_masters`). Too strong or none left: the fixed monster.
- Within one Ranged or Magic turn the master's task goes on after a restart (`turn_master`), and a monster whose known max
  hit reaches 0.9x the auto-eat line is never picked (Mangrove Mantis, 137 at 131). `RunState.slayer` is Melee's task;
  the window shows `combat.turn_task` in the other turns.
- Gear takes several steps of varying length: a Stop after the panel's seconds came before the first piece was done, and
  "Made 1 Adamant Platelegs" was logged with none made. `make_item` compares the bank in the save before and after
  (`came_in`) and tries again with more time. By the item's name alone every "Mthril Arrovvtips" counted as not made and no
  arrows came: an input that went down counts too. The probe prints what is worn.
- The game drops to about 6 frames a second while the displays are off: typed amounts need longer pauses (mill), the bank panel and
  the spell cell are drawn late, so look again before calling them failed.
- "Standard Spells" can read as "'S Standard Spells" (its icon): the spell grid is placed from that line, so it is cut at
  "Standard" (`words_only`). Check a frame with `--example spells -- <frame>`. `make_count` watches the status bar while
  it waits: a Create that ended early once left the bot asleep for two hours.
- The Cooking category list needs `read_union`: one read left out "Basic Food" at UI scale 0.659 and three Cooking turns in a row were
  skipped as "nothing to cook". `--example cooking` reads the page live without making anything (bot stopped).
- With every other master's task too strong, a Ranged or Magic turn takes Melee's task instead of the fixed monster.
- A Mastery Guild notice ("Slay 540 / 600 Enemies using Magic Combat") covers the Farm Buildings panel during Magic and
  Ranged turns: `open_mill` moves the pointer off it (`clear_notice`; the real mouse only when allowed).
- Loot lines leave out what the bot moved itself (`BankMemory::moved`: gear put on, what the slot held, items made):
  a switch to Adamant Arrows counted 382 Mithril Arrows as loot.
- The auto-eat line is kept in the state (`RunState.auto_line`; else a fifth of 10 x the Hitpoints level): right
  after a restart it was unknown, `combat_hard` let Mangrove Mantis (max hit 137, line 139) through and Ranged ate
  7 food in 3 minutes.
- A combat skill heading the status bar is a monster's name with "Combat" unread (`COMBAT_PARTS` in `status`):
  "Magic Cow" read as Magic | Cow, and the fight was "over" and restarted every 30 s.
- Upgrade variants compare their bracket (`same_variant`): "Fireflies in a Jar (Firemaking)" scores over 0.9
  against "(Farming)", and the Farming jar came out as a Firemaking one.
- Cooked food below the best kept foods is sold ("no use any more"): the user's choice (2026-12-19).
- A named recipe step whose card the read missed (the last card, "Death Rune") still asks `create_recipe` for it
  (`unread_named`), which scrolls the list.
- The Slayer Task block on the Combat page shows the master fought last, also by Ranged or Magic. Melee keeps its own
  master (`RunState.melee_master`) and starts through that master's Fight Now: it once took Allevia's Rainbow Slime from a
  Magic turn while Kuren's Golbin waited.
- The task block is read during a fight only when the fight is Melee's own task (`CombatState.other_task`): with Melee on
  Allevia's Rainbow Slime the block overwrote Melee's Magic Cow and the journal said "Task done: Magic Cow" with 10 to go.
- The recipe index only grows (`RecipeIndex::learn`: a rebuild keeps what the read missed, every recipe turn adds what it
  reads): a rebuild missed the last card, so the Death Rune supply had no step and stood at 85 of 300 for two hours.
- The lock screen's picture (LockApp) is on the ordinary input desktop, so `OpenInputDesktop` said "not locked" and every
  real click went to the lock screen ("the picker did not open" 8 times in a row, bait list never open).
  `screen_locked` asks the session state first (`WTSSessionInfoEx`).
- One missed tooltip ended the crop scan after two crops and Onion won over the scarcer Corn: `choose_crop` hovers an
  icon without a tooltip once more. The bait label reads as nothing right after a switch: `choose_bait` looks again
  before it warns "none selected" (that warning followed every switch).
- The bank panel's tab reads as "BankSettings" too: the gear check took it for the item's name ("BankSettings equipped
  for Combat"). `PANEL_TAB_WORDS` allows the lost space.
- The bank title "BaitBox" was no "Bait Box" for `same_last_word`: the boxes stayed shut for a day and a half and the
  Glowfin Bait ran out. `is_result` takes a title that differs only in spaces.
- A fight found running after a restart has no known task owner: `resumed_own` takes the block as Melee's only when the
  monster is Melee's task. It read Allevia's Rainbow Slime, and Magic Cow counted as done at 148 of 158.
- A "too hard" mark (`hard_key`) counts for one combat style: Melee ate 7 food in 3 minutes on Rainbow Slime just after
  Magic had done a whole task of them on 27 food, and the mark kept Magic and Ranged off it for a day too.
- Crops with seeds for 24 plantings are picked before the scarcest one (`LASTING_PLANTINGS`): Sourweed (38 seeds) ran
  out while the PC was locked, and without the real mouse all four herb plots stood empty with 85 Penril seeds in stock.
- The status bar read "SlovvPotionPI-A": the all-potions step took it for another potion, called Slow Potion "not
  started" and left it running, so 484 came in under the next steps. `is_other_potion` asks which potion is closest.
- An item no recipe page shows (`RecipeIndex::missing`, Rune Platebody) starts a whole read of the pages once a day, not
  at every armour check: that read takes 3.5 minutes. One read counts for every missing item (`not_shown`).
- Every Combat loadout has its own Combat Potion slot, and the gear check only saw the selected one: 160 Ranged Potions lay in the
  bank while the Ranged loadout fought without. A Combat turn now puts "<Style> Potion" on its own loadout
  (`wear_style_potion`, `Save::combat_potion`), also over another potion; the gear check leaves Combat potions alone.
- Settings > Potions (config `potions`: {"Melee Potion": {"make": false, "equip": false}}, `potion_allowed`): per potion
  whether "all potions" keeps it in stock and whether it is put on (the gear check and `wear_style_potion`). Only switched-off
  potions are written; the rows come from the recipe index plus the three combat style potions. Combat potions go fast
  (about 12 a minute in melee, 160 in a 28-minute Ranged turn).
- `combat.wait_for_auto_eat` (a list of monsters) keeps a monster out until an Auto Eat upgrade is bought
  (`Save::shop_bought`): the auto-eat line is a share of max HP, so a few Hitpoints levels alone would let it through.
  While one waits, the Shop look also reads Combat Upgrades. Auto Eat 2 costs 500,000 GP and wants the Venom Pit dungeon
  done twice (the bot does no dungeons); the bot saves up for it only once gold is the one thing missing.
- The Magic armour check reads what is worn from the save (`worn_with`, `worth_trying`): with Adept pieces on, searching the
  bank for lesser ones took two minutes at every change of element.
- Named recipe steps ("only" or until): the best match only. "Fire Rune" scores 0.82 against "Air Rune", and an "Air
  Rune only" step made Fire Runes; a running other recipe of the skill no longer counts as doing the step.
- Gear only for the styles the rotation fights with (`combat_styles`): an enabled Combat step means melee
  ("loadout": "Ranged"/"Magic" or the target names another style); without one the armour check does not run.
- Sacrificial Anvil (a Smithing step with "anvil": true, the Anvil tick in its row): outputs are destroyed
  for their sale value. `set_anvil` reads the tick beside "Use Sacrificial Anvil" (`_anvil_box`) and clicks it;
  every other Smithing create (smelting, gear, make_count, smith_one) turns it off first and makes nothing
  when that fails, and a click that does not read as changed is clicked back. Not with until or stockpiled bars.
- Gear smithing never spends a bar a rotation step gathers (`bar_reserved`: a "Smithing: Mithril Bar" or an
  until step on it); a "Mithril stock" rotation once saw its bars become a Mithril Platebody. An upgraded
  (u) piece counts as owned when smithing ahead. Ironsteel Bar is in `BAR_ORDER` (from Iron Ore).
- Smelting rules: "from N ore" plus an optional "until N bars" (`until`, counted in the bank).
- Ironsteel Bar (3 Iron Ore + 1 Coal) sits in the "Star Forge" section below the bars, in the left column, which
  starts at 0.14 of the width at UI scale 1.10: `read_smelting` reads from 0.13, top and scrolled to the bottom,
  and `smelt` scrolls for it. With a better bar unlocked the ore waits for Coal instead of becoming the plain bar
  (`smelting.fallback` true brings the old fallback back); 3,000 Iron Ore once went into Iron Bars at 0 Coal.
- Window: the rotation list has a drag handle per row (drop line in the tab colour; arrow keys on the
  focused handle move a row), target options are read once per render (`_options_cache`), templates
  have Duplicate, an until step shows "have of goal" with a bar, status names are matched to known
  names (`_known_name`: "NorrnalTree"), and Farming/Ranching are small tables (`FactTable`).
- v0.11.8 (2026-12-02): Thieving's Start turns into Stop while active; Shop categories follow the old
  sidebar order; Astrology's selection screen got star-map previews (check `Astrology: Select`).
- Window speed: under Tk 9 (Python 3.14) a ttk widget costs 1-2 ms to make and ~1 ms to destroy (a plain tk
  widget 0.02 ms). Never rebuild widgets on a poll: `FactTable.set_rows` keeps its cells (the farm table's
  "Next ripe in" countdown rebuilt ~25 labels every second), the rotation keeps each row's widgets
  (`_render_rotation(only=row)` rebuilds one row), `_sync_facts` only grids rows whose visibility changed.
  `poll` logs "window: refresh up to N ms late" every 10 min when it lagged (over 300 ms late or 100 ms spent).
  Switching to the Settings tab still costs ~150-300 ms: that is Tk drawing its widgets.
- Rotation rows show what the bot knows (`Bot.step_note`, refreshed every 5 s): until progress ("995 / 3,250"),
  the last skip reason ("skipped 18:37", full text as tooltip), and a step done for good (until goal or level
  reached, helper no longer needed) gets a green "done" note and a thin line through number, skill and target
  (a placed 2 px frame; the controls stay usable).
- Targets for the self-choosing skills (rotation row, `TARGET_HELP` in the window): Fishing "auto" / "food" (always
  the best-healing fish) / "xp" (food ignored) / a spot name; Thieving "auto" / "uniques" (below) / "safest" (highest chance) /
  "min 70%" (own minimum for that step) / an NPC name (location from `thief_survey`, `npc_min_success` 30);
  Cooking "auto" / a recipe name. "auto" is never saved. Firemaking and Combat stay "auto" (`FIXED_AUTO`).
- Thieving target "uniques" (`Bot.unique_target`): the target with at least `uniques_min_success` (40) and a max hit
  under 0.9x the auto-eat line (never past it: the Miner, max hit 174 at auto-eat 99 of 400, took HP from 253 to 154
  between two looks; a Thieving tick takes 5-20 s) with a rare drop the save has never seen (every rare drop, as the game's collection tick counts them: with Toolbelt items only, nothing was left under the line and it fell back to the Farmer, all found, while the Citizen had Lemon open) (`Save.ever_had`: bank stacks, Toolbelt slots,
  bank statistics; a worn Balaclava has no stack), most xp per second first; none left -> "auto". On "auto" the
  bot collected 28 Craftsman's Monocles. Uniques, xp and max hits come from the game's own exe
  (`bot/gamedata.py`, read-only, cached in `logs/gamedata.json` per exe size and mtime, ~15 s in a thread on a
  new build). That data stays out of the repository.
- A Thieving target whose max hit reaches 0.9x the auto-eat line (`Bot.thief_risky`, max hit from the game's data via
  `target_damage`; the Herbalist's herb-seed turns) is watched with short waits and stopped before the smelt check and
  the errands (`leave_risky_thief`); the next tick starts it again. That is not enough for a target far past the line.
  Backup eating also takes the game's max hit when the marker is not read.
- Thieving food (`thieving.food`, Salmon Sushi: +85 HP and +20 Stealth in Thieving): equipped instead of another food
  when the bank has `min_food` of it (at most hourly), and first in `food_choices`. The Cooking step first makes it up
  to `thieving.food_goal` (300) through `make_item` (Sushi Base from Grain + Seaweed, then 4 sushi per Raw Salmon);
  `Bot.can_make` counts what the bank's ingredients allow from the recipes in the game's data (`gamedata` "recipes").
- Fishing for the Thieving food (`Bot.supply_short`, `supply_spots`): the bank should hold the raw inputs for
  `fishing.supply_batches` (2) x `thieving.food_goal` sushi (150 Raw Salmon, 150 Seaweed; Sushi Base in the bank
  counts). A spot that brings a short supply scores `supply_boost` (3) times more in `choose_spot`, without the random
  variety pick. What a catch brings comes from the game's data (`gamedata` "fishing": fish shares and special items,
  containers opened: Rapid Runs 0.54 Raw Salmon, Sea Edge 3 Seaweed via Seaweed Clump). The OCR fish table had Rapid
  Runs as Herring and no Salmon or Seaweed at all.
- A target the user picks by hand (Thieving, Woodcutting, Mining: the status bar shows another card than the step started, within 10 min of the user playing, seen twice 20 s apart) is kept until the next activity (`user_pick`): the periodic target check skips. The user took Fisherman over Craftsman, whose unique drop was already found.
- Rotation steps can be switched off (`"enabled": false`, a checkbox per row in the GUI).
- Firemaking leaves `firemaking.keep` logs of every kind: the game burns until the logs are gone,
  so the bot caps the activity time at (logs - keep) x seconds per log.
- Hold buttons ("Hold to Water", "Hold to Open") use `Game.hold` (button down, wait, up).
  `open_items` opens containers in the bank (Bird Nest, Bait Box) through the "Open Item" block.
- Text heights shrink with the window: a fixed minimum height silently dropped recipe and spot
  names at 2426 px wide. Keep such thresholds low (`px(11)` to `px(13)`) and rely on structure.
- Combat is an activity (`start_combat`, `tend_fight`): any combat skill in the sidebar opens the
  page "Combat"; the status bar then reads "Combat <monster>". Stance decides what is trained
  and depends on the weapon (with a 2H sword: Slash = Attack + Strength, Crush = Strength,
  Block = Defence, all with Hitpoints). The tooltip that said so no longer shows on a posted
  hover, so `combat.stance` "keep" (default) leaves the stance the user set; a named stance is clicked. HP is the
  bar top left, in a band measured in px from the top (not a fraction of the height); never
  read left of 0.11 w, sidebar levels like "15/99" look like HP. The bot runs from combat before
  it switches activity and when the food is gone.
- Slayer: the Combat page has a "Slayer Task" block (master, monster, "12 / 27") with "Jump To Enemy",
  which starts the fight with the task's monster (`slayer_task`, `jump_to_enemy`). With
  `combat.mode` "slayer" (default) the bot follows the task and jumps again when the monster
  changes; "fixed" uses `combat.area` / `combat.monster`, which is also the fallback.
- A fight is never left alone. A Slayer monster (Scarecrow) took about 4 HP a second: the start-up
  trips to the smithy, farm and bank brought HP from 125 to 58 of 170. So while fighting the tick
  skips the smelting and farm checks, looks again within about a second, eats below
  max(eat_below %, 2.2 x the worst HP drop between two looks) and runs when HP is still under a
  quarter after eating. Stop a running fight (`run_from_combat`) before restarting the bot by hand.
- `open_combat` also accepts the "Run from Combat" button as proof of the page: the title is not
  always read during a fight. One status-bar read without "Combat" is checked a second time
  before the bot believes the fight is over.
- Shop costs are chips: icon, a coloured "have", a white "/ need". OCR splits the two numbers
  and reads the slash as a 1, so `cost_chips` finds the dark chip boxes and `read_cost_chip`
  cuts each number out by colour and reads it inside a rendered sentence (`sentence_read`). The
  enlarged strip read is only the fallback. `Bot.learn_prices` votes over reads (prices never
  change); the gold owned comes from the reads that agree with the top bar. Materials are icons
  without names.
- Buying (`Bot.read_shop`, `Game.buy_upgrade`): bank slots first, then the cheapest upgrade in
  reach, never below `shop.keep_gold`. Cards with the same name ("+25 Bank Slots") are told apart
  by their level requirement.
- Selling (`sell_candidates`, `sell_for`, `Game.sell_item`): only what the bot gathers and makes
  (logs, ores, bars, cheap food), never loot, never the reserves in `sell.*`, never the best foods
  or equipped food. It appraises first and sells only when the surplus covers the whole gap, at
  most one round per look at the shop. `sell_item` types the amount, checks that the game shows
  the same number and only then holds "Hold to Sell Items".
- The Shop's category list scrolls and keeps its position (Woodcutting is below the fold):
  `_shop_category` scrolls it both ways before giving up.
- Bank search: the box resets when the Bank is opened from another page, not when "Bank" is
  clicked while already there. The lone "x" that clears it is not always read by OCR;
  `_clear_bank_search` then uses the remembered spot or Backspace in the box.
- Armour (`Bot.check_armour`, `Game.gear_panel`, `equip_gear`, `smith_one`): per piece (Helmet,
  Platebody, Platelegs, Gloves, Boots) the best normal tier the Defence level allows
  (`ARMOUR_TIERS`; levels beyond Iron are guesses, the bank panel's own requirement decides). A
  piece in the bank is put on ("Equip To" in the Equip Item block, Combat loadout); a missing one
  is smithed once (Create, then Stop after the first) and put on; lower normal tiers are sold,
  better ones kept. Runs when Defence reaches a new tier or every 6 hours (`armour.every_hours`);
  one run is about three minutes of bank work. Weapons are not handled yet.
- Skill gear: every skill has its own Equipment Loadout (helmet icon at the right edge of a skill
  page; the panel opens when the pointer comes from elsewhere, slots show no tooltip and a
  background click on a slot only closes it). Gear with a skill bonus is a "Toolbelt" item and is
  equipped from the bank: the block "Equip to Toolbelt" lists "Equip To: <Skill> Utility <n>" with
  "Will Replace: <item>" (taken), "Achieve <...>" (locked) or nothing (free). `toolbelt_items`
  finds them by typing "Utility" in the bank search, which also matches type and description
  lines. A worn item leaves a placeholder with 0 pieces, so the stack is read first ("Sell 0 for").
  Only a free slot is filled; the click itself was never seen live (no spare item in the bank).
  "Equip Item" on ordinary Equipment points at the Combat loadout.
- Journal: `Bot.event(kind, text)` adds a line the GUI shows (kept in the state file). Levels come
  from the whole sidebar (`skill_levels`, at every farm check) and from the status bar; a level
  that drops or jumps more than two is believed only when read twice. Gold comes from the top bar.
  What came in is followed through the item notice bottom right (`read_drop`, "+1 Maple Log" over
  "774 in Bank"): `track_drop` keeps the first and last count per item and `flush_drops` writes one
  line per activity. A count that drops or jumps by more than 200 restarts the baseline, so a
  misread never inflates the gain.
- The time of the last look at the Shop is kept in the state file: a restart must not trigger
  another look and with it another round of selling.
- Duplicates (`sell.duplicates`, `Bot.sell_duplicates`): sold on their own about once an hour, not
  only when gold is short. One piece stays, and the worn one counts: the bank panel of a worn item
  says "Will Replace: <itself>" in its Equip block (`worn_in_panel`), and then the whole stack goes.
- Toolbelt slots are not only "<Skill> Utility": a Balaclava sits in "Thieving Helmet". The gear
  check searches the bank for every word in `Game.TOOLBELT_WORDS`.
- When a plot is ready the sidebar shows a red "!" right of the Farming level. `Game.farm_ready`
  looks for it (one OCR of the sidebar strip, about 0.6 s) twice a minute, and the farm is tended
  then; otherwise only every `farming.check_minutes` (60) for watering and plot prices. The other
  errands (bank items, gear, ranch, shop) run on `errand_minutes` (10), apart from the farm.
- Farming has tabs (`FARM_TABS`: Allotments, Herbs, Trees, Flowers, Orchard, Mill Farm (from The Grain
  Mill), Compost Bins) in two rows, read in a band from 0.04 to 0.24 of the height (at UI 0.68 a band from 0.08 found none, and herbs stayed unharvested). `tend_farm` visits each:
  harvest, plant ("Plant" or "Begin Compost"), water, and the price of the next plot for sale
  ("Purchase to Unlock"). Those plots are upgrades like the Shop's: `read_shop` adds them to the
  list ("Allotment plot", "Herb plot") and `buy_plot(tab)` buys one.
- The product picker of a plot ("Product: Select", a grid of icons) ignores background input: a
  posted click selects nothing and a posted hover shows no tooltip. `Game.choose_crop` uses the
  real mouse (below): Select sits `PICKER_SELECT_DX` right of the "Product:" label, the grid opens
  under it (`PICKER_GRID`, 4 wide; clicking an icon selects it and closes the grid). The tooltip
  gives name, seed needed / owned and the crop in the bank; a locked crop shows only "Farming Level
  N", and crops unlock in grid order, so the scan stops there. Empty plots get the crop with the
  smallest stock among those with enough seeds (stock rotation); nothing plantable keeps the plot
  as it is. Only the three rows without scrolling are read.
  The tooltip's title is the line right above "Input" (within 110 px of the seed row): the plot's
  own label ("Potato Fertiliser") sits higher in the read box and was taken for the title. Live
  checked 2026-11-20 at UI scale 0.99: Potato 116/3 seeds, 1669 in the bank; Onion 99/3, 280.
- Bait: the dropdown under "Select Bait" opens a row of stack tiles (posted click opens it, but a
  posted click on a tile selects nothing and posted hover shows no tooltip). Each tile has a muted
  blue badge with its count; the selected tile has a green background (`Game._bait_tiles`).
  `_pick_bait` (real mouse) always takes the biggest stack, which spreads the use over all baits;
  the bot does this when a fishing run starts and every `fishing.bait_minutes` (15) while it
  fishes, only while the user is away. An open bait list covers the label; a posted click on the
  open water closes it (and nothing else in the fishing scene reacts to it). Bait Boxes are opened
  with the Bird Nests (`open_items.names`).
- Thieving locations: "Select Location" opens a panel of location cards, each with a "Select"
  button; both work with posted clicks (a second click on the header closes the panel, so
  `thieving_locations` first checks whether it is open). The current location is the small grey
  text right of the header (read with `read_union`; one pass gave "LOMO'.nm District").
  `Bot.best_thieving_location` reads every location every 3 h or after a Thieving level-up
  (`thief_survey` in the state file) and goes where the best NPC with at least `min_success` gives
  the most xp per second (`ThiefTarget.rate` / `Bot.thief_rate`: "+13" xp under the portrait on
  success only, "3.00s" per attempt plus `stun_seconds` (3, a guess) after a failure).
  `min_success` was 90: only Thug (100%, +9) passed and the bot never left Lowtown; it is 50 now
  (the user prefers xp over food; backup eating covers the failures).
  The NPC column and the Stalls column right of it are read (same card layout: name, "+xp", "6.00s",
  success, Start), without scrolling (a 4th NPC is below the fold); Locked Chests and Heists are skipped.
  Stalls compete with NPCs on xp per second under the same `min_success` (Cooking Stall: 100%, +10, 6 s =
  1.67 xp/s, so it rarely wins). The survey's best is started by name (`Bot.thief_best` ->
  `start_thieving_npc`): a live read can miss every "+xp" (at a narrow game window the sidebar covers
  them) and `start_thieving` then took the last card: "best target Craftsman" while it stole from the Chef.
  xp and seconds per NPC are fixed and kept in `Bot.thief_xp` (state file): a survey at 1364 px read every NPC
  as "+?" and a stall won with 2.65 xp/s over Craftsman 4.10. A success read over 100 ("3664%") is divided by 100.
  Stalls still get their own time for their loot (`Bot.stall_turn`): `thieving.stall_share` (0.3) of the Thieving
  time in turns of `stall_minutes` (15), the stall stolen from longest ago first (`stall_runs`, state file), any stall
  with `stall_min_success` (40) or more. The phase clock (`thief_phase`) runs in wall time and survives restarts;
  the switch happens at the periodic target check (`reselect_minutes`). Named, "safest" and herb-seed turns skip it.
- Thieving header at UI 0.68: the HP text sits left of 0.40 of the width and one OCR pass never read
  "+281 HP 349", so the bot equipped Lobster, Glowfin and Shrimp in turn and skipped Thieving with
  "0 equipped". `_eat_header` finds Eat (or the "ENTER" hint under it) with `read_union`; HP and the
  food line are placed from it, the food line read at three scales, raw and cleaned, with a vote.
- Thieving safety: a header read once gave HP unreadable and food 0 with 298 equipped; the bot then
  sat at 22/180 HP without eating and left with "out of food". Now: HP is read up to three times,
  an unreadable HP after a low one (or three in a row) eats blind, "out of food" needs three zero
  reads in a row, and while the user plays `emergency_eat` still eats on the Thieving page
  (no navigation). A farm badge that leads to nothing is ignored for 30 min, so errands stop
  pulling the bot off the Thieving page every minute.
- Eating: the game has its own auto-eat. The own HP bar (Combat and Thieving) carries a white line
  where auto-eat fires (shrimp icon) and an orange one at the opponent's max hit (sword icon; parked
  at the left end when there is none). `Game.hp_markers` reads both; the bar's ends are measured at
  full HP (red fill spans it all) and cached per page in `bar_extent`, because the empty part is
  dark navy and has no clean edge. The bot eats only as a backup (`Bot.backup_eat_limit`): below
  the auto-eat line or within 1.1x the max hit, at most twice per look; it runs only when HP is
  within one max hit after that. The old rule (2.2x the worst drop between looks) ate 72 pieces in
  nine minutes. HP text "145/270" in the top bar is the bank count, not HP (cy above 80 px).
  When the max hit reaches the auto-eat line the backup limit is 1.6x the max hit: a Crafting Stall
  (max hit 109, auto-eat 98) left HP at 101-117 of 400 six times in ten minutes, one hit from death.
- Stall turns skip a stall whose remembered max hit reaches 0.9x the auto-eat line (`auto_line`, else 25% of max HP): the Crafting Stall (max hit 108-114, auto-eat ~100 of 400) killed the character once and left HP at 110 later.
- Max hit per target (`Bot.max_hits`, state file): the marker is not always read. At a Crafting Stall it came back
  None, the backup limit fell to the auto-eat line (97 of 400) and a hit of up to 109 killed the character
  (2026-12-06). The highest max hit seen per target (status detail) stays; reads at 60% of max HP or more are ignored.
- Auto Eat upgrades (Shop > Combat Upgrades: Auto Eat 2 needs Hitpoints 40 and 500K GP) only
  matter when an opponent's max hit reaches the auto-eat line. `Bot.note_auto_eat_short` records
  that (journal warning, `auto_eat_short` in the state file); for a week after, `read_shop` also
  reads Combat Upgrades (keeping only the Auto Eat cards) and `shop_rank` buys them right after
  bank space.
- Farming page OCR: the white "Plant" on its bright green button is missed by page-wide OCR at
  every scale (the plots stood empty for an hour). `Game.green_buttons` finds green buttons by
  colour (cv2 connected components) and reads each crop on its own; `_farm_lines` adds them.
- Compost: unlike the product picker, the compost picker ("Compost: Select") takes posted clicks
  and hovers. Before planting, `_tend_plots` presses "Apply Compost" (above Plant); when the plot
  says "No Compost selected" or "Not enough", `choose_compost` tries the tiles in order
  (Fertiliser first, +30% crop; it comes from Ranching) until the warning is gone. Select sits
  `COMPOST_SELECT_DX` right of "Product:", tiles at `COMPOST_GRID`.
- Item notice names were cut ("Death", "Dea Rune", "Penril", "Normal"): OCR splits a long notice line
  into pieces. `read_drop` reads from 0.78 of the width and joins the pieces on the "+N" row. When a
  learned name is still not found, `item_info` takes the one bank result whose title starts with it.
  A name with "Potion" is kind gear (their "Consumable: Yes" made them food).
- New items: an item notice whose "N in Bank" is no more than the "+N" just gained is the first of
  its kind. `Bot.track_drop` queues it (`learn_queue`), and on the next errand round `learn_items`
  reads its bank panel (`Game.item_info`: description and a kind from `ITEM_KINDS`: container,
  compost, bait, gear, food, seed) into `item_catalog` and the journal ("Learned"). The existing
  routines then use it (compost tiles, biggest bait stack, food list, gear check, crop choice);
  containers have to be added to the open-items list. `catalog` is the Shop price memory, a
  different thing: do not reuse the name.
- Patch scripts: a `\b` inside a plain (non-raw) Python string in a patch script lands in the
  source as a backspace character (the pop-up filter and a regex silently matched nothing). Write
  patch scripts with raw strings, and scan for control characters after patching.
- Hunting: an animal needs a trap of its type (Wild Chicken and Wild Cow: Snare), made in Crafting >
  Hunting Traps (Basic Snare: 2 Stick from bushes, 3 String, 1 Stone, 2 s each).
  `Game.start_hunting` selects the last animal with a Select button, picks the first trap tile with
  traps under "Select Trap" (the warning reads "No Trap selected!" or "Not enough Traps in Bank")
  and presses Begin Hunting; all posted clicks. Out of traps, `Bot.start_hunting` makes
  `hunting.traps_goal` (40) with `Game.make_count` (Create, wait, Stop) and tries again.
  `Bot.start_hunting` tries the animals best first (Greentail Bird needs a Small Bird Catcher and
  Binoculars); the trap recipe is "Basic <trap type>" from the panel (`hunting_trap_type`). An
  animal that does not start is passed over for 3 h (`hunt_failed`). Trap tiles are centred and
  their number varies per trap type: `badge_tiles` finds them by the blue count badge (bait too).
  Traps are used up fast (about 96 Basic Snares an hour). Snares and catchers need String, made in
  Crafting > Materials & Gems from Flax (Flax Bush); two supply steps before Hunting cut Flax and
  make String while the bank has under 150 (`"only": true` limits a recipe step to its target).
  `make_count` keeps the recipe's inputs (`recipe_inputs`) and the bot notes them as stock.
- `Game.px()` multiplies by the tuned scale (0.866): constants are in reference units, i.e. frame
  pixels divided by 0.866. Measuring in frame pixels and passing them to `px()` lands 13% short:
  the compost Select was missed that way.
- Recipe counts can read "2K / 2": `_count_below` parses K and M with `parse_amount`.
- The Bank page counts as open on "Bank Space", "Bank Value" or "Tab Value": in a narrower game window
  (1956 px) the sidebar covers "Bank Space" (read "k Space") and every bank errand failed.
- `_open_bank` clicks Bank again when the page did not come up (a lost click left Cooking open
  and the Combat food was never equipped).
- Firemaking stops at the reserve by looking (`Bot.tend_fire`, every 2 min while burning: the
  Firemaking page count, then Stop Burning), not only by the time estimate: the logs burn faster
  than the page's interval, and 734 Normal Logs went down to 37. The counts it reads also update
  the stock list, which the Normal Tree supply step goes by.
- Recipe counts of 1,000 and more show as "1K / 1": before the K parse, Runecrafting saw no rune
  recipe at all (Rune Essence 1.66K) and made wizard gear from Wool instead.
- Weapon: `check_armour` also handles the weapon by Attack level. `Bot.weapon_type` finds the type
  of the normal weapon worn ("2H Sword") once in the bank and keeps it a week (`weapon` in the
  state file); a weapon from elsewhere gives None and is left alone. A new Attack tier (10, 20 ...)
  triggers the check as a new Defence tier does.
- "2H" is the one digit in item names: recipe names (`_recipes_on_screen`) and bank titles
  (`item_title`) keep it ("Copper 2H Sword" was read as "Copper" and never found).
- Recipe lists scroll: `category_recipes` reads, scrolls 6 notches down, adds what appeared
  (`Recipe.below`) and scrolls back; `create_recipe` scrolls when a card is not on screen. The
  Platebody of every Gear category is below the fold.
- Bank search: when the placeholder is hidden by an old word, `_bank_matches` clicks the remembered
  box and clears it with Backspace instead of giving up.
- Farm timing: after a visit with nothing to do the badge is muted for a while (it once looked lit
  every minute without work; the cause is unknown, an empty herb plot does NOT keep it lit). That
  mute made the bot miss ripe potatoes by seconds. `_note_timers`
  reads the growing plots' time left on each tab (loose OCR, "h0h 21m 5": minutes are the anchor)
  into `next_ready`; the bot comes back then (`farm_ready_at`) and mutes the badge only until then.
- Tree seeds drop while cutting that tree (Oak Tree Seeds from Oak Trees; quests and the Woodcutting
  Mastery Guild give some). A tree plot with "Not enough Seeds" puts its product in `Game.seedless_crops`,
  and Woodcutting tree steps (not bush steps) cut that tree until the plot can be planted.
- Seeds are not for sale: the Shop's Farming category has Farmhands, Pest Control, the Grain Mill,
  Wine and Scarecrows; Items & Materials only sand and water. Herb seeds come as drops (Hunting,
  Thieving, Combat, Bird Nests).
- Scarecrow (pests on the plots show as a red bug count): `Bot.check_scarecrow` every 3 h equips one
  from the bank on the Farming Toolbelt, or buys a stack in Shop > Farming > Farming Items &
  Materials (`Game.shop_item`: such cards have no "Buy limit", so `survey_shop` skips them; the
  "Jump to" icons bring the section up). The amounts follow the Buy Quantity at the top (the user
  keeps 100: 5,000 GP and 500 Normal Logs for 100 scarecrows). The bot buys only when the
  "Hold to Buy" button is green: the red "have" of a material chip is not always read. The Normal
  Tree supply step aims at 800 logs for this.
- Compost: before planting the bot presses Apply Compost with the plot's chosen compost; when that
  runs out it tries the other tiles, so Compost from the Compost Bin gets used once it is made.
- Starting the bot from an agent session: a process started with Start-Process belongs to the
  session and dies when the session restarts (the bot stopped silently, the window was gone).
  Start it detached: `Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments
  @{CommandLine='"<repo>\.venv\Scripts\pythonw.exe" -m bot.gui --start'; CurrentDirectory='<repo>'}`.
  Day to day the user runs the installed exe (`%LOCALAPPDATA%\Programs\MelvorBot\MelvorBot.exe
  --start`, data in `%LOCALAPPDATA%\MelvorBot`). To test from source, stop it first and copy its
  `config.json` and `logs\state.json` over; never let two bots run on the game at once.
- Top-bar buttons: click the icon, not the label (`Game._top_icon`). After the Cooking page had been
  read, a click on the word "Bank" was lost every time (the Combat food was never equipped); the
  icon above it always took the click. Same for "Shop".
- The HP bar ends (`bar_extent`) are kept in the state file and measured whenever HP is full on the
  Combat or Thieving page (also right before a fight); without them the bot fell back to eating
  below 50%.
- Thieving survey: a location that reads empty keeps its earlier reading (one empty Lowtown left
  no safe target and Thieving was skipped twice). "Already equipped" in the bank while the header
  read 0 food means the header was misread: Thieving goes on.
- Mining fetches Rune Essence at half weight: with essence and Iron Ore both at 0% of their goal,
  Iron won the tie all night and Runecrafting stood still.
- Hunting locations: the left column lists locations ("Unlocked: N / M"); `hunting_locations` and
  `go_hunting_location` switch with posted clicks. `Bot.start_hunting` surveys every unlocked
  location every 3 h or on a level-up (`hunt_survey`: animal -> middle of its "+54-162" xp range)
  and tries the animals best first (Wild Boar in Woodlands ~395 xp per catch on 2026-11-21).
  The status bar can lag a few seconds after Begin Hunting: `start_hunting` checks four times and
  also accepts the right-hand panel showing the animal with "Stop Hunting".
- Farm timers in their last minute show seconds only ("42s"): read too, or ripe crops wait.
- Sidebar red dots (`Game.badges`): Farming and Ranching. Ranching's dot came from maintenance
  (comfort 75%): `Game.tend_ranch` presses "Repair all" (costs a few Normal Logs) and "Pet All" when
  animals want pets. Land and animals are never bought (the user does that). A badge visit that
  does nothing mutes the Ranching badge for 30 min (`ranch_badge_muted_until`).
- Fireflies in a Jar: only for Farming, Ranching (they run beside every rotation) and skills an enabled rotation
  step trains; a Mining-only rotation looked up the Firemaking and Combat jars every 4 h. Worn and in-bank come
  from the save (`Save.on_toolbelt`, `bank_count`); the bank page opens only to put a jar from the bank on.
- Fireflies in a Jar: Toolbelt items (slot "<Skill> Utility", consumable, e.g. +5% Prayer Points
  in Firemaking, +8 Light for Combat). `Bot.check_fireflies` every 4 h: for each skill in
  `fireflies.skills` whose jar is neither worn nor in the bank, Molten Glass (Smithing > Smelting,
  1 Bucket of Sand each), Glass Jar (Crafting > Materials & Gems, 2 glass, Crafting 20), then
  `Game.upgrade_item("Firefly", ...)` ("Select Upgrade (4)" lists the variants, "Hold to
  Upgrade") and `equip_gear`. A Toolbelt item without a placeholder leaves the bank once worn, so a
  jar put on in the last 24 h counts as worn (`jars_on`). Combat's Utility slots are a Shop purchase
  (Slayer -> Combat Toolbelt): `gear_panel` skips "Equip To" lines with "Purchase"/"Achieve" under.
- Typing: a posted "(" never reaches the bank search ("Fireflies in a Jar Firemaking)" found
  nothing). `_bank_select` types the name without its bracketed part and picks the right result by
  title; `item_title` keeps "(Skill)" in names.
- `_clear_bank_search` reads the lone "x" in the same box as the search field (a narrower box missed
  it every time).
- Stance "balance" (config `combat.stance`): the stance that trains the lowest of Attack, Strength
  and Defence. The stance buttons sit under "Stance" at the bottom of the equipment panel, below
  the fold (`stance_buttons` scrolls); the current one is "Attack Stance  <name>" in Offensive
  Stats. What a stance trains comes from its tooltip, read with the real mouse while the user is
  away and kept per weapon type (`stance_map`); until then the melee convention (Slash/Crush
  Strength, Block Defence, Stab Attack). A 2H Sword has Slash, Crush and Block.
- Never press Escape in the game: on most pages it opens the game menu ("Save and Exit to Main
  Menu", "Save and Quit to Desktop"). The stuck watchdog used to press it; it now only saves the
  picture. `dismiss_popup` closes that menu with "Resume" only.
- Card stats: a lone "0" is never read by OCR. `_card_stat` reads the row's right end on its own
  and takes nothing found as 0 (new constellations at 0 knowledge were left out of "least").
  Astrology's five cards fill the width: the 70% side-panel split applies only to grids without a
  `stat` (Iridan, the fifth card, was taken for the panel).
- Recipe choice: per category the most xp per make, scaled down for recipes with input for fewer than
  `recipes.min_makes` (100) makes; recipes within 15% of the best take turns (oldest first). Before, the
  oldest-first rule made Oak Bow (4 makes) over Willow Bow (420 logs, twice the xp).
- (Older:) Recipe skills rotated: within the first category that has something to make, the recipe started
  longest ago goes first (`recipes_made`), then the most xp per make (`Recipe.xp`, the "+3" badge
  right of the card name; OCR reads the bar icon in front as "111"/"III"). Before, the highest
  recipe in reading order always won and Runecrafting made only Mind Runes.
- Combat respawn: after a kill the next monster takes a few seconds to spawn and the status bar is
  empty meanwhile. The tick looks again up to four times 2.5 s apart before it calls a fight over
  (it "restarted" a running Slayer fight every minute, with a warning each time).
- Shop currencies: gold is the cost chip whose "have" equals the gold in the bank (the same on every
  card); a chip in the thousands with another "have" is Slayer Coins, which selling cannot bring in,
  so it never triggers a sale. The Slayer category is read; "Complete <area> n / m times" on a card
  is a requirement (`entry["task"]`). Slayer Loadout needs 5,000 coins and Slayer 15.
- Herblore: potions need 1 Vial + 1 herb + a skill item. `Bot.supply_vials` (when Herblore has nothing
  ready, at most hourly): buy Bucket of Sand when short (Shop > Items & Materials, 100 for 500 GP;
  allowed by the user), smelt Molten Glass, craft Pack of Vials (one pack = 20 Vials, so
  `herblore.vial_packs` is 2). Potion names end in a tier code ("Fishing Potion P1-A", OCR "PI-A").
- `every_hours` applies only when a turn begins: a level-up re-check in the middle of the bush turn
  found the turn's own start "too recent" and ended it after a minute.
- Food counts on the Cooking page include food sitting in the skill slots: all Trout was in the
  Combat slot and the bank had none. Thieving, like Combat, tries the next food when one is not
  found in the bank.
- Shop buys: "Hold to Buy" needs about 4 s; at 2.5 s Slayer Loadout was "bought" eight times and
  never got. `buy_upgrade` checks afterwards (the card leaves or its buy limit changes) and a failed
  purchase rests 4 h (`shop_failed`). The journal names the currency (GP or coins).
- Status bar: the first word that reads as a skill is the skill ("Herblore | Fishing Potion P1-A");
  the best match anywhere let "Fishing" win and Herblore was restarted every minute.
- Herblore target "all potions" (2026-12-13): one step keeps every potion stocked. Per potion (name without the tier
  code, `potion_base`) the highest recipe with its first ingredient, shortest stock first; `until` is the pieces per
  potion (`POTION_GOAL` 50 without it), counted from the save: bank plus every Toolbelt slot (`Save::toolbelt`).
  each short potion is made for (goal - stock) / 3 seconds and stopped (left running, 10,336 Melee
  Potions were made for a goal of 50), then the next; the step ends when all are done. Stock keys are letters up to
  "potion" (`potion_key`: the status bar reads "Meleepotion"); each new potion resets the gear clock, so the next errand round puts it on the skill's Potion slot.
- A Herblore until step on one potion works like "all potions": it makes the shortfall and stops ("Poison Fish Potion
  until 500" reached 1,720 while a nine-minute errand round kept the until check away). A Cooking row may run until
  a named food ("Apple Pie"); a named recipe adds its own category (`recipe_location`) to `cooking.categories`.
- Potions are Toolbelt items (slot "<Skill> Potion"): "Potion" is in `TOOLBELT_WORDS`, and
  "Toolbelt" in a description makes the item kind gear. Their panel names no slot up top: the skill
  comes from "Equip To: <Skill> Potion". A potion is used up, so when its slot holds the same potion
  ("Will Replace: Woodcutting Potion P1-A (1)", compared by `_potion_base`) the bot presses All and
  Equip To to add the whole stack; any other item in a taken slot stays the user's call.
- "Equip To" puts on the amount the panel shows, often 1: a potion for an empty slot also goes through `equip_all` (All
  first). `cargo run -p melvor-save --example check` lists the pieces in every Toolbelt slot.
- A stack that goes on leaves its bank cell and the cells after it move up: `bank_matches` looks at the same cell again
  (`cell_left`). Before, every potion right after one that went on was passed over.
- Containers opened in the bank: `open_items.names`, `ALWAYS_OPEN` in `bot/main.py` (Small Survey
  Findings, from Hunting) and every learned item of kind "container".
- UI scale changes move things apart: Hunting animal names sit up to ~260 px (reference) left of
  their Select button at UI scale 0.90; at 160 no animal was found. Thieving reads the NPCs again
  when a fresh location shows none.
- Weapon: the remembered type is checked against what is worn on every armour check (`weapon`
  keeps type and tier). The user switched to an Iron Scimitar with an Iron Shield; a one-handed
  weapon adds "Shield" to the pieces that follow Defence.
- Seedless plots (2026-12-03): the crop picker opens on a posted click, but a posted click on a tile and
  posted keys (arrows, Tab) select nothing; only the real mouse works. With the user away the screen was
  locked or off (GetCursorPos "Access is denied") and with the user there the bot may not use it, so plots
  stood empty with seeds of other crops in the bank. Now: real mouse after 2 idle minutes
  (`real_mouse.idle_minutes`); while `seedless_tabs` is set the farm is visited as soon as that holds (at
  most every 45 min); after a refusal the real mouse waits for user input instead of retrying every 10 min;
  a journal warning names the waiting plots and the seeds in stock; the "Choose crops" button (shown only
  then) lends the mouse for one visit (`Controls.choose_crops`, `force_real_until`).
- A real-mouse failure (SetCursorPos refused, screen just locked) used to abort the farm visit
  after the harvest and leave the crop picker open over the Plant buttons: the plots then stood
  empty for hours. `choose_crop` errors are caught, the plot keeps its crop, and the real mouse
  rests 10 min (`real_failed_at`). A crop not in the bank (stock unread) counts as stock 0.
- Farming has a Trees tab (Farming 15; a plot costs 100,000 GP). `shop.priority_plots` (Trees) rank
  right after bank space, and while one is unaffordable no lower-ranked upgrade is bought.
- Agility: course cards ("Climb 1": success %, interval, damage on fail, "+3 Skill XP") with
  "Start Course" (posted click works). `start_agility` takes the course with
  `agility.min_success` (100) and the most xp per second, so no HP is ever lost.
- Selling keeps what a supply step gathers up to that step's goal (`only_while_stock_below`): the
  Normal Tree step cut logs to 800 and the sale took them back down to `keep_logs` (250).
- Ranching maintenance ("Repair All Possible") takes Normal Logs: below `ranching.normal_logs` (100) the
  Woodcutting tree steps cut Normal Tree, and sales keep that many.
- Ranching land is an upgrade like a farm plot (`Game.ranch_land`, `buy_ranch_land`; the leftmost
  "Purchase Land" card, 35K / 125K / 250K on 2026-11-22). Animals are never bought (the user's
  rule). Enclosure upgrades are not automated yet.
- GP per minute: at the end of every activity `flush_drops` values what came in (pieces x known
  sale price) and keeps an average per activity key (`gp_rate`, "Woodcutting best Tree"). Inputs used
  up are not subtracted, so processing (Cooking, Smithing) reads high. Items without a price are
  queued (`price_queue`) and looked up in the bank (`appraise_item`, sells nothing), three per
  errand round. While saving for a priority item (`saving`, set by `read_shop`), `money_factor`
  makes turns of activities within 80% of the best GP/min 1.5x longer and those under 25% 0.7x.
- The game setting "Disable Press and Hold" (on since 2026-11-25) renames the buttons: "Open",
  "Sell Items", "Buy", "Water", "Upgrade" instead of "Hold to ...". `is_action_button` accepts both
  forms (the short one almost exactly: "Sell Item" is the block header, "Watered" a plot label);
  holding still works, the release is the click. `_sell_rows` takes the upper "Sell Item" line as
  the header, since the button "Sell Items" otherwise won and the sell block read empty.
- Opened with the nests: Bird Nest, Bait Box, Seaweed Clump, Eagle Nest (`open_items.names`).
  Only names the save shows in the bank are searched (every name took a minute of bank clicks each round).
- Food sales keep the best foods until `sell.keep_food_pieces` (500) pieces are kept: 242 Mackerel were sold
  while Combat and Thieving waited for food.
- Selling without a gold shortage (`sell_spare`, hourly): `sell.always` (Junk) and cooked food below
  the best `keep_best_foods` that is not equipped. `sell_old_gear` (with the armour check) sells
  normal gear of every kind (weapons, shields, armour) from tiers below the best one both Attack
  and Defence allow; bank titles lose trailing icon scraps first ("Stone Mallet e").
- Coal: Steel, Mithril and better bars take Coal besides their ore, and only the ore was counted,
  so the smithy fell back to Iron Bars. `smeltable_ore` also wants Coal (`mining.coal_goal`, 400)
  once such a bar is unlocked, and the sales keep Coal up to that goal. Coal counts at half weight
  (with Coal and Gold Ore both at 0 the higher ore won every tie and Mithril Ore sat unused).
  A coal bar that does not start sets the Coal stock to 0 (the list said 831 from a day before), and
  Coal counts as minable when it was mined before even if the last card scan missed it. Smelting rules now include
  Mithril Bar and Gold Bar (Mithril Ore was never smelted without a rule).
- Herb seeds: not sold anywhere. Thieving in Farmers Market: the Herbalist (55% at Thieving 47, max
  hit 100) drops Penril, Sourweed, Mantalyme, Nomel and Oxilyme Herb Seeds (15% common table) and
  Pack of Vials; the Market Seed Stall drops crop seeds, rarely herb and tree seeds; the Farmer
  drops crops, no seeds. "View Possible Rewards" on each card shows the table (posted click works;
  close with the "x" top right of the dialog).
  When the Herbs tab had plots without seeds on the last farm visit (`Game.seedless_tabs`), the
  Thieving turn goes to `thieving.herb_seeds` (Herbalist, Farmers Market, at least 45%) instead of
  the safest NPC; the usual backup eating and the HP watch cover the failures.
- Real mouse (`window.RealMouse`, `win.real_mouse()`): SendInput clicks and hovers with the game
  lifted to topmost; afterwards cursor, foreground window and the game's place at the bottom are
  restored. Only when `Bot.real_mouse_ok` says so: no user input for `real_mouse.idle_minutes`, the
  screen not locked, no app other than the game making sound (`desktop.may_use_real_mouse`).
  SendInput resets the system's last-input time like the user's own input, so
  `desktop.note_own_input` remembers the bot's tick and `desktop.user_idle_seconds` (also behind
  `GameWindow.user_idle_seconds`) leaves it out; without that the bot would yield to itself.
- Info pop-ups ("New Unlock! Quests", level up, "New Pet Located") dim the page and swallow every click until
  "Confirm" is pressed; one blocked the bot for 12 hours. `Game.dismiss_popup` closes them at the
  start of every tick and when a skill page does not open, but only with a known info title and
  never when the text mentions buying, selling or deleting. When pages keep failing, open_skill
  saves `logs/stuck.png`, presses Escape (harmless in the game) and the journal gets a warning.
- The Steam overlay (Shift+Tab: "Game Overview", friends list, "Back to Game" top right) swallows every
  posted click; on 2026-12-02 it covered the game for an hour. After two pages that would not open,
  `Game.steam_overlay` reads the top-right strip (at most once a minute) and closes it with the real mouse
  when the user is away; otherwise the journal says to press Shift+Tab.
- Right after containers are opened the bank header can be unreadable for a few seconds:
  `_open_bank` waits and saves `logs/bank_not_open.png` when it still fails.
- Turn length follows the skill level (`Bot.level_factor`): the configured minutes times
  sqrt(middle level of the rotation / this level), within 0.6 to 1.6; Combat counts as its lowest
  melee stat. Never below `min_turn_minutes` (8), unless the step itself is set shorter.
  Levels only take names from `SKILLS`: a misread status bar once added "Mloodcutting".
- "Next activity" in the window sets `Controls.skip`; the next tick ends the current turn.
- Tick order: status, the rotation's own step (turn over -> next; not doing the step -> start it),
  and only then the errands (smelting, farm, bank, gear, ranch, shop). Errands first made every
  restart spend a minute or two on them while the turn was over, and the window showed the next
  step while the game still did the last one. `Bot.task` says which errand runs, for the window.
- Mining target "smeltable" (`Bot.smeltable_ore`): the ore of a bar the Smelting page shows as
  unlocked, furthest below its smelting rule (`smelting.rules`, else `sell.keep_ores`); it stays on
  the running ore while that one is short. When all are stocked it falls back to "best Ore Vein".
  "best Ore Vein" alone mined Adamantite all day while Smithing could only make Copper, Iron and
  Silver bars. It also fetches Rune Essence while Runecrafting is in the rotation and has
  less than `runecrafting.essence_goal` (200); the stock is the first ingredient of the rune
  recipes as the last Runecrafting turn read it (`Bot.recipe_raw`). `ORE_FOR_BAR` maps the bars whose ore name differs (Steel needs Coal too, not read).
- A smelt holds the rotation (and the errands) at most `smelting.max_minutes` (20); then the activity
  starts again and the next smelt check waits an hour. 3,000 Iron Ore once smelted for two hours.
- Smelting prefers the best bar an ore makes (`BAR_ORDER`): a rule for Iron Bar first tries Steel
  Bar (Iron Ore + Coal) and falls back when it does not start. Recipe card counts are read soft
  first (`_count_below`): the hard-mask reads made "93 / 1" into "9331" and smelted far too early.
  A smelt that runs when the bot starts is left to finish, but only a bar or Molten Glass: once
  `smith_one` did not see its Stop button (UI scale changed to 0.81), Steel Boots went on using every
  Steel Bar and the "let it finish" wait held the rotation for an hour. `smith_one` now looks wider
  and checks the status bar until Smithing has stopped.
- Bank item titles can start with the icon read as a letter ("o Trout 66"); `Game.item_title`
  drops it. Without that "Trout" was never found and Thieving could not equip it.
- Slayer progress "23 / 27" often comes back as "23127": `slayer_task` reads that spot again with
  soft edges, in a band around the line's centre (a merged OCR box can sit half a line high).
- Recipes that do not start (a second ingredient missing) are left alone for 2 hours.
- The status bar can come back as one word ("SmithinglCIronBar"): `split_merged_skill` splits it.
  Without that a running Iron Bar looked stopped, the smithy tried every next rule's bar and ended
  on one without Coal, so nothing ran and the current activity was stopped every errand round.
  The icon can stick to the front too ("zSmithing..."), so the name is looked for anywhere in the
  word. A smelt also counts as started when the page shows the "Stop" button (`creating_stop`).
  A bar that still does not start rests 2 h (`smelt_failed`).
  Worse: next to its anvil icon "Smithing" read as "ngl" at OCR scale 1 every time (UI 0.68);
  `status` reads the bar a second time at double scale when no skill was found.
- Recipe pages: the category column reaches about 0.33 of the width; reading only to 0.27 cut
  "Unlocked: 1 / 10" in half, so Fletching was skipped every round ("nothing to make") and the
  helper step "Normal Tree while Fletching < 5" never ended. Recipe names can carry icon scraps
  ("0 Trout"): `Game._named` strips them before matching.
- The rotation survives a restart: the step, its start time and its length are in the state file
  (`cycle_state`), and `pick_start` carries on with the time that was left. Before this every
  restart gave the running activity a fresh full turn; a day with many restarts was woodcutting only.
- A minimized game window cannot be read. The bot puts it back without focus and behind the other
  windows (`GameWindow.restore`); `restore_window` switches that off, except during a fight.
- Opening a container ends in an "Item Opened" dialog that stays until "Confirm" and dims the page
  (the bank header was unreadable behind it). `confirm_item_opened` reads what it lists and
  confirms; `_open_bank` calls it too when the header is not found.
- Bank search: the game colours a tab with results orange, the open tab green, the rest stay
  plain. `_result_tabs` goes to the orange ones first and skips the plain ones (a lookup takes
  about 12 s instead of walking all eight tabs).
- The bot stands back while the user plays (`Bot.user_guard`, `GameWindow.user_idle_seconds`): the
  game is the window in front and the last real mouse or key input is younger than
  `yield_seconds`. Posted messages are not input to Windows, so the bot never triggers itself.
  The guard runs before every click and raises `UserActive`, which drops the current tick; the
  next one starts from a fresh read. A fight is the exception: the bot keeps eating.
  Leaving the game for another window used to free the bot at once (no game in front = not
  playing), so it jumped in the moment the user alt-tabbed. `Bot.watch_front` (a thread, every
  0.25 s) notes when the game was last in front with recent input; `user_guard` keeps standing
  back for `yield_after_leaving` (3) s after that. The state goes back to "running" right after
  the guard passes, before the tick, so the window never says "You are playing" while the bot
  works.
- Stock list (`Bot.inventory`, `note_stock`, `stock`): pieces and price per item, from the item
  notices, from every look at an item in the bank and from sales. Selling plans from it instead
  of appraising every item, and a listed duplicate with none in the bank is not looked up again
  until a notice shows it. There is no full scan of the bank; the orange tab already leads to an item.
- The user can change the game's UI scale and reorder the bank tabs at any time (seen: 0.87 to
  0.94 between two starts). At 0.94 card names, Combat HP, the Astrology page and prices read
  worse: every threshold was tuned at 0.866. So the bot no longer trusts its constants at other
  scales: `ScaledWindow` resizes every frame to `TUNED_SCALE` and maps click positions back
  (`Game.ui` measures the real scale on the raw frame every 10 minutes). Regions given as
  fractions of the window still assume about the tuned layout; they hold at 0.94, not checked further.
- Small numbers: `sentence_read` renders the glyphs with their soft edges. A hard mask of 9 px
  digits turned "40,000" into "4-0n"; the soft render read every price in the saved shop frames.
  `have_need` splits a cost text by colour, `soft_number` reads a white number at a known spot.
- With a larger UI scale the sidebar no longer fits and stays scrolled: `open_combat` scrolls it
  back up to find "Attack".
- Farming (`tend_farm`): every look at the plots is a `read_union`; a single read missed the
  "Plant" button for hours. "Not enough Compost" next to the button does not stop planting, only
  "Not enough Seeds" does.
- Ranching overview: `ranch_lands` reads per land its name, animals and the four bars (happiness,
  food, maintenance, health). They are icons with a number and no words, placed by x on the card; the
  old word-based read kept a stale "food 0%" for a day while every land stood at 100%. The window shows
  one line per land, and Farming per tab "Growing n/m" (`farm_tabs`, read loosely: "Grovirg: 313").
- (Older:) Ranching: only the stats bar is read (`ranch_stats`). The feeding and management tabs do not
  open on background clicks. The page reopens where it was left; inside one enclosure the land
  overview (Repair all, "N Animals want pets", Pet All) is out of sight and "Return to Land"
  ignores posted clicks too: `tend_ranch` presses it with the real mouse when allowed. Pet All had
  never been pressed before that. Hovering an animal shows its checklist (wants pets, treats,
  group bonus at 8/14/18 animals) and "Dead in 5d ..." (its life span).
- An activity that cannot run now (no food, nothing to cook) sets `Bot.skip_reason` and the
  rotation moves on at once; that is not a failure.
- Game updates: `bot/steam.py` reads the Steam app manifest (`buildid`, `TargetBuildID`,
  `StateFlags`) once an hour (`update_check`). A waiting update goes to the journal as a warning
  (Steam only applies it when the game restarts). A new build gets its patch notes from the public
  Steam news API in `logs/patchnotes/build-<id>.txt`: **read that file first after an update**,
  it lists renamed buttons, moved shop categories and changed tooltips. SteamDB blocks fetches.
- Game start (`Bot.ensure_game`, `steam.launch_game`): no game window and no `Melvor2.exe` -> the bot
  opens `steam://rungameid/3218350` (starts Steam too), at most every `game_launch.retry_minutes` (5).
  A window that stays unreadable for `restart_hung_minutes` (20) is closed (WM_CLOSE, then taskkill)
  and started again: on 2026-11-26 Windows ran out of memory at 06:01, dwm crashed and the game
  window gave "PrintWindow failed" for five hours. The game has two launch options (normal, Vulkan):
  Steam asks which one unless "Always use this option" is ticked (done 2026-11-26, the normal one).
- Autostart (`bot/autostart.py`): a "Melvor Bot" shortcut in the user's Startup folder runs
  `MelvorBot.exe --start` (from source: `pythonw -m bot.gui --start`); the checkbox in Settings >
  General creates or removes it (off by default, the user's choice). The GUI sets its own
  AppUserModelID so the taskbar shows the "M" icon instead of Python's.
- `save_settings` starts from the loaded config: keys without a field in the window (game_launch,
  update_check, mining, ...) were dropped on every Save before.
- After Load the game shows "Welcome Back! You were away for ..." (offline gains) and swallows every
  click until Confirm; `dismiss_popup` presses it (the title sits above the usual pop-up band). Before
  that, every skill page "could not open" and the rotation skipped six activities in a minute. After
  the window appears (`Bot.game_missing`) the bot polls `Game.start_screen` every 2-4 s (one quick
  OCR pass, ~0.4 s) and presses Load as soon as Character Selection shows, then the ticks begin.
- `Game.ui` remembers a failed scale measurement for 15 s: on screens without the sidebar (start
  screen, loading) every read measured again (two OCR passes), and Load came 1:39 min after the window.
- After a game restart the game opens on Character Selection. `dismiss_popup` clicks "Load" only
  when there is exactly one character; with more it leaves the choice to the user.
- v0.11.7 (build 26886380): stance tooltips also show the XP split ("Attack 50%"), item stats in
  tooltips need Shift (setting "Always show Item Stats"), the Agility Mark Shop is split per
  skill, Mastery Guild notifications queue one at a time, the loadout hotkey is now Q.
- Combat food budget: a Slayer task on Rainbow Slime ate the whole food stack in nine minutes
  (the bot ate 38 times, auto-eat more) and left 6 of 320 HP; with the food gone Thieving stopped
  too. `food_budget_spent` now leaves a fight above `max_food_per_min` (2, after 3 min) or at
  `food_reserve` (5) left, and `too_hard` keeps that monster out for `too_hard_hours` (24): the
  Slayer task then falls back to the configured monster, and the in-fight "jump to the task" skips it.
- The equipped-food count is read on every look during a fight: a jump up (new food equipped) counts
  only when read twice, and an impossible drop (over 200 or half the stack within 10 min) restarts the
  count. One misread "8000" made "ate 8000 food in 9 min" and Evil Plant, the fallback monster, was
  skipped for a day; `drop_misread_too_hard` forgets such marks when the state is loaded.
- Combat area list keeps its scroll position: after a Slayer area further down the fallback
  "Corrupted Farmlands" was out of view and combat failed three times in a row. `start_fight`
  now scrolls the list up and down before giving up and logs what it saw.
- Combat area popup with no area chosen opens on "No Category selected": `start_fight` clicks
  "Combat Areas" first.
- Bank "not found" logs the titles of the results it clicked (`bank_seen`). That showed the real
  cause of "Sardine/Pike/Mackerel not found": the price's coin icon reads as one letter after the
  name ("Sardine e", "Pike a"), which pulled `similar` under 0.9. `item_title` now drops trailing
  one-letter words.
- Real mouse: SetCursorPos fails with error 0 after the user has been away a while although
  `screen_locked()` says no (display off?); it works again once the user is back. The 600 s
  back-off in `real_mouse_ok` keeps it to one try per ~10 min. Cause not found yet.
- Food choice (`food_choices`): the food list from the Cooking page only grows, so Salmon and Pike
  stayed in it after they ran out and the bot tried them (and Mackerel, sitting in a slot) while
  Sardine 334 and Beef 629 waited; it gave up after three. Now up to six are tried, and a food the
  bank search does not find (`Game.bank_missing`) is passed over for an hour. The game's own
  "Select Food" picker (sorted by Healing, with stock) does not open on a posted click.
- Combat HP: a max HP that differs from the one seen before is a misread ("3/90" at 390) until it comes
  back three times; running needs three low reads ("171/390" read as "1/390" made the bot flee a fight).
- `eat_up` eats to 60% of max HP before Thieving or Combat starts (HP sat at 6 of 320 after a fight).
- Eating that does not heal means the food is gone, whatever the header count says (2026-12-05: ten Eat
  clicks at 169/400, a stall started anyway, HP 67, 56, 20, the character died). `eat_up` takes three eats
  without a rise as 0 food (no start); `tend_thief` stops Thieving (`stop_thieving`, the Stop button) after
  four. The "YOU DIED" screen swallows every click until Respawn: `dismiss_popup` presses it (journal warning).
- `sell_old_gear` only sells a piece when a better piece of the same kind is in the bank (or is the
  remembered worn weapon). "Allowed to wear Steel" alone sold Iron Boots, Platebody and a spare
  Iron Scimitar while no Steel pieces existed.
- Agility courses are spread over locations (Climbing Grounds, Jumping Grounds, Arenas, Unique
  Trails); the page shows only the last picked one. The location panel is the Thieving widget, so
  `start_agility` reuses `thieving_locations` / `go_thieving_location` and looks at all of them.
  Location names can come with an icon read as a letter ("Z Arenas"): stripped.
- `sell_old_gear` counts a better piece only with a stack ("Sell N for") or when worn: sold items
  stay in the bank as placeholders with 0.
- Fishing spot choice: a mixed spot counts a pile Cooking cannot use in part (Windy Bay = Mackerel +
  537 Cod), and while good food runs low (`food_goal` 300 pieces healing `good_heal` 150+) spots
  score `1 + heals / heal_scale` of their best cookable fish (Rocky Shores for Lobster). The random
  `variety` pick is off then: it sent the bot back to Windy Bay. The top four scores are logged.
- HP does not come back outside a fight: 6 of 320 stayed for hours. `eat_up` covers the next start.
- `create_recipe` scrolls down and then up: the recipe list keeps the scroll of the last survey,
  so the first card of a category ("Normal Bow") was out of sight above.
- GP per hour: the status bar shows the game's own figure right of the XP rate ("[chest + coins]
  +3,600.00/hr"), net of the inputs used up; item rates follow it. `Game.gp_per_hour` takes the
  signed rate with coin-coloured pixels just left of it (gold on most pages, light blue on
  Runecrafting). The bot keeps the median of a turn's readings as `gp_rate` (GP/min); its own
  loot x price estimate is only the fallback (Combat, or when the bar shows no GP).
- Gold in the top bar: the dot of "20.2K" is lost at some OCR scales ("202K"), the same scale every
  look, so the journal flipped by 10x. `read_gold` reads the spot under "Shop" at scales 2, 3 and 1
  and prefers a reading with the decimal point; `note_gold` also wants a 10x change read three times over 20 min.
- The bank counter top left ("223 / 295") was read as 773 once: a reading with used > total is
  thrown away.
- Quests (`Bot.check_quest`, every `quests.every_minutes` (20) in the errand round, not during
  Thieving or Combat): `Game.read_quest` opens Quests (the top-bar label is often only read inside
  "Bank Shop Quests Completion": `_top_label` cuts it out), takes the last unlocked step (later ones
  say "Progress further ..."), and when that step has a Give button reads "have / need" by colour
  (`have_need`, skipping the icon). The item has no name on the page: its tooltip shows only for the
  real mouse, hovered `px(42)` right of Give (`+22` was the button's edge). Enough -> Give; short ->
  `Bot.make_item`: `recipe_location` (an index of every recipe page, `recipe_index` in the state,
  rebuilt daily) -> `find_recipe_card` -> `recipe_io` (inputs with qty/have, output per make; a lone
  "0" have is missing from OCR and counts as 0) -> make what is short first, two levels deep ->
  `make_count`. Done live 2026-11-28: Stone -> 30 Stone Arrowtips (Smithing > Stone Gear) -> 24 Stone
  Arrows (Fletching > Arrows) -> Give. Steps without items (Slay 3 Archery Target with Ranged) only
  go to the journal.
- Quest count: Give, the item icon (width varies), a coloured "have" (red too few, green enough) and a
  white "/ need". The rightmost white run is "/ need" (a sword blade is white too), the coloured
  digits sit within ~7 px left of it, the icon ~10 px further: the colour decides Give (`enough`).
  The hover for the name happens once per quest step (`check_quest` keeps it), only with the real
  mouse allowed. Finished: "Quest Complete!" + "Claim Rewards" is pressed; "Rewards already claimed"
  -> the top open quest in the list is selected and "Start Quest" pressed.
- Quest fights ("Slay 0 / 3 Archery Target using Ranged Combat Style"): `Bot.quest_fight` sets the
  loadout (`Game.set_loadout`: header above Equipment, posted clicks; "Melee"/"Ranged"), puts arrows
  on (`ensure_ammo` -> `equip_ammo`: bank panel "Equip To: Ammo" after All), fights in the popup's
  "Quests" tab (an area per quest, "Act 1 - Pointy" / "Preparation" wrapped), waits
  `quests.fight_minutes` (4), runs, and restores the loadout. `start_fight` now always clicks its tab
  first: the popup reopens on the last tab, and after Quests "Corrupted Farmlands" was not in the list.
  With the Ranged loadout the melee stance logic is skipped.
- Quest steps the bot cannot do go to `Bot.user_action` (state file), shown as "Action for you" in the status card
  (`_sync_action`) and once in the journal: a fight without "using <Style> Combat" ("Slay 0 / 1 Tainted Treant in
  Combat"), a step without items, an item it cannot name or make. Cleared on a new step or when the bot handles it.
- A goal whose Shop card is not found three looks in a row counts as done (the user bought The Grain
  Mill by hand): saving stops and its materials may be sold again.
- Goals (`goals` in config, e.g. "The Grain Mill": Farming, materials Oak Log, Stone, Molten Glass in
  the card's chip order): `Bot.check_goals` (every `goals_minutes`, 30) reads the card's chips via
  `shop_item`; what is short becomes `goal_needs`, which turns the Woodcutting target into "<Log>
  Tree" and the Mining target into the ore/Stone, Molten Glass is smelted from bought sand
  (`supply_glass`; how much sand one buy brings follows the Shop's Buy Quantity, the user's
  setting), the materials are never sold, and the item is bought once every chip is covered.
  `shop_item` scrolls in steps of 3 (5 skipped The Grain Mill), picks the card title with a "Costs"
  line under it (the section header has the same name), centres the chip crop on "Costs &
  Requirements" (titles are left-aligned), and a chip whose "/ need" was not read borrows the need
  the others agree on. "Jump to:" reads as "p to:" at UI scale 0.81.
- Agility picks the course with the most expected xp per second (xp x success / interval) at
  `agility.min_success` (80, was 100: only Climb 1 was ever run); below 100% food goes into the
  Agility slot so auto-eat covers the failed runs.
- Item names match with `same_item`: a close match plus the same first word (tier). "Rune Platebody"
  scored 0.85 against "Iron Platebody": the armour check made Iron pieces every round and stored
  Iron's level as Rune's (`gear_req` keeps only names the recipe index knows exactly).
- Loadouts: "Equip To" puts gear on the loadout selected on the Combat page, so Steel ended up in the
  Ranged set (where it loses the ranged bonuses). `check_armour` selects Melee for the metal sets, then
  Ranged for leather (`_check_ranged_armour`: Crafting > Leather Armour, tiers from the recipe index,
  Beastcrafting indexed too), and puts the user's loadout back. Ranged weapons are not handled yet.
- Upgraded gear ("Mithril Boots (u)", made in the bank's Upgrade Item block: 5,000 GP, one piece and
  some bars): per tier the armour check wears the (u) piece first. When the normal piece is worn it
  smiths a spare (the worn one is not in the bank), upgrades it (`upgrade_gear`, `armour.upgrade`) and
  puts the (u) on; a failed try rests a day. `same_gear` keeps "X" and "X (u)" apart (they score 0.93).
- Never over a better piece: `gear_panel` returns what the slot holds ("Will Replace: ...") and whether the
  item can be upgraded; the armour check and `equip_gear(keep=...)` leave a higher tier, an upgraded (u)
  piece or unknown gear on (`gear_rank`). A piece made but not put on ends that slot's check (one night it
  smithed Steel, Iron, Copper and Stone Gloves in a row). No spare is smithed for a piece without upgrade.
- Gear ahead (`armour.ahead_levels`, 3): within 3 levels of the next tier's requirement the armour check
  smiths that tier's pieces (and the weapon) so they wait in the bank; the check also runs when level + 3
  reaches a new tier. Better pieces are never sold as old armour.
- Armour level requirements come from the Smithing recipe (`gear_level`, `gear_req` in the state):
  Steel 30, Mithril 40, Adamant 50 Defence, so the guesses were right. Missing pieces are made
  through the recipe chain (bars smelted from ore first).
- Bank tab spacing (`_bank_tabs`) ignores gaps under px(50) and returns at most 16 tabs: two readings of one tab a
  few px apart became the step, ~300 "Tab ?" guesses followed, and one food lookup clicked them for 12 minutes
  while Thieving ran unwatched (game window 1364 px wide).
- Bank tabs wrap into a second row (Tab 9 under Tab 1): the item grid starts under the lowest row
  (`_bank_row_y`, from `bank_tab_bottom`). With the old "first tab row + 116" every cell click landed above
  the item, the panel kept the item clicked before, and Salmon Sushi and Mithril gear were "not found".
  A search that finds nothing saves `logs/bank_not_found.png`.
- Bank tabs are placed by position, never by number: the user reordered them ("Tab 1, Tab 3, Tab 2")
  and the number-based spacing put "Tab 1" in the sidebar, so a cell click opened Combat.
- Recipe categories are found with `read_union`: a single read missed "Arrows" at UI scale 0.81, so
  Fletching never saw an arrow recipe.
- The game's save file (`bot/save.py`, read-only): a Brotli stream that is never closed (decode up to the end
  of the input; a strict decoder fails there) holding .NET BinaryWriter data, save version 33 = 0.11.8; any
  other version is refused. `SaveWatch` re-reads it at most every 2 s (~30 ms) and gives None when it is
  missing, unreadable or its header timestamp is over 15 s old (the file's modified time lags ~20 s): then OCR.
  It is opened with read, write and delete sharing (`read_shared`; Python's open() lacks delete sharing and
  could block the game's replace). Used for: the food count per activity (`merge_vitals`: an empty slot read
  as "80" killed the character, a full one read as 0 skipped Thieving), levels (`save_levels`, `skill_level`,
  `sync_from_save` every minute, taken as exact), bank counts (`known_count`, the stock list), HP only when
  the screen's is unreadable (it can be 10 s stale; max HP is not saved). Food equipped after the last write
  is not in it yet: `equip_food` stamps `food_changed_at` and `await_save` waits for the next write.
  Disagreements are logged ("save: ... OCR read ..."), with a summary every 10 min. Off: `save_file.use`
  false. Tests: `python -m unittest tests.test_save` (reads a copy of the save). Format notes:
  `rust/SAVE_FORMAT.md`.
- Save format (2026-12-23): game update 0.11.9 wrote format 34 and the bot refused every save for a day and a half:
  Ranged had "no arrows", Magic "no staff" and the supplies stood still. `melvor_save` now takes a newer unknown format
  when `Save::check` passes (levels add up to the header's total, bank, gear and food read plausibly), and a save that
  stays unreadable for 10 minutes gets a journal warning. After a game update look at that first.
- All ingredients (`inputs.rs`, 2026-12-23): a recipe page shows only the first one, so Apple Pie (dough, no apples) was
  tried 68 times. The recipes come from the game's exe (`gamedata` "making"), the counts from the save: what lacks an
  item or a level is left out, its supply gets no turn and the window says "Waits for Apple (0 of 2)". Empty Vial is
  ignored (`supply_vials` makes them). Without the save or the game data nothing is left out.
- Ranch bars are each read on their own with a vote (`voted_percent`): read as one line the icons became digits, which
  gave "food 0%" for pigs at 100% and 98% maintenance (the health bar's number) for a pasture at 76%.
- Shop tab: a tick (`shop.save_for`, by `upgrade_key`) buys that upgrade first and holds back every upgrade that costs
  the same currency (`spends_savings`), but only while gold, coins or a material is what it lacks. Bank space still goes
  first once the bank is full.
- Long rounds in a rotation of only Combat steps (`errands_wait`): with the rune goals reached the Shop was not read for
  over two hours. The Shop, sales and gear rounds now run beside a fight that may wait (`rounds_beside_fight`), after a
  stronger fight at the start of the next turn. Quests, armour (it switches loadouts), goals and fireflies (they can make
  glass, which ends a fight) always run at the start of a turn.
- Runes for potions (2026-12-24): a Magic turn cast Earth Wave until the last Earth Rune was gone, and Magic Potion needs
  one per make; no step or supply makes Earth Runes, so the potion was left out for good. The all-potions step now
  crafts the runes first when runes are all a potion lacks (`craft_potion_runes`, 40 at a time). Other ingredients
  (Mithril Arrows for Ranged Potion) are not made for a potion.
- Crop picker grid (2026-12-24): the icons sit at a fixed place in the plot, but the "Product:" label they are counted from
  sits 112 reference px further right on tabs without a "Compost:" picker (Flowers, Compost Bins). The flower scan began
  at the second icon and never saw Sunflower. `picker_grid` corrects for it; frames: `fixtures/picker_*.png`.
- Plot prices (2026-12-24): a farm tab can have several plots for sale at once, and `plot_price` gave whichever OCR line
  came first (Trees: 6,500,000 for 400,000). It takes the cheapest now. The Rust bot only shows these prices: buying
  farm plots (`buy_plot`) was never wired up there.
- Levels in the journal (2026-12-24): the window counted "levels gained" and had a filter for them, but the Rust bot never
  wrote a "level" event. `levels_gained` compares each save with the one before; the first save after a start gives none.
- Sell header (2026-12-24): at UI scale 0.744 it reads "(S) Sell Item", so the button "Sell Items" won as the best match and
  "Sell 1 for" above it was left out: every staff had stack 0 and "could not be put on". Always take it from `sell_head`.
- A staff that could not be put on left the bot on the Bank page: the worn staff planned next found no loadout header
  there and was passed over for a day too. `prepare_magic` opens Combat again after a failure.
- "Crafting Potion" was clicked for "Runecrafting Potion" (0.9 alike, first words 0.8): `other_word` also tells a word from
  its longer form, so `same_item` says no.
- The auto-eat line is 25% of max HP, but the bar reads it a few HP off (154 or 157 of 630), so Mangrove Mantis (max hit
  140, limit 0.9x the line) was too strong in one turn and fine in the next. `exact_auto_line` rounds to whole 5% shares.
- UI scale changed while the bot ran (2026-12-24, 0.744 to 0.915): the scale was measured every 10 minutes, so for minutes
  every bank search clicked beside the items and Adamant Platelegs and Rune Gloves were smithed again. It is measured every
  minute now (`SCALE_SECONDS`). The bank counter ran into the gold beside it ("322 / 770 783.6K" as 770783, `bank_pair`).
- At UI scale 0.915 the middle panel of the Combat page reaches 0.48 of the width: "Combat Style" and "Standard Spells" were cut
  off (reads ended at 0.40 and 0.42), so no spell could have been picked. Those reads go to 0.50 now.
- Potion cards are placed from the right end of their section's black bar (`section_bar`, `POTION_COLUMNS`), not as a share of the
  width: at UI scale 0.915 "iyer Potion" and "yer Potion" went on the list, nothing was topped up and 726 Prayer Potions were
  made. A potion that runs instead of the one asked for is stopped. An item is never its own ingredient (`make_item`: "Earth
  Rune needs 1080 more Earth Rune").
- Potion names from the page are matched with the game's own list (`true_potion`): "Huntina Potion" was a potion of its own, at
  0 of 50 for good. The recipe index drops potion names the game does not have (they were rows in Settings > Potions too).
- The selected Fishing location is drawn bright over its artwork, so its card was not read: Glowing Depths was missing from
  the survey while the bot fished there, and a check after a restart left Glowing Rift (248) for Gusty Cliffside (141).
  `location_cards` adds a read of the near-white pixels alone (`white_lines`), and a check stays when the current spot was
  not read. Look at it with `--example fishing_locations` (bot stopped).
- One missed read of the Slayer Task block sent Melee to Evil Plant for a whole turn (2026-12-25, nothing in the log). It is
  read again, and with Melee's master known the Slayer Masters popup gives the task (picture: `slayer_task_not_read.png`).
- A potion whose ingredient ran out after one batch (Thieving Potion, the last Topaz) ended by itself while the all-potions
  step waited on for 4 minutes with nothing running: it stops after three looks at an empty status bar.
- The Slayer Task count "23 / 71" reads as "23 171" at UI scale 0.780: with a space it was no merged count and the block
  counted as not read, every time (`progress_merged`). Look at a frame with `--example slayer_task -- <frame>`.
- Thieving chances at UI scale 0.780 (2026-12-25): "Success Chance: 91.55%" sat further left of its button than the 260 px
  that were searched, so half of the cards had no chance ("Bandit 0%" in the survey) and a running stall counted as gone.
  Look at a frame with `--example thief_frame -- <frame>`. The bot then looked for the Herbalist in the stall's location
  and ended on the Bandit Leader (max hit 165, auto-eat line 157): "auto" now leaves out every target whose max hit reaches
  0.9x the line (`thief_too_strong`); only a target named in the rotation still goes there.
- Two tiers of a potion shared one bank title ("Mining Potion"), so 10 P2-A took the place of 132 P1-A and the next gear
  round would have swapped them back, and the second tier in the bank was never looked at. `tiered_title` keeps the tier:
  a stronger potion goes on, a weaker one waits in the bank until the slot is empty (`against_worn`).
- Agility at UI scale 0.695 (2026-12-25): the course titles sat above the read area (from 0.15 of the height, now 0.11) and
  the seconds read as "@20.oos", so every course was "?" and the bot ran Climb 1 (+3) for Climb 4 (+55). A course is found
  back by its xp too, the running one counts ("Stop Course"), and an unknown running course is looked at again. Look at a
  frame with `--example agility_frame -- <frame>`.
- An until step with a stock gate as well ("until" 1000 with `only_while_stock_below` 800) ended at the gate: the 10-minute
  check asked it again and Normal Tree stopped at 874. The gate only decides whether such a step begins (`past_the_gate`).
- Slayer Masters popup at UI scale 0.695 (2026-12-25): the counts lie over the monsters' pictures, so "106 / 164" read as
  "10/164" and Kuren's "148 / 158" not at all; Melee then took the task block's monster and the journal said "Task done:
  Magic Cow" with 10 to go. `master_count` reads that spot on its own. Look at a frame with `--example masters_frame`.
- After a real supply turn a rotation step has to run before the next supply (`supply_may`, `rotation_due`). The skipped steps
  Flax Bush and String counted as one, so potions and twice Maple Log came in a row while Thieving waited (2026-12-25).
- Thieving HP at UI scale 0.695 (2026-12-25): "537 / 630" read as "537 f 630", so the bot ate a Salmon Sushi every look "to
  be safe". `HP_PAIR` takes the misread slash, and HP that is not read comes from the save (`thief_vitals`).
- Crop tooltips open right of and below the pointer, but near the window's right edge (fourth and fifth plot of a row) they sit
  against that edge above the pointer. The scan ended there after one or two icons and Potato (95,380 in the bank) was planted
  again. `crop_tooltip` looks there too, and `fill_grid` takes what is still missed from the longest scan of the same list.
- "Level 66 | 7h 42m left to | Level 67": with the first level unread the bar gave the next one (Cooking 67 at 66). A level
  after "left to" counts as one more than the current one (`bar_level`).
- Recipe categories (2026-12-26): "unlocked: 3/7" (small u), "Unlocked: 316" (for 3 / 6) and "e/' Javelins" (the icon read as
  letters) each left out a whole category, another one on every look: Fletching went without its Bows or Arrows in five of nine
  turns and made Steel Arrows for Maple Bows. At UI scale 0.695 the read also reaches into the recipe cards ("Mitt" was clicked
  for Bolts). `every_category` reads the list again after the round and visits what was missed. Look at a frame with
  `--example categories -- <frame>`.
- Thieving food runs out in a turn (2026-12-26): a turn starts with `min_food` (20) pieces and one used 76 Salmon Sushi, and
  "out of food" waits for three empty looks. At 10 pieces left in the save (`low_food`) Thieving now stops and starts again,
  which equips the next food. The Python bot's supply of Salmon Sushi (`thieving.food_goal`) was never ported.
- Fishing survey (2026-12-26): the tooltips of six of the seven locations did not show in two surveys in a row, so Gusty
  Cliffside was fished for Glowing Rift. `with_known` (state `spots`) adds the spots that two earlier surveys agreed on. The
  game itself showed no tooltip there, at any place on the card, also with the location selected. The spot panel's own "+N"
  sits right below the tooltips of the last cards: the "+N" nearest to a title counts (Vibrant Shallows had +115 for +182). A
  recipe whose Create left the previous activity running is tried once more before it rests two hours, in Cooking too.
- The game stayed in front after the real mouse (2026-12-26): Windows refuses `SetForegroundWindow` from a process that is
  not in front itself. `give_front_back` attaches to the game's input first and checks the result (a WARN when it failed).
- A turn that did its work and then ran out ("nothing to cook" after Glowfin and Beef) is no failure (`turn_end_after`,
  2026-12-27): three such turns gave "Cooking failed 3 times in a row" in the journal.
- Ore counts for the smelting rules come from the save (`exact_counts`, 2026-12-27): the Smelting page gave "2141/1" for 214
  Gold Ore, and 15 ore read that way would start a smelt.
- The game was "always on top" again a moment after a real-mouse stretch had lowered it, until the next tick (up to 80 s):
  `stay_lowered` looks for a second more (2026-12-27). The tick's own check ("left 'always on top' - cleared") stays.
- Melee stance (2026-12-27): the Slash tooltip of the 2H Sword was never read, so with Attack lowest no stance trained it, nothing
  was logged and the fight stayed on Block: Defence 65 at Attack 44. `stance_table` fills in what no tooltip said (Slash =
  Attack + Strength), and a lowest skill no stance trains gives a WARN. The stance is chosen when a fight starts.
- A worn weapon does not always leave a 0 stack in the bank: the Mithril 2H Sword counted as a weapon from elsewhere and would
  never have been replaced. What is worn comes from the save (`worn_weapon`, `worn_piece`), also before a piece is smithed.
- Beef sold as "no use any more" (2026-12-27) while Cooking Potion waited for it: every sale now leaves 50 makes of what the
  potions in "all potions" take (`kept_for_potions`), and the food sale keeps what a step or a supply still needs.
- Magic Tree (2026-12-27) read as "Magic Tree" on one page of the grid and "MagicTree" on the next: two cards, the last one not
  running, so every target check clicked it and stopped the cutting. `card_key` leaves the spaces out, and a card the status
  bar names is never clicked. Look at the grid with `--example cards -- Woodcutting` (bot stopped).
- "Item Opened" stayed open (2026-12-27) after five or more kinds of items: they fade in one by one and Confirm comes
  last, later than the one look the bot took. The bank's header reads behind the dialog, so the bot went on and every click was lost. Eagle Nest, Duskleaf and Silver Topaz
  Amulet were "not found" with all three in the bank ("results: Bird Nest / Bird Nest", the same title for every search).
  `confirm_item_opened` looks up to four times more. Check it with `--example open_container -- "Eagle Nest" "Garlic"`.
- Character Selection (2026-12-27): the white "Load" on its green button was not read at OCR scale 1, so after a game restart
  the bot waited three minutes (until the next tick's `dismiss_popup` found it). `start_screen` tries larger scales now.
- Stacks on the Toolbelt check (2026-12-28): the count came from "Sell N for", which follows the amount box (1 for a whole
  stack), did not match from 1,000 up ("1,067") and once read as none, so 20 Woodcutting Potions P2-A stayed in the bank under
  the weaker P1-A. The count under the item's picture (`OWNED`) counts now, and a potion read as none is looked at again.
- The auto-eat line got stuck on a misread (2026-12-28): one look read 64 for 160, and every right read after it was refused
  as "more than twice the last one". For 41 hours the Herbalist (7.6 xp/s) counted as too strong and the bot stole from the
  Craftsman (5.6). Another line now counts after four looks in a row, up or down (`settle_line`). A guard that compares a
  read with the last one needs a way back.
- A step without an end (minutes 0, no until) held everything back that waits for a turn to be over: with Thieving as the
  only step the mill, the Shop, the gear and the supplies stood still for two days (2026-12-30). Once per `upkeep_minutes`
  (60, 0 = off) such a step stops for the rounds that are due and one supply turn (`upkeep_round`), then goes on.
- Bank at UI scale 0.988 (2026-12-30): Tab 9 wraps to a second row, and the item cells hang under the lowest row
  (`tab_bottom`): every click landed on the edge above the items. The start of a typed word also got lost ("ulet" for
  "Silver Topaz Amulet"): `type_search` reads the box and types once more.
- Sea Bream was "no food" at UI scale 0.988 (2026-12-30): OCR gave "Heals for:" and "+275" as two lines, and a recipe
  without healing is dropped (`panel_heals` joins them). Look at a frame with `--example recipe_panel -- <frame>`.
- No gear or potion went on at UI scale 0.988 (2026-12-30): the bank's item panel has a fixed width in px, so it started at
  0.66 of the width and "Equip To:" read as "luip To:" from 0.685 ("slots" empty for every item). `bank_panel_x` works out
  where it starts. See what a panel reads as with `--example panel_of -- "Farming Potion" out.png` (bot stopped).
- Three supply turns in a row and no Thieving for 45 minutes (2026-12-30): a supply turn that ends as a skip raised `skips`,
  and with one step in the rotation `supply_may` took that for "every step skipped". A real supply turn sets `skips` to 0.
- "Bank" in the top bar went unread for one second (2026-12-30) and the upkeep round skipped the Shop and the gear check:
  `bank_button` looks four times, then uses the place it had before (picture on failure: `bank_button_not_found.png`).
- Compost bins (2026-12-30): the picker's tooltips name no seeds, so `choose_crop` took it for closed and three bins stood on
  Super Compost ("Not enough ingredients.") without any Compost to make it from. A blocked bin now gets the other of the two
  products (`choose_bin_product`, real mouse, by place in the grid). Look at a picker with `--example plot_picker`.
- The auto-eat line read as 96 for 160 four looks in a row (2026-12-30) and the journal asked for Auto Eat upgrades. A lower
  line now needs 20 looks (`LOWER_LINE_LOOKS`): upgrades only raise it.
- Sea Edge read as "Sea Bream" (2026-12-31): the tooltip's title was not read and the first fish under it took its place, twice, so
  the wrong name became a known spot. `own_names` gives such a spot its name back (same location and xp) and forgets the fish.
- Bought bank slots logged as "did not get bought" (2026-12-31): the next card slid into the place with the same name and buy
  limit. `other_card` compares the level requirement too; the gold in the save is the proof when in doubt.
- Capital Marketplace was not read in the Thieving location panel (2026-12-31), and the survey forgot its targets for three hours.
  The panel is read up to three times and known locations keep their last reading (picture: `location_not_found.png`).
- "Most recent Items found" (2026-12-31), text of a pop-up over the Quests page, became the "Action for you". `quest_lines` looks
  again and leaves such lines out (`over_the_page`).
- With under 150 pieces to go every errand waits (`nearly_done`), which was the whole turn for a supply of 110 fish: a ripe plot
  waited 25 minutes (2026-12-31). The farm now has its turn while fishing (`farm_near_the_goal`); the other rounds still wait.
- "Crafting Stall" with "Thieving" unread was taken for the skill Crafting, and Thieving started again (2026-12-31; "Cooking Stall"
  too). `owner_of` gives such a name to its own skill, as it did for "Crafting Potion".
- Bolstered Fishing Line (2026-12-31) has three costs and "0 / 30" was not read, so the bot tried to buy it with the material
  missing. `ShopEntry.chips` counts the cost boxes on the card: with one unread the upgrade is not in reach.
- "Equip To: e.) Combat Potion" (2026-12-31): the slot's icon read as three signs, so the skill was unknown and the gear check put
  a Melee Potion on. `EQUIP_SKILL` allows three signs before the skill.
- The mill stood still for 28 hours (2026-12-31): at UI scale 0.988 "Toggle Grain Mill" is below the fold of the mill's own panel, and a
  button that was not read was passed over without a word. `mill_toggle` scrolls for it (`SCROLL_SPOTS`: over the progress bar the wheel does nothing), and a mill that does not start gives a
  journal warning. Start it by hand with `--example mill -- start` (bot stopped).
- The mill was not refilled (2027-01-01): its amount box really held "5201" for 520, a leftover 1 behind the text cursor that
  Backspace does not reach. `mill_deposit` presses Delete after typing. The look at the box before Deposit caught it.
- Mining Potion P1-A went over P2-A (2027-01-01): the slot said "(1,036)", and with the comma the count was not taken off, so the
  worn potion had no tier. `COUNT` takes a comma now.
- The Thieving survey missed six of twenty targets in one round (2027-01-01) and the Herbalist was gone for three hours. `keep_known` keeps
  what a read missed, and `start_thieving_npc` looks again when the card it wants is not there.
- The pointer was parked on the Bank button (2027-01-01): the strip was 0.10 to 0.14 of the width, but the buttons of the top bar are
  centred and at UI scale 0.988 Bank starts at 0.136. Its tooltip ("Most recent Items found") lay over "Select Location", so the
  Thieving survey reached two of seven locations. `park_mouse` stays right of the logo now (`PARK_X`, reference px).
- The Trees plot was visited every 45 minutes and after every start for nothing (2027-01-01): no seed in the bank fits it (Maple Tree
  Seeds do not belong to this tab, Magic Tree needs Farming 75). `Barren` remembers what the picker offered; an extra visit comes
  only when such seeds are in the bank or Farming went up. The next visit counts from the end of the last one (`visit_after`).
- Potion cards match on their tier (`same_tier`, 2026-12-23): for Magic Potion P1-A the bot clicked a line "Magic Potion"
  without a tier, which selected nothing, so Create made Fletching Potions again; for Mining Potion P1-A it clicked P2-B.
  Both were then put aside as "another ingredient missing?".
- Potions sit in collapsible sections, a black bar with the potion's name and an arrow ("v" open, "<" closed): a click
  on the bar closes it and the game remembers that. Magic, Resilience and Cooking Potion were closed that way.
  `open_sections` opens what is closed before every read, `missed_potions` reads each card slot under an open bar on its
  own (the page read left out Mining Potion P1-A and P2-A), and a potion card whose count does not read still counts:
  the ingredient check against the save decides. Test frames: `fixtures/potions_*.png`.
- Tested live: Mining, Woodcutting (Cut), Astrology (Select + Study), Fishing spot choice,
  Farming harvest, plant and water, Cooking (Create), Firemaking, Fletching, Runecrafting,
  equipping food from the bank, Thieving with the Eat click, Combat, opening Bird Nests, buying
  in the shop and selling for an upgrade. Not seen live: the bank guard (the bank was never full).

## Backlog

The backlog is not in this repo. It lives in the Obsidian vault: the note with
`type: backlog` whose `repo:` field points to this checkout.
