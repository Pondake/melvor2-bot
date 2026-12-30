//! The panel of the selected recipe (healing, pieces) on a frame saved with `probe --save`, with the lines behind it.
//!
//!   cargo run --release -p melvor-game --example recipe_panel -- <frame.png>

use anyhow::Result;
use melvor_game::Game;
use melvor_window::ImageSource;

fn main() -> Result<()> {
    let path = std::env::args().nth(1).expect("a frame");
    let mut g = Game::new(ImageSource::open(std::path::Path::new(&path))?)?;
    for l in g.read_union(0.545, 0.08, 0.80, 0.62)? {
        println!("{:>5} {:>5} {:>4} {:>3}  {}", l.x, l.y, l.w, l.h, l.text);
    }
    println!("{:?}", g.recipe_panel()?);
    Ok(())
}
