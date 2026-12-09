"""Tests for bot/save.py. The live tests read a copy of the newest save (never the game's own file):

    .venv\\Scripts\\python -m unittest tests.test_save -v

Set MELVOR_SAVE to a copied .sav to test that file instead.
"""
import os
import pathlib
import shutil
import struct
import tempfile
import time
import unittest

from bot import save


class Format(unittest.TestCase):
    def test_xp_table_matches_the_game(self):
        self.assertEqual(save.xp_for_level(1), 0)
        self.assertEqual(save.xp_for_level(2), 83)
        self.assertEqual(save.xp_for_level(10), 1154)
        self.assertEqual(save.xp_for_level(99), 13_034_431)
        self.assertEqual(save.level_for_xp(82.9), 1)
        self.assertEqual(save.level_for_xp(83), 2)
        self.assertEqual(save.level_for_xp(2e8), 99)

    def test_display_names(self):
        self.assertEqual(save.display_name("MelvorBase:ThugChiefRing"), "Thug Chief Ring")
        self.assertEqual(save.display_name("MelvorBase:Glowfin"), "Glowfin")
        self.assertEqual(save.display_name("MelvorBase:Copper2HSword"), "Copper 2H Sword")

    def test_names_match_without_spacing_or_punctuation(self):
        self.assertEqual(save.name_key("Bucket of Sand"), save.name_key("BucketofSand"))
        self.assertEqual(save.name_key("Fishing Potion P1-A"), save.name_key("FishingPotionP1A"))
        self.assertEqual(save.name_key("Mithril Boots (u)"), save.name_key("MithrilBootsU"))

    def test_strings_use_a_seven_bit_length(self):
        data = bytes([0x83, 0x01]) + b"a" * 131
        self.assertEqual(len(save.Reader(data).string()), 131)

    def test_dotnet_timestamp(self):
        ticks = 621_355_968_000_000_000 + 10 * 10_000_000
        self.assertEqual(save.dotnet_binary_to_unix(ticks | (1 << 62)), 10.0)  # kind bits ignored

    def test_unknown_version_is_refused(self):
        with self.assertRaises(save.SaveError):
            save.parse(struct.pack("<i", 999) + bytes(64))

    def test_truncated_data_is_an_error(self):
        with self.assertRaises(save.SaveError):
            save.parse(struct.pack("<i", 33) + bytes(10))


def copy_of_save() -> pathlib.Path | None:
    env = os.environ.get("MELVOR_SAVE")
    if env:
        return pathlib.Path(env)
    src = save.find_save()
    if not src:
        return None
    dst = pathlib.Path(tempfile.mkdtemp()) / "copy.sav"
    dst.write_bytes(save.read_shared(src))
    return dst


@unittest.skipUnless(os.environ.get("MELVOR_SAVE") or save.find_save(), "no save file on this machine")
class LiveCopy(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.path = copy_of_save()
        cls.save = save.load(cls.path)

    @classmethod
    def tearDownClass(cls):
        if not os.environ.get("MELVOR_SAVE"):
            shutil.rmtree(cls.path.parent, ignore_errors=True)

    def test_header(self):
        s = self.save
        self.assertIn(s.version, save.KNOWN_VERSIONS)
        self.assertLess(abs(time.time() - s.written), 365 * 86400)
        self.assertGreater(s.total_level, 25)

    def test_levels(self):
        levels = self.save.skill_levels()
        for skill in ("Woodcutting", "Mining", "Fishing", "Thieving", "Hitpoints", "Agility"):
            self.assertIn(skill, levels)
            self.assertTrue(1 <= levels[skill] <= 99)
        self.assertGreaterEqual(len(levels), 20)
        # The header's total level is the sum of the levels (a check of the xp table on real data).
        self.assertLessEqual(abs(sum(levels.values()) - self.save.total_level), len(levels))

    def test_bank(self):
        stacks = self.save.bank()
        self.assertGreater(len(stacks), 10)
        self.assertTrue(all(s.item.startswith(save.NS) for s in stacks))
        self.assertTrue(all(s.quantity >= 0 for s in stacks))
        first = next(s for s in stacks if s.quantity > 0)
        self.assertEqual(self.save.bank_count(save.display_name(first.item)),
                         sum(s.quantity for s in stacks if s.item == first.item))
        self.assertIsNone(self.save.bank_count("No Such Item Anywhere"))

    def test_food_and_hp(self):
        self.assertGreaterEqual(self.save.hp(), 0)
        for activity in ("Thieving", "Combat", "Agility"):
            name, count = self.save.food(activity)
            self.assertGreaterEqual(count, 0)
            if name is None:
                self.assertEqual(count, 0)

    def test_watch_refuses_an_old_save(self):
        w = save.SaveWatch(self.path, max_age=15)
        s = w.get(max_age=1e9)
        self.assertIsNotNone(s)
        self.assertEqual(w.get(max_age=-1), None)

    def test_watch_without_a_file(self):
        w = save.SaveWatch(self.path.parent / "missing.sav")
        self.assertIsNone(w.get())


class FakeSave:
    def __init__(self, written, food, levels):
        self.written, self._food, self._levels = written, food, levels

    def food(self, activity):
        return self._food

    def skill_levels(self):
        return self._levels

    def bank_count(self, name):
        return {"glowfin": 1168}.get(save.name_key(name))


class BotUsesTheSave(unittest.TestCase):
    """The bot's merge rules, on a bare Bot without a game window."""

    def bot(self, fake):
        from bot.main import Bot
        b = Bot.__new__(Bot)
        b.cfg, b.food_changed_at, b.save_cmp, b.save_cmp_logged, b.save_cmp_last = {}, {}, {}, time.time(), {}
        b.saves = type("W", (), {"get": lambda self, max_age=None: fake})()
        b.inventory, b.fire_logs = {}, {}
        return b

    def test_an_empty_slot_is_zero_whatever_the_header_says(self):
        from bot.game import Vitals
        b = self.bot(FakeSave(time.time(), (None, 0), {}))
        v = b.merge_vitals(Vitals(300, 400, 281, 80), "Thieving")
        self.assertEqual((v.hp, v.hp_max, v.food_heal, v.food_count), (300, 400, 281, 0))

    def test_food_equipped_after_the_save_was_written_keeps_the_screen(self):
        from bot.game import Vitals
        b = self.bot(FakeSave(time.time() - 5, ("Glowfin", 0), {}))
        b.food_changed_at["Thieving"] = time.time()
        self.assertEqual(b.merge_vitals(Vitals(300, 400, 281, 1168), "Thieving").food_count, 1168)

    def test_without_a_save_the_screen_is_used(self):
        from bot.game import Vitals
        b = self.bot(None)
        self.assertEqual(b.merge_vitals(Vitals(None, None, None, 7), "Combat").food_count, 7)
        self.assertIsNone(b.save_hp())

    def test_bank_counts_and_levels(self):
        b = self.bot(FakeSave(time.time(), ("Glowfin", 1168), {"Thieving": 66, "Nonsense": 3}))
        self.assertEqual(b.known_count("Glowfin"), 1168)
        self.assertEqual(b.save_levels(), {"Thieving": 66})


if __name__ == "__main__":
    unittest.main()
