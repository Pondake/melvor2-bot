# The game's save file (format 33, Alpha 0.11.8; format 34, 0.11.9, has the same layout)

What `crates/save` reads, written down from the bytes and from how the game reads them back. The
format belongs to the game and can change with any update: `melvor_save::KNOWN_VERSIONS` lists the
versions checked. A newer version is read only when `Save::check` passes (the levels add up to the total level in the
header, and the bank, equipment, Toolbelt, food and hitpoints read to plausible values); otherwise it is refused and the
bot keeps to OCR.

The bot only ever reads the save: into memory, with the file shared, never opened for writing.
No key is involved: the file is compressed, not encrypted.

## Where

`%APPDATA%\Games By Malcs\Melvor Idle 2\steam\<account>\saves\save_<save id>.sav`

Next to it the game keeps `save_<save id>.bak` (the previous save) and sometimes a `.tmp.stmp`
(a half-written copy). The game writes a new save about every 10 s (`godot.log`: "Saving active save
locally"). The file's modified time lags about 20 s behind (Windows updates that metadata lazily),
so the age comes from the timestamp in the header.

## Layers

1. **Brotli.** The whole file is one Brotli stream. The game flushes it but never closes it, so the
   stream has no final block: a strict decoder reports an error at the end. Everything decoded up
   to the end of the input is the data (about 2.6 MB from 176 KB).
2. **.NET `BinaryWriter` output**: little-endian integers and doubles, `bool` as one byte, strings as
   a 7-bit variable length (bytes, not characters) followed by UTF-8.
3. **Regions**: an `int32` byte length followed by that many bytes. Everything that may be skipped
   (an entity, a component) sits in a region, so unknown parts are skipped by length.

Game objects (items, skills, recipes) are written as their id string, e.g. `MelvorBase:Glowfin`.

## Top level

| Field | Type | Notes |
|---|---|---|
| version | int32 | the game's save version enum; 33 = Alpha 0.11.8 |
| save id | 16 bytes | a GUID (not used by the bot) |
| character name | string | |
| game mode | string | |
| timestamp | int64 | `DateTime.ToBinary()`: top 2 bits are the kind, the rest UTC ticks (100 ns since 0001-01-01) |
| active entity | string | the running skill as the save list shows it ("Thieving"); empty when idle |
| active entity icon | string | resource path |
| active action | string | what it does ("Crafting Stall"); empty when idle |
| active action icon | string | resource path |
| total level | int32 | |
| GP | int64 | |
| Slayer coins | int64 | |
| demo | bool | |
| entity count | int32 | |
| entities | repeated | `string id` + region (below) |
| after the entities | | action manager, RNG state, event log, passive actions, a bool: not read |

An entity region holds an `int32` component count, then per component a `string key` and a region.
Entities are the skills (`MelvorBase:Woodcutting`, ...), `MelvorBase:Bank`, `MelvorBase:Combat`,
`MelvorBase:Shop`, `MelvorBase:Quests`, `MelvorBase:Layout` and a few more. Every skill has an
`Experience` component; the gathering and production skills add `Action`, `Tracker`, `Statistics`,
`Toolbelt`, `MasteryGuild` and others.

## Components the bot reads

### `<skill>` / `Experience`

One `double`: the skill's xp. The level comes from the game's standard table:

```
xp_for_level(1) = 0
xp_for_level(L) = floor(0.25 * sum_{i=1}^{L-1} floor(i + 300 * 2^(i/7)))
level = the highest L with xp >= xp_for_level(L), capped at 99
```

(Level 2 at 83 xp, 10 at 1,154, 99 at 13,034,431.) Agility techniques and hunting animals have
tables of their own, which the bot does not need yet.

### `Bank` / `Inventory`

| Field | Type |
|---|---|
| default tab for new items | int32 |
| tab count | int32 |
| per tab: max stacks, min stack quantity, max stack quantity | int32 x 3 |
| per tab: stack combining allowed, same-item stacks allowed | bool x 2 |
| per tab: stack count | int32 |
| per stack: quantity | int32 |
| per stack: placeholder, locked | bool x 2 |
| per stack: item | string id |
| per tab: label | string |
| per tab: tag count, then per tag: is product, is ingredient (bool x 2), tag (string) | |
| per tab: has icon item (bool), then the item (string) | |
| after the tabs | locked items, default tabs per item, custom sort order, placeholder list: not read |

The bank counter at the top of the screen ("303 / 620") counts every stack, placeholders included.

### `Combat` / `Player`

Starts with a region that holds one `int32`: the player's current hitpoints. There is one pool for
Combat, Thieving and Agility. The maximum is a computed stat and is not saved (the screen shows it).

### `Combat`, `Thieving`, `Agility` / `Food`

| Field | Type |
|---|---|
| has selected food | bool |
| selected food | string id (only when the bool is true) |
| favourites, hidden items, display options, loadout foods | not read |

### `Combat` / `Equipment` (the selected loadout only)

| Field | Type |
|---|---|
| slot count | i32 |
| per slot: name | string ("MelvorBase:Ammo", "MelvorBase:Weapon", ...) |
| per slot: region | i32 length, then: quantity (i32, -1 when empty or filled by another slot), filled by another slot's item (bool: a 2H weapon in Offhand), has item (bool), item id (string, only when has item) |

`Save::equipped` reads it. The arrows in the quiver are the Ammo slot's quantity.

### `<skill>` / `Toolbelt`

| Field | Type |
|---|---|
| slot count | i32 |
| per slot: name | string ("MelvorBase:CombatPotion", "MelvorBase:FishingTool", ...) |
| per slot: region | quantity (i32, -1 when empty), has item (bool), item id (string, only when has item) |
| other loadouts (Combat only) | i32 count, then per loadout its name (string) and a region with the same slot list |

The first list is the selected loadout's. `Save::toolbelt` reads all of them.

The selected food is eaten straight from the bank: the count shown next to it on the screen is the
item's bank quantity (sum of its stacks).

## Checked against the screen (2026-12-06)

- All 25 skill levels equal the sidebar.
- Bank stacks equal the bank counter (303 / 620).
- Thieving food (Glowfin) and current HP equal the Thieving header in the same second (328 / 400, 1178).
- Active entity and action equal the status bar ("Thieving" / "Capital Citizen"; the status bar adds
  the tier, "Capital Citizen III").
