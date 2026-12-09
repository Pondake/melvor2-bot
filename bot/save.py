"""Read the game's own save file: exact state without OCR (levels, bank counts, selected food, HP).

Read-only: the file is read into memory with full sharing (the game may replace it meanwhile) and is
never opened for writing. The game writes a new save about every 10 s, so values can be that old: the
screen stays the source for anything that changes within seconds (HP during a fight).

Format (game save version 33, Alpha 0.11.8), as decoded from the bytes:

- The whole file is one Brotli stream that the game flushes but never closes: there is no final block,
  so a strict decoder fails at the end. Everything decoded up to the end of the input is the data.
- Inside: .NET ``BinaryWriter`` output (little-endian numbers, bool as one byte, strings as a 7-bit
  byte length + UTF-8). Skippable parts sit in regions: an int32 byte length + that many bytes.
- Header: version, 16-byte save id, character, game mode, timestamp (``DateTime.ToBinary``), active
  entity + icon, active action + icon, total level, GP (int64), Slayer coins (int64), demo (bool).
- Then a count of entities, each a string id ("MelvorBase:Thieving") + a region holding a count of
  components, each a string key ("Experience", "Food", "Inventory") + a region.

Any other version is refused: the bot then keeps to OCR.
"""
from __future__ import annotations

import logging
import os
import pathlib
import re
import struct
import threading
import time
from dataclasses import dataclass, field

log = logging.getLogger("bot.save")

KNOWN_VERSIONS = (33,)
NS = "MelvorBase:"
MAX_AGE = 15.0  # seconds: an older save is not used (the game is closed, stuck or no longer saving)
_UNIX_EPOCH_TICKS = 621_355_968_000_000_000


class SaveError(Exception):
    pass


def save_dir() -> pathlib.Path | None:
    appdata = os.environ.get("APPDATA")
    return pathlib.Path(appdata) / "Games By Malcs" / "Melvor Idle 2" / "steam" if appdata else None


def find_save(root: pathlib.Path | None = None) -> pathlib.Path | None:
    """The newest ``save_*.sav`` of any Steam account (``.bak`` and ``.tmp.stmp`` are the game's own copies)."""
    root = root or save_dir()
    if not root or not root.is_dir():
        return None
    best: tuple[float, pathlib.Path] | None = None
    for account in root.iterdir():
        saves = account / "saves"
        if not saves.is_dir():
            continue
        for f in saves.glob("save_*.sav"):
            try:
                t = f.stat().st_mtime
            except OSError:
                continue
            if best is None or t > best[0]:
                best = (t, f)
    return best[1] if best else None


def read_shared(path: pathlib.Path) -> bytes:
    """The file's bytes, opened read-only with read, write and delete sharing, so the game can still
    write or replace the save while it is read. Python's own open() leaves out delete sharing."""
    try:
        import win32file
    except ImportError:  # not on Windows (tests elsewhere)
        return path.read_bytes()
    h = win32file.CreateFile(
        str(path), win32file.GENERIC_READ,
        win32file.FILE_SHARE_READ | win32file.FILE_SHARE_WRITE | win32file.FILE_SHARE_DELETE,
        None, win32file.OPEN_EXISTING, 0, None)
    try:
        chunks = []
        while True:
            _, data = win32file.ReadFile(h, 1 << 20)
            if not data:
                break
            chunks.append(bytes(data))
        return b"".join(chunks)
    finally:
        h.Close()


def decompress(compressed: bytes) -> bytes:
    """Everything the unfinished Brotli stream holds."""
    import brotli
    dec = brotli.Decompressor()
    parts = []
    try:
        parts.append(dec.process(compressed))
        while True:
            part = dec.process(b"")
            if not part:
                break
            parts.append(part)
    except brotli.error:
        pass  # the unfinished end of the stream
    return b"".join(parts)


class Reader:
    """A cursor over .NET BinaryWriter output."""

    def __init__(self, data, pos: int = 0, end: int | None = None):
        self.data = data
        self.pos = pos
        self.end = len(data) if end is None else end

    def take(self, n: int) -> int:
        start = self.pos
        if n < 0 or start + n > self.end:
            raise SaveError("read past the end")
        self.pos = start + n
        return start

    def bytes(self, n: int) -> bytes:
        s = self.take(n)
        return bytes(self.data[s:s + n])

    def bool(self) -> bool:
        return self.data[self.take(1)] != 0

    def i32(self) -> int:
        return struct.unpack_from("<i", self.data, self.take(4))[0]

    def i64(self) -> int:
        return struct.unpack_from("<q", self.data, self.take(8))[0]

    def f64(self) -> float:
        return struct.unpack_from("<d", self.data, self.take(8))[0]

    def count(self) -> int:
        n = self.i32()
        if n < 0:
            raise SaveError(f"negative length {n}")
        return n

    def string(self) -> str:
        n = shift = 0
        while True:
            b = self.data[self.take(1)]
            n |= (b & 0x7F) << shift
            if b < 0x80:
                break
            shift += 7
            if shift > 28:
                raise SaveError("bad string length")
        s = self.take(n)
        return bytes(self.data[s:s + n]).decode("utf-8", "replace")

    def region(self) -> Reader:
        n = self.count()
        s = self.take(n)
        return Reader(self.data, s, s + n)


def dotnet_binary_to_unix(v: int) -> float:
    """``DateTime.ToBinary()`` to Unix seconds: the top two bits are the kind, the rest UTC ticks."""
    return ((v & 0x3FFF_FFFF_FFFF_FFFF) - _UNIX_EPOCH_TICKS) / 1e7


def display_name(item_id: str) -> str:
    """"MelvorBase:ThugChiefRing" -> "Thug Chief Ring", "Copper2HSword" -> "Copper 2H Sword"."""
    bare = item_id.rsplit(":", 1)[-1]
    out = []
    for i, c in enumerate(bare):
        if i > 0:
            prev, nxt = bare[i - 1], bare[i + 1] if i + 1 < len(bare) else ""
            split = (c.isupper() and (prev.islower() or nxt.islower())) or (c.isdigit() and not prev.isdigit())
            if split and out[-1] != " ":
                out.append(" ")
        out.append(c)
    return "".join(out)


def name_key(name: str) -> str:
    """Compare names without case, spaces or punctuation ("Fireflies in a Jar (Firemaking)")."""
    return re.sub(r"[^a-z0-9]", "", name.lower())


_XP_TABLE: list[float] = []


def xp_for_level(level: int) -> float:
    """The game's standard table: level 2 at 83 xp, 10 at 1,154, 99 at 13,034,431."""
    if not _XP_TABLE:
        _XP_TABLE.extend([0.0, 0.0])  # levels 0 and 1
        total = 0.0
        for i in range(1, 120):
            total += int(i + 300 * 2 ** (i / 7))
            _XP_TABLE.append(float(int(0.25 * total)))
    return _XP_TABLE[max(1, level)]


def level_for_xp(xp: float, cap: int = 99) -> int:
    level = 1
    while level < cap and xp >= xp_for_level(level + 1):
        level += 1
    return level


@dataclass
class Stack:
    item: str          # the game's id, "MelvorBase:Glowfin"
    quantity: int
    placeholder: bool
    tab: int


@dataclass
class Save:
    version: int
    written: float             # Unix seconds, from the header (the file's modified time lags ~20 s)
    active_entity: str         # "Thieving"; empty when idle
    active_action: str         # "Capital Citizen"
    total_level: int
    gp: int
    slayer_coins: int
    components: dict[str, dict[str, Reader]] = field(repr=False, default_factory=dict)
    _bank: list[Stack] | None = field(repr=False, default=None)
    _keyed: dict[str, int] | None = field(repr=False, default=None)

    @property
    def age(self) -> float:
        return time.time() - self.written

    def component(self, entity: str, key: str) -> Reader | None:
        r = self.components.get(NS + entity, {}).get(key)
        return Reader(r.data, r.pos, r.end) if r else None

    def skill_xp(self) -> dict[str, float]:
        out = {}
        for ent, comps in self.components.items():
            r = comps.get("Experience")
            if r is not None and r.end - r.pos >= 8:
                out[ent.rsplit(":", 1)[-1]] = Reader(r.data, r.pos, r.end).f64()
        return out

    def skill_levels(self) -> dict[str, int]:
        return {skill: level_for_xp(xp) for skill, xp in self.skill_xp().items()}

    def bank(self) -> list[Stack]:
        """Every stack, tab by tab (placeholders included, with quantity 0)."""
        if self._bank is not None:
            return self._bank
        r = self.component("Bank", "Inventory")
        if r is None:
            raise SaveError("no bank inventory")
        r.i32()  # default tab for new items
        out = []
        for tab in range(r.count()):
            r.take(12 + 2)  # max stacks, min and max stack quantity; two stacking flags
            for _ in range(r.count()):
                quantity = r.i32()
                placeholder = r.bool()
                r.bool()  # locked
                out.append(Stack(r.string(), quantity, placeholder, tab))
            r.string()  # tab label
            for _ in range(r.count()):
                r.take(2)  # is product, is ingredient
                r.string()  # tag
            if r.bool():
                r.string()  # icon item
        self._bank = out
        return out

    def bank_counts(self) -> dict[str, int]:
        """Display name -> pieces in the bank (all stacks together; a placeholder counts 0)."""
        out: dict[str, int] = {}
        for s in self.bank():
            name = display_name(s.item)
            out[name] = out.get(name, 0) + max(0, s.quantity)
        return out

    def bank_count(self, name: str) -> int | None:
        """Pieces of an item by display name or id ("Bucket of Sand", "Fishing Potion P1-A", "Mithril
        Boots (u)"); None when the bank holds no stack of that name, placeholders included."""
        if self._keyed is None:
            keyed: dict[str, int] = {}
            for s in self.bank():
                k = name_key(s.item.rsplit(":", 1)[-1])
                keyed[k] = keyed.get(k, 0) + max(0, s.quantity)
            self._keyed = keyed
        return self._keyed.get(name_key(name.rsplit(":", 1)[-1] if name.startswith(NS) else name))

    def ever_had(self, item_id: str) -> bool:
        """Whether the item was ever found: a bank stack (placeholders too), a Toolbelt slot, or the bank's
        statistics. A worn Toolbelt item leaves no placeholder (the Balaclava had no stack at all)."""
        full = item_id if item_id.startswith(NS) else NS + item_id
        if any(s.item == full for s in self.bank()):
            return True
        raw = full.encode("utf-8")
        needle = bytes([len(raw)]) + raw  # a BinaryWriter string: its length first (one byte below 128)
        for ent, comps in self.components.items():
            for key, r in comps.items():
                if key == "Toolbelt" or (ent == NS + "Bank" and key == "Statistics"):
                    if needle in bytes(r.data[r.pos:r.end]):
                        return True
        return False

    def on_toolbelt(self, item_id: str) -> bool:
        """Whether the item sits in a skill's Toolbelt slot (Fireflies in a Jar, a Straw Hat)."""
        full = item_id if item_id.startswith(NS) else NS + item_id
        raw = full.encode("utf-8")
        needle = bytes([len(raw)]) + raw
        return any(needle in bytes(r.data[r.pos:r.end])
                   for comps in self.components.values() for key, r in comps.items() if key == "Toolbelt")

    def selected_food(self, activity: str) -> str | None:
        """The food item id selected for "Combat", "Thieving" or "Agility" (eaten straight from the bank)."""
        r = self.component(activity, "Food")
        if r is None:
            return None
        return r.string() if r.bool() else None

    def food(self, activity: str) -> tuple[str | None, int]:
        """(food display name, pieces left) for an activity; (None, 0) for an empty slot."""
        item = self.selected_food(activity)
        if not item:
            return None, 0
        return display_name(item), self.bank_count(item) or 0

    def hp(self) -> int:
        """Current hitpoints: one pool for Combat, Thieving and Agility. The maximum is not saved."""
        r = self.component("Combat", "Player")
        if r is None:
            raise SaveError("no player")
        return r.region().i32()


def parse(raw) -> Save:
    r = Reader(memoryview(raw))
    version = r.i32()
    if version not in KNOWN_VERSIONS:
        raise SaveError(f"save format version {version} is not known (known: {KNOWN_VERSIONS})")
    r.take(16)  # save id
    r.string()  # character
    r.string()  # game mode
    written = dotnet_binary_to_unix(r.i64())
    active_entity = r.string()
    r.string()  # icon
    active_action = r.string()
    r.string()  # icon
    total_level, gp, slayer = r.i32(), r.i64(), r.i64()
    r.bool()  # demo
    comps: dict[str, dict[str, Reader]] = {}
    for _ in range(r.count()):
        ent = r.string()
        body = r.region()
        mine = comps.setdefault(ent, {})
        for _ in range(body.count()):
            key = body.string()
            mine[key] = body.region()
    return Save(version, written, active_entity, active_action, total_level, gp, slayer, comps)


def load(path: pathlib.Path) -> Save:
    return parse(decompress(read_shared(path)))


class SaveWatch:
    """The latest save, re-read at most every `interval` seconds; None when it is missing, unreadable,
    of an unknown version or older than `max_age` (then the bot keeps to OCR)."""

    def __init__(self, path: pathlib.Path | None = None, interval: float = 2.0, max_age: float = MAX_AGE):
        self.path = path
        self.interval = interval
        self.max_age = max_age
        self.save: Save | None = None
        self.read_at = 0.0
        self.problem = ""          # why the last read gave nothing (logged once per change)
        self._lock = threading.Lock()

    def _note(self, problem: str) -> None:
        if problem != self.problem:
            if problem:
                log.info("save: not used (%s) - OCR only", problem)
            else:
                log.info("save: reading %s", self.path)
            self.problem = problem

    def get(self, max_age: float | None = None) -> Save | None:
        max_age = self.max_age if max_age is None else max_age
        with self._lock:
            now = time.time()
            if now - self.read_at >= self.interval:
                self.read_at = now
                try:
                    path = self.path or find_save()
                    if path is None:
                        raise SaveError("no save file found")
                    self.path = path
                    self.save = load(path)
                    self._note("")
                except Exception as e:  # noqa: BLE001 - any failure means: no save, use OCR
                    self.save = None
                    self.path = None if isinstance(e, FileNotFoundError) else self.path
                    self._note(str(e) or type(e).__name__)
            s = self.save
        if s is None:
            return None
        if s.age > max_age:
            self._note(f"save older than {max_age:.0f} s")
            return None
        return s
