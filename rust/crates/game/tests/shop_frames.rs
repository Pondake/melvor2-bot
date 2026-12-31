//! The Shop's upgrade cards read from saved frames (live captures of 2026-12-06, UI scale 0.866). The
//! category list on the left is blanked out; nothing else is changed.
//!
//! Every visible chip belongs to its own card, the gold "have" is the top-bar gold, the needs are exact,
//! and a card whose chips are off screen gets no costs.

use melvor_game::Game;
use melvor_game::shop::ShopEntry;
use melvor_window::ImageSource;

fn read(frame: &str) -> (Option<i64>, Vec<ShopEntry>) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(frame);
    let mut game = Game::new(ImageSource::open(&path).unwrap()).unwrap();
    let gold = game.read_gold().unwrap();
    (gold, game.shop_cards("?").unwrap())
}

/// The costs of the card `name` (with `skill` when several cards share the name).
fn costs(cards: &[ShopEntry], name: &str, skill: Option<&str>) -> Vec<(i64, i64)> {
    let found: Vec<&ShopEntry> = cards.iter().filter(|c| c.name == name && skill.is_none_or(|s| c.skill.as_deref() == Some(s))).collect();
    assert_eq!(found.len(), 1, "{name} {skill:?} in {cards:#?}");
    assert!(found[0].chips <= found[0].costs.len(), "{name}: {} chips, costs {:?}", found[0].chips, found[0].costs);
    found[0].costs.clone()
}

/// The gold chip's "have" is the top-bar gold, which the game rounds ("250.1K" against "250.15K").
fn is_gold(have: i64, gold: i64) -> bool {
    (have - gold).abs() <= 150
}

#[test]
fn mining_tools() {
    let (gold, cards) = read("shop_Mining.png");
    let gold = gold.unwrap();
    assert_eq!(cards.len(), 6, "{cards:#?}");
    let adamant = costs(&cards, "Adamant Pickaxe Head", None);
    assert_eq!(adamant.iter().map(|c| c.1).collect::<Vec<_>>(), vec![75_000, 75]);
    assert!(is_gold(adamant[0].0, gold));
    assert_eq!(adamant[1].0, 309);
    // Third in the first row, and the card the old read lost completely.
    let rune = costs(&cards, "Rune Pickaxe Head", None);
    assert_eq!(rune.iter().map(|c| c.1).collect::<Vec<_>>(), vec![150_000, 125]);
    assert!(is_gold(rune[0].0, gold));
    assert_eq!(rune[1].0, 0);
    let dawnsteel = costs(&cards, "Dawnsteel Pickaxe Head", None);
    assert_eq!(dawnsteel.iter().map(|c| c.1).collect::<Vec<_>>(), vec![500_000, 150]);
    assert!(is_gold(dawnsteel[0].0, gold));
    // The second row is cut off below its requirements: no chips in view, so no costs.
    for name in ["Dragon Pickaxe Head", "Yew Pickaxe Handle", "Magic Pickaxe Handle"] {
        assert_eq!(costs(&cards, name, None), vec![], "{name}");
    }
}

#[test]
fn woodcutting_tools() {
    let (gold, cards) = read("shop_Woodcutting.png");
    let gold = gold.unwrap();
    let rune = costs(&cards, "Rune Axe Head", None);
    assert_eq!(rune.iter().map(|c| c.1).collect::<Vec<_>>(), vec![150_000, 125]);
    let dawnsteel = costs(&cards, "Dawnsteel Axe Head", None);
    assert_eq!(dawnsteel.iter().map(|c| c.1).collect::<Vec<_>>(), vec![500_000, 150]);
    let dragon = costs(&cards, "Dragon Axe Head", None);
    assert_eq!(dragon.iter().map(|c| c.1).collect::<Vec<_>>(), vec![2_000_000, 350]);
    for card in [&rune, &dawnsteel, &dragon] {
        assert!(is_gold(card[0].0, gold), "{card:?}");
        assert_eq!(card[1].0, 0);
    }
    for name in ["Magic Axe Handle", "Hard Oak Axe Handle", "Redwood Axe Handle"] {
        assert_eq!(costs(&cards, name, None), vec![], "{name}");
    }
}

#[test]
fn farming_upgrades() {
    let (gold, cards) = read("shop_Farming.png");
    let gold = gold.unwrap();
    let mut expect = vec![
        ("Farmhand II", vec![750_000]),
        ("Farmhand III", vec![5_000_000]),
        ("Farmhand IV", vec![10_000_000]),
        ("Pest Control I", vec![10_000, 2_000]),
        // The second row's chips are cut by the bottom of the card area but readable.
        ("Pest Control II", vec![300_000, 3_000]),
        ("Pest Control III", vec![600_000, 4_000]),
    ];
    for (name, needs) in expect.drain(..) {
        let card = costs(&cards, name, None);
        assert_eq!(card.iter().map(|c| c.1).collect::<Vec<_>>(), needs, "{name}");
        assert!(is_gold(card[0].0, gold), "{name}: {card:?}");
    }
    assert_eq!(costs(&cards, "Pest Control I", None)[1].0, 490);
    assert_eq!(costs(&cards, "Pest Control II", None)[1].0, 6);
    assert_eq!(costs(&cards, "Pest Control III", None)[1].0, 3);
}

#[test]
fn bank_slots() {
    let (gold, cards) = read("shop_Bank_Slots.png");
    let gold = gold.unwrap();
    assert_eq!(cards.len(), 6, "{cards:#?}");
    // Top row: gold chips in view.
    for (name, skill, need) in [
        ("+30 Bank Slots", "Woodcutting", 250_000),
        ("+25 Bank Slots", "Firemaking", 25_000),
        ("+30 Bank Slots", "Firemaking", 250_000),
    ] {
        let card = costs(&cards, name, Some(skill));
        assert_eq!(card.len(), 1, "{name} {skill}: {card:?}");
        assert_eq!(card[0].1, need, "{name} {skill}");
        assert!(is_gold(card[0].0, gold), "{name} {skill}: {card:?}");
    }
    // Bottom row: the chips are below the fold.
    for skill in ["Fishing", "Cooking", "Mining"] {
        assert_eq!(costs(&cards, "+30 Bank Slots", Some(skill)), vec![], "{skill}");
    }
}

#[test]
fn combat_upgrades() {
    let (gold, cards) = read("shop_Combat_Upgrades.png");
    let gold = gold.unwrap();
    assert_eq!(cards.len(), 3, "{cards:#?}");
    for (name, need) in [("Battle Loadout", 10_000), ("Auto Eat 2", 500_000), ("Auto Eat 3", 10_000_000)] {
        let card = costs(&cards, name, None);
        assert_eq!(card.len(), 1, "{name}: {card:?}");
        assert_eq!(card[0].1, need, "{name}");
        assert!(is_gold(card[0].0, gold), "{name}: {card:?}");
    }
    let auto_eat_3 = cards.iter().find(|c| c.name == "Auto Eat 3").unwrap();
    assert_eq!(auto_eat_3.task, Some(("Blackstone Gauntlet".to_string(), 0, 10)));
}
