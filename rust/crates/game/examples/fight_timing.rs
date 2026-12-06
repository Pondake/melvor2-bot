//! Live, read-only: time every read a fight tick makes (pop-up check, status bar, page check, vitals,
//! HP bar markers). Nothing is clicked; the page stays as it is.
//!
//!   cargo run --release -p melvor-game --example fight_timing [-- <frame.png>]

use std::time::Instant;

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{FrameSource, GameWindow, ImageSource, InputTarget, set_dpi_aware};

fn time<T>(what: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let t = Instant::now();
    let out = f()?;
    println!("{what:<44} {:>6.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    Ok(out)
}

fn report<S: FrameSource + InputTarget>(g: &mut Game<S>) -> Result<()> {
    for round in 0..2 {
        println!("-- round {round}");
        let all = Instant::now();
        time("snap", || g.snap().map(|_| ()))?;
        time("read 1x (popup area)", || g.read(0.28, 0.10, 0.78, 0.97, 1.0))?;
        time("read_union item opened", || g.read_union(0.30, 0.22, 0.78, 0.78))?;
        time("read_union menu", || g.read_union(0.38, 0.10, 0.62, 0.80))?;
        time("read_union lower", || g.read_union(0.28, 0.55, 0.72, 0.97))?;
        let st = time("status", || g.status())?;
        println!("   status: {:?} {:?}", st.skill, st.detail);
        time("read 1x title", || g.read(0.30, 0.0, 0.56, 0.07, 1.0))?;
        time("read 1x run button", || g.read(0.60, 0.84, 1.0, 0.99, 1.0))?;
        time("read_union run button", || g.read_union(0.60, 0.84, 1.0, 0.99))?;
        let v = time("combat_vitals", || g.combat_vitals())?;
        println!("   vitals: {v:?}");
        time("read_union food", || g.read_union(0.22, 0.84, 0.52, 0.99))?;
        if let Some(m) = v.hp_max {
            let mk = time("hp_markers", || g.hp_markers(v.hp, m))?;
            println!("   markers: {mk:?}");
        }
        println!("total {:.0} ms", all.elapsed().as_secs_f64() * 1000.0);
    }
    // The reads of one fight look as the bot makes them now: one capture shared, a quick pop-up look.
    for round in 0..3 {
        println!("-- fight look {round} (frame reuse)");
        let all = Instant::now();
        g.win.reuse = Some(std::time::Duration::from_millis(500));
        time("popup_hint", || g.popup_hint())?;
        time("status", || g.status())?;
        time("combat_here", || g.combat_here())?;
        let v = time("combat_vitals", || g.combat_vitals())?;
        if let Some(m) = v.hp_max {
            time("hp_markers", || g.hp_markers(v.hp, m))?;
        }
        g.win.reuse = None;
        g.win.drop_frame();
        println!("total {:.0} ms", all.elapsed().as_secs_f64() * 1000.0);
    }
    Ok(())
}

fn main() -> Result<()> {
    set_dpi_aware();
    match std::env::args().nth(1) {
        Some(frame) => {
            let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
            println!("ui scale: {:.3}", g.ui()?);
            report(&mut g)
        }
        None => {
            let mut g = Game::new(GameWindow::default())?;
            println!("ui scale: {:.3}", g.ui()?);
            report(&mut g)
        }
    }
}
