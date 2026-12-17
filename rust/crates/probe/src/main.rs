//! Read-only probe: print what the bot reads from the game, like `tools/probe.py`.
//!
//! It never clicks, never moves the mouse and never navigates: it reads whatever page the game
//! shows, so it is safe while the installed bot plays. Card grids and the smelting page need
//! navigation and come with the input step of the port.
//!
//! Usage:
//!   probe                     read the live game window
//!   probe --frame <png>       read a saved frame instead
//!   probe --save <png>        also save the raw frame that was read
//!   probe --levels            also read the sidebar levels (a slower, thorough read)
//!   probe --config            also show the rotation from config.json in the data folder
//!   probe --no-save           skip the game's save file (read by default, next to the OCR reads)
//!   probe --slayer-masters    open the Slayer Masters popup on the Combat page, read the cards, close it (clicks:
//!                             only with the bot stopped)
//!   probe --recipe <skill> <category> <name>
//!                             press Create on one recipe, keep pictures while it runs, press Stop (clicks: only with
//!                             the bot stopped)

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Result, bail};
use melvor_game::{Game, py_str};
use melvor_window::{FrameSource, GameWindow, ImageSource, set_dpi_aware};

struct Args {
    frame: Option<PathBuf>,
    save: Option<PathBuf>,
    levels: bool,
    config: bool,
    save_file: bool,
    masters: bool,
    recipe: Option<(String, String, String)>,
}

fn args() -> Result<Args> {
    let mut a = Args { frame: None, save: None, levels: false, config: false, save_file: true, masters: false, recipe: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--frame" => a.frame = it.next().map(PathBuf::from),
            "--save" => a.save = it.next().map(PathBuf::from),
            "--levels" => a.levels = true,
            "--config" => a.config = true,
            "--no-save" => a.save_file = false,
            "--slayer-masters" => a.masters = true,
            "--recipe" => {
                let mut next = || it.next().unwrap_or_default();
                a.recipe = Some((next(), next(), next()));
            }
            "-h" | "--help" => {
                println!("probe [--frame <png>] [--save <png>] [--levels] [--config] [--no-save]");
                std::process::exit(0);
            }
            other => bail!("unknown argument {other:?} (try --help)"),
        }
    }
    Ok(a)
}

fn run<S: FrameSource>(mut source: S, a: &Args) -> Result<()> {
    let (w, h) = source.size()?;
    if let Some(path) = &a.save {
        source.capture()?.save(path)?;
        println!("saved: {}", path.display());
    }
    let mut g = Game::new(source)?;
    let t = Instant::now();
    let ui = g.ui()?;
    let measured = g.measured_scale.map_or("None".into(), |m| format!("{m:.3}"));
    println!(
        "window: {w}x{h}  ui scale measured: {measured}  frame factor: {:.3}  ui: {ui:.3}  ({} ms)",
        g.win.factor,
        t.elapsed().as_millis()
    );
    let t = Instant::now();
    let st = g.status()?;
    println!("status: {}  ({} ms)", st.python_repr(), t.elapsed().as_millis());
    if a.save_file
        && let Err(e) = show_save(&st) {
            println!("save: not read ({e:#})");
        }
    if a.levels {
        let t = Instant::now();
        let levels = g.skill_levels()?;
        let body: Vec<String> = levels.iter().map(|(n, l)| format!("{}: {l}", py_str(n))).collect();
        println!("levels: {{{}}}  ({} ms)", body.join(", "), t.elapsed().as_millis());
    }
    Ok(())
}

/// The game's own save next to what OCR read: the same facts from two sources.
fn show_save(st: &melvor_game::Status) -> Result<()> {
    use melvor_save::{Save, display_name, find_save};
    let path = find_save().ok_or_else(|| anyhow::anyhow!("no save file found"))?;
    let t = Instant::now();
    let save = Save::load(&path)?;
    let h = &save.header;
    println!(
        "save: format {}, written {:.0} s ago, read in {} ms; total level {}, {} GP, {} slayer coins",
        h.version,
        h.age_seconds(),
        t.elapsed().as_millis(),
        h.total_level,
        h.gp,
        h.slayer_coins
    );
    let ocr_skill = st.skill.as_deref().unwrap_or("None");
    println!("  action:  save {} / {}    ocr {} / {}", py_str(&h.active_entity), py_str(&h.active_action), ocr_skill, py_str(&st.detail));
    let levels = save.skill_levels();
    if let Some(skill) = &st.skill {
        let saved = levels.iter().find(|(s, _)| s == skill).map(|(_, l)| *l);
        println!("  level:   save {}    ocr {}", saved.map_or("None".into(), |l| l.to_string()),
            st.level.map_or("None".into(), |l| l.to_string()));
    }
    let bank = save.bank()?;
    let filled = bank.iter().filter(|s| s.quantity > 0).count();
    println!(
        "  bank:    save {} stacks ({filled} with pieces, {} placeholders)    ocr {}/{}",
        bank.len(),
        bank.len() - filled,
        st.bank_used.map_or("None".into(), |v| v.to_string()),
        st.bank_max.map_or("None".into(), |v| v.to_string())
    );
    let mut foods = Vec::new();
    for activity in ["Combat", "Thieving", "Agility"] {
        match save.selected_food(activity)? {
            Some(item) => foods.push(format!("{activity} {} x{}", display_name(&item), save.bank_count(&item)?)),
            None => foods.push(format!("{activity} none")),
        }
    }
    println!("  food:    {}", foods.join(", "));
    println!("  hp:      {} (current; the maximum is not in the save)", save.hp()?);
    let worn: Vec<String> = save.equipped()?.iter().map(|(slot, item, n)| format!("{slot} {item} x{n}")).collect();
    println!("  worn:    {}", worn.join(", "));
    let gear: Vec<String> = save.bank()?.iter().filter(|s| s.item.contains("Adamant")).map(|s| format!("{} x{}", s.item, s.quantity)).collect();
    println!("  bank:    {}", gear.join(", "));
    let body: Vec<String> = levels.iter().map(|(n, l)| format!("{}: {l}", py_str(n))).collect();
    println!("  levels:  {{{}}}", body.join(", "));
    Ok(())
}

fn main() -> Result<()> {
    set_dpi_aware();
    let a = args()?;
    if a.config {
        let dir = melvor_store::data_dir();
        let cfg: melvor_store::Config = melvor_store::load(&dir.join("config.json"))?;
        for (i, step) in cfg.rotation.iter().enumerate() {
            println!(
                "rotation {}: {}{} {} {}",
                i + 1,
                step.skill,
                if step.is_enabled() { "" } else { " (off)" },
                step.target.as_deref().unwrap_or("auto"),
                step.minutes.as_ref().map_or(String::new(), |m| format!("{m} min")),
            );
        }
    }
    if let Some((skill, category, name)) = &a.recipe {
        let mut g = Game::new(GameWindow::default())?;
        g.logs_dir = std::env::current_dir().ok();
        g.ui()?;
        let found = g.survey_recipes(skill, Some(std::slice::from_ref(category)))?;
        let Some(r) = found.iter().max_by(|a, b| {
            melvor_game::similar(&a.name, name).total_cmp(&melvor_game::similar(&b.name, name))
        }) else {
            bail!("no recipes read");
        };
        println!("recipe: {} {}/{}", r.name, r.raw, r.need);
        println!("create: {}", g.create_recipe(skill, r)?);
        for i in 0..4 {
            std::thread::sleep(std::time::Duration::from_secs(4));
            let st = g.status()?;
            g.keep_picture(&format!("probe_recipe_{i}.png"));
            println!("{i}: {:?} {:?}", st.skill, st.detail);
        }
        println!("stop: {}", g.stop_creating(skill)?);
        return Ok(());
    }
    if a.masters {
        let mut g = Game::new(GameWindow::default())?;
        g.ui()?;
        if g.read_union(0.03, 0.30, 0.97, 0.60)?.iter().any(|l| l.text.contains("Fight Now")) {
            println!("popup open: closing it first -> {}", g.close_masters()?);
        }
        if !g.open_combat()? {
            bail!("the Combat page did not open");
        }
        for t in g.slayer_masters()? {
            println!("{:?} {:?} {:?} {:?}/{:?} enabled {}", t.master, t.monster, t.area, t.done, t.total, t.enabled);
        }
        g.close_masters()?;
        std::thread::sleep(std::time::Duration::from_secs(1));
        let still = g.read_union(0.03, 0.08, 0.97, 0.96)?.iter().filter(|l| l.text.contains("Fight Now")).count();
        println!("after close: {still} Fight Now left");
        g.keep_picture("after_masters_close.png");
        return Ok(());
    }
    if a.frame.is_none() {
        use melvor_window::{desktop, guard};
        println!(
            "desktop: other bot {}, user idle {:.0}s, screen locked {}",
            guard::other_bot().unwrap_or_else(|| "none".into()),
            desktop::user_idle_seconds(),
            desktop::screen_locked(),
        );
    }
    match &a.frame {
        Some(path) => run(ImageSource::open(path)?, &a),
        None => run(GameWindow::default(), &a),
    }
}
