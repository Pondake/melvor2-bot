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
}

fn args() -> Result<Args> {
    let mut a = Args { frame: None, save: None, levels: false, config: false };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--frame" => a.frame = it.next().map(PathBuf::from),
            "--save" => a.save = it.next().map(PathBuf::from),
            "--levels" => a.levels = true,
            "--config" => a.config = true,
            "-h" | "--help" => {
                println!("probe [--frame <png>] [--save <png>] [--levels] [--config]");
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
    if a.levels {
        let t = Instant::now();
        let levels = g.skill_levels()?;
        let body: Vec<String> = levels.iter().map(|(n, l)| format!("{}: {l}", py_str(n))).collect();
        println!("levels: {{{}}}  ({} ms)", body.join(", "), t.elapsed().as_millis());
    }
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
    match &a.frame {
        Some(path) => run(ImageSource::open(path)?, &a),
        None => run(GameWindow::default(), &a),
    }
}
