//! Shop and Sell-block reads over a saved frame: the gold under "Shop", the upgrade cards of the open
//! category with their cost chips, the card of one item for sale, and the bank's Sell block. Nothing
//! reaches the game.
//!
//!   cargo run --release -p melvor-game --example shop -- <frame.png> [item name]
//!   cargo run --release -p melvor-game --example shop -- --chips <chips crop.png>
//!
//! `--chips` reads a crop of the cost strip only (as `logs/grain_chips.png`), at the tuned scale.

use anyhow::{Context, Result};
use melvor_game::shop::{CARDS_X, cost_chips, read_chips};
use melvor_game::{Game, TUNED_SCALE};
use melvor_ocr::Ocr;
use melvor_window::{ImageSource, py_round, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--chips") {
        let path = args.get(1).context("crop path")?;
        let img = image::open(path)?.to_rgb8();
        let px = |v: f64| py_round(v * TUNED_SCALE) as i32;
        let ocr = Ocr::new()?;
        let mut boxes = cost_chips(&img, px(70.0), px(38.0), 40);
        if boxes.is_empty() {
            boxes = cost_chips(&img, px(60.0), px(26.0), 40);
        }
        println!("chips: {boxes:?}");
        println!("have / need: {:?}", read_chips(&ocr, &img, &boxes));
        return Ok(());
    }
    let frame = args.first().context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    println!("ui scale: {:.3} (measured {:?})", g.ui()?, g.measured_scale);
    println!("gold (top bar): {:?}", g.read_gold()?);
    if std::env::var_os("SHOP_LINES").is_some() {
        let mut lines = g.read_union(CARDS_X, 0.10, 1.0, 0.97)?;
        lines.extend(g.green_buttons(CARDS_X, 0.10, 1.0, 0.97)?);
        for ln in lines {
            println!("line cx {} cy {} h {}: {:?}", ln.cx(), ln.cy(), ln.h, ln.text);
        }
    }
    for e in g.shop_cards("?")? {
        println!(
            "card {:?}: {:?} {:?} costs {:?}{} task {:?}",
            e.name,
            e.skill,
            e.level,
            e.costs,
            if e.exact { " (exact)" } else { "" },
            e.task
        );
    }
    if let Some(name) = args.get(1) {
        println!("item {name:?}: {:?}", g.shop_item_card(name)?);
    }
    let (rows, offer) = g.sell_rows()?;
    println!("sell block: {} lines, offer {offer:?}", rows.len());
    Ok(())
}
