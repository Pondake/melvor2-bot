//! Selling from the Bank, ported from `bot/game.py` (`appraise_item`, `sell_item`). The Sell block of the
//! selected item is read by `bank::sell_block` (Python `_sell_rows`).
//!
//! This is the only place that touches the Sell block. The amount the game says it will sell is checked
//! against the planned number before the hold; any mismatch aborts.

use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget, Key};
use regex::Regex;
use tracing::{info, warn};

use crate::bank::title_price;
use crate::shop::is_action_button;
use crate::Game;

// "All but1 AJI" at UI scale 0.659: 9 Hard Leather Cowls and a Silver Topaz Amulet were up for sale for days.
static ALL_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bA[lIiJj1|]{2}\s*$").unwrap());
static AMOUNT_FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\d,.]+$").unwrap());

/// What one `sell_item` did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sale {
    /// GP received (0: nothing sold, or a dry run).
    pub gp: i64,
    /// Pieces sold.
    pub pieces: i64,
    /// Pieces of the item left in the bank, when the stack was read (None: not found or not read).
    pub stack: Option<i64>,
    /// The item is also worn ("Will Replace: <itself>"): the bank stack is all spare.
    pub worn: bool,
}

fn pause(seconds: f64) {
    sleep(Duration::from_secs_f64(seconds.max(0.0)));
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// The Sell block's "All but 1 | All" row: its right end is All, which only fills in the amount.
    fn press_all(&mut self, rows: &[Line], name: &str) -> Result<Option<Line>> {
        let Some(row) = rows.iter().find(|ln| ALL_END.is_match(&ln.text)).cloned() else { return Ok(None) };
        let (dx, w) = (self.px(26.0)?, self.px(22.0)?);
        let all = Line { text: "All".into(), x: row.x + row.w - dx, y: row.y, w, h: row.h };
        self.click(&all, &format!("count the stack of {name}"), 0.5, false)?;
        Ok(Some(row))
    }

    /// Bank: (pieces in the bank, GP per piece) of `name`, read from the Sell block. Sells nothing.
    pub fn appraise_item(&mut self, name: &str) -> Result<Option<(i64, f64)>> {
        if !self.open_bank()? {
            return Ok(None);
        }
        let found = self.appraise_selected(name);
        self.clear_bank_search()?;
        found
    }

    fn appraise_selected(&mut self, name: &str) -> Result<Option<(i64, f64)>> {
        let Some(panel) = self.bank_select(name)? else { return Ok(None) };
        let px = self.px_fn()?;
        // The title row shows the price per piece, also for an empty stack ("Sell 0 for 0 GP" after All:
        // Trout and Bird Nest were never priced). The Sell block gives the stack.
        let header = title_price(&panel, name, &px);
        let (rows, _) = self.sell_rows()?;
        let offer = match self.press_all(&rows, name)? {
            Some(_) => self.sell_rows()?.1.filter(|o| o.0 > 0),
            None => None,
        };
        Ok(match (offer, header) {
            (Some((n, gp)), _) => Some((n, gp as f64 / n as f64)),
            (None, Some(each)) => Some((0, each)),
            (None, None) => None,
        })
    }

    /// Bank: sell part of the stack of `name`.
    ///
    /// `plan(have, unit_price, worn)` decides how many to sell once the stack size and the price are
    /// known; `worn` says the item is also worn. The amount is typed, and the hold happens only when the
    /// game shows exactly that amount in its "Sell N for X GP".
    pub fn sell_item(&mut self, name: &str, plan: &mut dyn FnMut(i64, f64, bool) -> i64) -> Result<Sale> {
        if !self.open_bank()? {
            return Ok(Sale::default());
        }
        let sale = self.sell_selected(name, plan);
        self.clear_bank_search()?;
        sale
    }

    fn sell_selected(&mut self, name: &str, plan: &mut dyn FnMut(i64, f64, bool) -> i64) -> Result<Sale> {
        let mut sale = Sale::default();
        let Some(panel) = self.bank_select(name)? else { return Ok(sale) };
        sale.worn = self.worn_in_panel(&panel, name)?;
        let (rows, _) = self.sell_rows()?;
        let Some(all_row) = self.press_all(&rows, name)? else {
            warn!("sell: no All button for {name}");
            return Ok(sale);
        };
        let (rows, offer) = self.sell_rows()?;
        let Some((have, total)) = offer.filter(|o| o.0 > 0) else {
            warn!("sell: could not read the stack of {name}");
            return Ok(sale);
        };
        sale.stack = Some(have);
        let unit = total as f64 / have as f64;
        let amount = plan(have, unit, sale.worn).min(have);
        if amount <= 0 {
            info!("sell: {name} x{have} at {unit:.1} GP - nothing to spare");
            return Ok(sale);
        }
        // The amount field sits left of "All but 1 | All" on the same row.
        let near = self.px(12.0)?;
        let field = rows.iter().find(|r| AMOUNT_FIELD.is_match(r.text.trim()) && (r.cy() - all_row.cy()).abs() < near);
        let (fx, fy) = match field {
            Some(f) => (f.cx(), f.cy()),
            None => (all_row.x - self.px(100.0)?, all_row.cy()),
        };
        if let Some(guard) = self.guard.as_mut() {
            guard()?; // the user is playing: stand back before typing into their game
        }
        self.win.click(fx as f64, fy as f64, Duration::from_millis(100))?;
        pause(0.3);
        for _ in 0..10 {
            self.win.key(Key::Backspace)?;
        }
        self.win.type_text(&amount.to_string())?;
        self.win.key(Key::Enter)?;
        pause(0.6);
        self.park_mouse()?;
        let (rows, offer) = self.sell_rows()?;
        let Some((shown, gp)) = offer.filter(|o| o.0 == amount) else {
            warn!("sell: wanted {amount} {name} but the game shows {offer:?} - not selling");
            return Ok(sale);
        };
        let Some(hold) = rows.iter().find(|r| is_action_button(&r.text, "Sell Items")).cloned() else {
            warn!("sell: no sell button for {name}");
            return Ok(sale);
        };
        self.hold(&hold, &format!("sell {shown} {name} for {gp} GP"), 2.5, true)?;
        if self.dry_run {
            return Ok(sale);
        }
        info!("sold {shown} {name} for {gp} GP ({} left)", have - shown);
        Ok(Sale { gp, pieces: shown, stack: Some(have - shown), worn: sale.worn })
    }
}
