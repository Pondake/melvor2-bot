"""Quest steps the bot leaves to the user: the "Action for you" line (`Bot.user_action`)."""
import unittest

from bot.main import Bot, quest_task


def step(quest="Tree Trimming", step="2/3", text="", item=None, have=None, need=None, **extra):
    return {"quest": quest, "step": step, "text": text, "item": item, "have": have, "need": need, **extra}


class FakeGame:
    def __init__(self, q, gives=True):
        self.q, self.gives, self.given = q, gives, 0

    def read_quest(self, hover=False):
        return dict(self.q)

    def give_quest_items(self, q):
        self.given += 1
        return self.gives


def bot(q, made=False):
    b = Bot.__new__(Bot)
    b.g, b.quest, b.user_action, b.events = FakeGame(q), {}, None, []
    b.rotation, b.idx, b.quest_checked = [{"skill": "Woodcutting"}], 0, 0.0
    b.save_state = lambda: None
    b.event = lambda kind, text, **extra: b.events.append((kind, text))
    b.fights, b.makes = [], []
    b.quest_fight = lambda *a: b.fights.append(a)
    b.make_item = lambda item, n: b.makes.append((item, n)) or made
    return b


def warnings(b):
    return [t for k, t in b.events if k == "warn"]


class QuestTask(unittest.TestCase):
    def test_short_tasks(self):
        self.assertEqual(quest_task("Slay 0 / 1 Tainted Treant in Combat"), "slay 1 Tainted Treant")
        self.assertEqual(quest_task("Slay 3 Archery Target with Ranged"), "slay 3 Archery Target")
        self.assertEqual(quest_task("Slay O / 3 Archery Target using Ranged Combat Style"), "slay 3 Archery Target")
        self.assertEqual(quest_task("Talk to the Woodsman"), "talk to the Woodsman")
        self.assertTrue(quest_task(""))


class CheckQuest(unittest.TestCase):
    def test_fight_without_a_style_is_the_users(self):
        b = bot(step(text="Slay 0 / 1 Tainted Treant in Combat"))
        b.check_quest()
        self.assertEqual(b.user_action, "Quest Tree Trimming 2/3: slay 1 Tainted Treant")
        self.assertEqual(b.fights, [])
        self.assertEqual(warnings(b), ["Action for you: Quest Tree Trimming 2/3: slay 1 Tainted Treant"])

    def test_journal_once_also_with_a_slightly_different_read(self):
        b = bot(step(text="Slay 0 / 1 Tainted Treant in Combat"))
        b.check_quest()
        b.g.q["text"] = "Slay 0 / 1 Tainted Treont in Combat"
        b.check_quest()
        b.check_quest()
        self.assertEqual(len(warnings(b)), 1)

    def test_fight_with_a_style_is_the_bots_and_clears_the_action(self):
        b = bot(step(text="Slay 0 / 1 Tainted Treant in Combat"))
        b.check_quest()
        b.g.q = step(step="3/3", text="Slay 0 / 3 Archery Target using Ranged Combat Style")
        b.check_quest()
        self.assertIsNone(b.user_action)
        self.assertEqual(b.fights, [("Tree Trimming", "Archery Target", "Ranged")])

    def test_unknown_item_and_failed_make(self):
        b = bot(step(item=None, have=1, need=5, enough=False))
        b.check_quest()
        self.assertEqual(b.user_action, "Quest Tree Trimming 2/3: give 4 more of an item the bot cannot name yet")
        b.g.q = step(step="3/3", item="Oak Log", have=0, need=10, enough=False)
        b.check_quest()
        self.assertEqual(b.user_action, "Quest Tree Trimming 3/3: get 10 more Oak Log (the bot cannot make it)")

    def test_made_or_given_clears_the_action(self):
        b = bot(step(item="Oak Log", have=0, need=10, enough=False), made=True)
        b.user_action = "Quest Tree Trimming 2/3: something old"
        b.quest = {"quest": "Tree Trimming", "step": "2/3", "item": "Oak Log"}
        b.check_quest()
        self.assertIsNone(b.user_action)
        b.user_action = "x"
        b.g.q = step(item="Oak Log", have=10, need=10, enough=True)
        b.check_quest()
        self.assertIsNone(b.user_action)
        self.assertEqual(b.g.given, 1)

    def test_finished_quest_clears_the_action(self):
        b = bot(step(step="done", claimed=True))
        b.user_action = "Quest Tree Trimming 2/3: slay 1 Tainted Treant"
        b.check_quest()
        self.assertIsNone(b.user_action)


if __name__ == "__main__":
    unittest.main()
