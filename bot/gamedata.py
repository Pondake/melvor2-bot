"""Read-only facts from the game's own data, embedded as JSON in the local Melvor2.exe.

Only what the bot needs is extracted, at runtime, from the user's own install; nothing of it is kept in
the repository. The result is cached in the data folder, keyed on the exe's size and modified time.
"""
from __future__ import annotations

import json
import logging
import mmap
import pathlib
import re

from . import steam
from .paths import ROOT

log = logging.getLogger(__name__)

CACHE = ROOT / "logs" / "gamedata.json"
CACHE_VERSION = 4


def game_exe() -> pathlib.Path | None:
    manifest = steam.manifest_path()
    if not manifest:
        return None
    try:
        kv = steam._vdf_pairs(manifest.read_text(encoding="utf-8", errors="replace"))
    except OSError:
        return None
    exe = manifest.parent / "common" / kv.get("installdir", "") / steam.GAME_EXE
    return exe if exe.is_file() else None


def _object_at(m, start: int) -> dict | None:
    """The JSON object that starts at `start` (a "{"), brace-matched; None when it does not parse."""
    depth, i, in_str, esc = 0, start, False, False
    end = min(len(m), start + 400_000)
    while i < end:
        c = m[i]
        if in_str:
            if esc:
                esc = False
            elif c == 0x5C:  # backslash
                esc = True
            elif c == 0x22:
                in_str = False
        elif c == 0x22:
            in_str = True
        elif c == 0x7B:
            depth += 1
        elif c == 0x7D:
            depth -= 1
            if depth == 0:
                try:
                    return json.loads(bytes(m[start:i + 1]).decode("utf-8"))
                except ValueError:
                    return None
        i += 1
    return None


def _enclosing(m, at: int) -> dict | None:
    """The object whose "Id" field is the last one before `at`."""
    id_at = m.rfind(b'"Id": "', 0, at)
    start = m.rfind(b"{", 0, id_at) if id_at >= 0 else -1
    return _object_at(m, start) if start >= 0 else None


def _display(obj: dict) -> str:
    name = obj.get("DisplayName")
    if isinstance(name, dict):
        name = name.get("en") or name.get("En") or next((v for v in name.values() if isinstance(v, str)), "")
    return str(name or obj.get("Id", ""))


def _bare(item_id: str) -> str:
    return item_id.rsplit(":", 1)[-1]


def _parse(exe: pathlib.Path) -> dict:
    """{"thieving": {display name: {"id", "kind", "location", "xp", "interval", "damage", "uniques": [ids]}}}.
    A unique is a rare drop that is a Toolbelt item (Fisherman's Raincoat, Chef's Hat)."""
    out: dict[str, dict] = {}
    with open(exe, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as m:
        recipes = []
        for kind in ("NPC", "Stall"):
            pat = b'"RecipeType": "MelvorBase:' + kind.encode() + b'"'
            i = m.find(pat)
            while i >= 0:
                obj = _enclosing(m, i)
                if obj and obj.get("RareDropTable") is not None:
                    recipes.append((kind, obj))
                i = m.find(pat, i + 1)
        tool_cache: dict[str, bool] = {}

        def is_toolbelt(item_id: str) -> bool:
            bare = _bare(item_id)
            if bare not in tool_cache:
                found = False
                # A literal find is fast over the whole exe (a regex took ~1 s per item); the item's own object
                # has its DisplayName right after the Id.
                for needle in (b'"Id": "' + bare.encode() + b'"', b'"Id": "MelvorBase:' + bare.encode() + b'"'):
                    i = m.find(needle)
                    while i >= 0 and not found:
                        after = m[i + len(needle):i + len(needle) + 80]
                        if re.match(rb',\s*"DisplayName"', after):
                            obj = _object_at(m, m.rfind(b"{", 0, i))
                            found = bool(obj) and "MelvorBase:Toolbelt" in json.dumps(obj.get("Capabilities", {}))
                            break
                        i = m.find(needle, i + 1)
                    if found:
                        break
                tool_cache[bare] = found
            return tool_cache[bare]

        for kind, obj in recipes:
            rares = [d.get("Item", "") for d in obj.get("RareDropTable") or [] if isinstance(d, dict)]
            out[_display(obj)] = {
                "id": obj.get("Id", ""), "kind": kind, "location": _bare(str(obj.get("Category", ""))),
                "xp": obj.get("BaseExperience"), "interval": obj.get("BaseInterval"),
                "damage": obj.get("Damage"),
                "uniques": [r for r in rares if r and is_toolbelt(r)],
                # Every rare drop: the game's collection ticks them all (Lemon, Lost Siblings Wand Collectable).
                "rares": [r for r in rares if r],
            }
        # Every recipe with ingredients (Cooking, Smithing, ...): product display name -> inputs and output.
        made: dict[str, dict] = {}
        pat = b'"Ingredients": {'
        i = m.find(pat)
        while i >= 0:
            obj = _enclosing(m, i)
            if obj and isinstance(obj.get("Products"), list) and obj["Products"]:
                prod = obj["Products"][0]
                ings = (obj.get("Ingredients") or {}).get("Items") or []
                name = _display(obj)
                if isinstance(prod, dict) and ings and name not in made:
                    made[name] = {"in": [[_bare(d.get("Item", "")), int(d.get("Quantity", 1))] for d in ings],
                                  "out": int(prod.get("Quantity", 1) or 1), "product": _bare(prod.get("Item", ""))}
            i = m.find(pat, i + 1)
        # Containers that always give the same (Seaweed Clump: 100 Seaweed): item -> {item: pieces}.
        opens: dict[str, dict[str, int]] = {}
        pat = b'"MelvorBase:Openable": {'
        i = m.find(pat)
        while i >= 0:
            obj = _enclosing(m, i)
            drops = (((obj or {}).get("Capabilities") or {}).get("MelvorBase:Openable") or {}).get("AlwaysDrops") or []
            if obj and drops:
                opens[_bare(obj.get("Id", ""))] = {_bare(d.get("Item", "")): int(d.get("Quantity", 1)) for d in drops}
            i = m.find(pat, i + 1)
        # Fishing spots: what one catch brings on average, containers opened (Sea Edge: 3% Seaweed Clump = 3 Seaweed).
        fishing: dict[str, dict] = {}
        pat = b'"RandomProducts": ['
        i = m.find(pat)
        while i >= 0:
            obj = _enclosing(m, i)
            if obj and "Location" in obj and _display(obj) not in fishing:
                fish = [p for p in obj.get("RandomProducts") or [] if isinstance(p, dict)]
                total = sum(p.get("Weight", 1) for p in fish) or 1
                chance = obj.get("FishChance", 1) or 1
                gives: dict[str, float] = {}
                for p in fish:
                    item = _bare(p.get("Item", ""))
                    gives[item] = gives.get(item, 0) + chance * p.get("Weight", 1) / total
                for p in obj.get("SpecialProducts") or []:
                    item, each = _bare(p.get("Item", "")), p.get("Chance", 0) * p.get("Quantity", 1)
                    for got, n in (opens.get(item) or {item: 1}).items():
                        gives[got] = gives.get(got, 0) + each * n
                fishing[_display(obj)] = {"location": _bare(str(obj.get("Location", ""))),
                                          "xp": obj.get("BaseExperience"), "gives": gives}
            i = m.find(pat, i + 1)
    return {"thieving": out, "recipes": made, "fishing": fishing}


def load() -> dict:
    """The parsed facts, from the cache when the exe has not changed; {} when the exe is not found."""
    exe = game_exe()
    if not exe:
        return {}
    st = exe.stat()
    key = [CACHE_VERSION, st.st_size, int(st.st_mtime)]
    try:
        cached = json.loads(CACHE.read_text(encoding="utf-8"))
        if cached.get("key") == key:
            return cached["data"]
    except (OSError, ValueError, KeyError):
        pass
    try:
        data = _parse(exe)
    except (OSError, ValueError) as e:
        log.warning("gamedata: could not read %s: %s", exe.name, e)
        return {}
    try:
        CACHE.parent.mkdir(parents=True, exist_ok=True)
        CACHE.write_text(json.dumps({"key": key, "data": data}), encoding="utf-8")
    except OSError:
        pass
    log.info("gamedata: %d thieving targets read from the game", len(data.get("thieving", {})))
    return data
