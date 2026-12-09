"""Control window for the bot: status light, live info, settings and log.

Run:  .venv\\Scripts\\pythonw -m bot.gui   (or double-click start_gui.cmd)
UI text is English; code and log messages are English too.
"""
import ctypes
import ctypes.wintypes
import json
import logging
import os
import queue
import re
import sys
import threading
import time
import tkinter as tk
from tkinter import messagebox, ttk
from tkinter.scrolledtext import ScrolledText

from PIL import Image, ImageDraw, ImageFont, ImageTk
import win32api

from . import autostart, install, update
from .game import Game, similar
from .main import (ROOT, STATE_PATH, SUPPORTED_SKILLS, Bot, Controls, Hotkeys, load_config, minutes_range,
                   save_config)
from .paths import FROZEN, use_root
from .version import VERSION
from .window import GameWindow

log = logging.getLogger("bot")

# Colours come from a theme; every colour in this window is one of these tokens. "game" takes the
# game's own palette (measured from its frames: charcoal panels, black section bars, the dark green
# of a selected card, the blue of its progress bars, the gold of a selected category); "light" is
# the original white window.
THEMES = {
    "game": {
        "BG": "#17191a", "SURFACE": "#1e2122", "BORDER": "#353b3e", "TEXT": "#eef0f1", "MUTED": "#9aa1a6",
        "GREEN": "#1d6b21", "GREEN_HOVER": "#237a28", "GREEN_PRESS": "#144217",
        "AMBER": "#d4a017", "RED": "#e2584b", "GREY": "#7d8387", "FOCUS": "#3a8ee0",
        "HOVER": "#272b2d", "PRESS": "#2f3437", "GREEN_SOFT": "#144217", "WARN_TEXT": "#e3b341",
        "TRACK": "#2b3033", "BAR": "#2f8ad6", "TAB_LINE": "#c2a71a", "EDGE_HOVER": "#4a5256",
        "EDGE_DISABLED": "#2a2e30", "ON_GREEN": "#ffffff", "GREEN_DISABLED": "#21342a",
        "GREEN_DISABLED_TEXT": "#7f9486", "DANGER_HOVER": "#3a2423", "DANGER_PRESS": "#4a2927",
        "SOFT_HOVER": "#1b5420", "SOFT_PRESS": "#226428", "ICON_OFF": "#4b5155", "BOX_EDGE": "#5b6266",
        "BOX_OFF_EDGE": "#33393c", "POLE": "#6f777b", "POLE_ON": "#7fc488", "LOG_WARN": "#e3b341",
        "FIELD": "#141617", "SELECT": "#144217", "GOOD_TEXT": "#5cc062", "DARK_TITLE": True,
    },
    "light": {
        "BG": "#f4f4f1", "SURFACE": "#ffffff", "BORDER": "#d3d3cc", "TEXT": "#1d2125", "MUTED": "#61666e",
        "GREEN": "#1e874b", "GREEN_HOVER": "#197a43", "GREEN_PRESS": "#146437",
        "AMBER": "#c88a00", "RED": "#bf3a2b", "GREY": "#9a9fa6", "FOCUS": "#2f6fde",
        "HOVER": "#ecece6", "PRESS": "#e0e0d8", "GREEN_SOFT": "#e6f2ea", "WARN_TEXT": "#8a5a00",
        "TRACK": "#e6e6df", "BAR": "#1e874b", "TAB_LINE": "#1e874b", "EDGE_HOVER": "#b9b9b1",
        "EDGE_DISABLED": "#e2e2dc", "ON_GREEN": "#ffffff", "GREEN_DISABLED": "#b9d3c3",
        "GREEN_DISABLED_TEXT": "#f4f4f1", "DANGER_HOVER": "#fbeae7", "DANGER_PRESS": "#f6dcd8",
        "SOFT_HOVER": "#dbece1", "SOFT_PRESS": "#cfe5d7", "ICON_OFF": "#c4c6c1", "BOX_EDGE": "#a9aca6",
        "BOX_OFF_EDGE": "#d9d9d3", "POLE": "#b9b9b1", "POLE_ON": "#9fd0b1", "LOG_WARN": "#9a6700",
        "FIELD": "#ffffff", "SELECT": "#cfe5d7", "GOOD_TEXT": "#1e874b", "DARK_TITLE": False,
    },
}
THEME_NAMES = {"game": "Game (dark, the game's colours)", "light": "Light"}


def apply_theme(name: str) -> None:
    """Set the colour tokens (module globals) before the window is built."""
    globals().update(THEMES.get(name, THEMES["game"]))
    STATES.update({
        "stopped": (GREY, "Stopped"), "starting": (GREEN, "Starting…"), "running": (GREEN, "Running"),
        "paused": (AMBER, "Paused"), "yielding": (AMBER, "You are playing"),
        "waiting": (RED, "Waiting for the game"), "error": (RED, "Error"),
        "stopping": (GREY, "Stopping after this step…"),
    })


globals().update(THEMES["game"])
FONT = ("Segoe UI", 10)
FONT_SMALL = ("Segoe UI", 9)
FONT_BOLD = ("Segoe UI Semibold", 10)
FONT_TITLE = ("Segoe UI Semibold", 16)
FONT_SECTION = ("Segoe UI Semibold", 11)
FONT_NOW = ("Segoe UI Semibold", 17)

STATES = {  # state -> (light colour, label)
    "stopped": (GREY, "Stopped"),
    "starting": (GREEN, "Starting…"),
    "running": (GREEN, "Running"),
    "paused": (AMBER, "Paused"),
    "yielding": (AMBER, "You are playing"),
    "waiting": (RED, "Waiting for the game"),
    "error": (RED, "Error"),
    "stopping": (GREY, "Stopping after this step…"),
}
PROBLEMS = {  # GameWindowError.code -> explanation
    "not_found": "Melvor Idle 2 not found. The bot starts it through Steam and checks again every 10 s.",
    "minimized": "The game window is minimized. Restore it; behind other windows is fine.",
    "capture_failed": "Could not read the game window. The bot tries again in 10 s and restarts "
                      "the game after 20 min.",
}
LEFT_W = 440  # width of the column with the controls and the status box
PAGE_PAD = (18, 16, 18, 16)  # inside every tab page: the content sat flush against the panel edge
OUTER_PAD = 16
COL_GAP = 16  # between the left column and the panel
KINDS = {  # journal: event kind -> label
    "activity": "Activity", "sold": "Sold", "bought": "Bought", "loot": "Received", "farm": "Farming",
    "open": "Opened", "level": "Level", "smelt": "Smelting", "gear": "Gear", "skip": "Skipped",
    "warn": "Warning", "slayer": "Slayer", "gold": "Gold", "game": "Game", "learn": "Learned",
}
JOURNAL_FILTERS = {  # choice in the journal -> kinds shown (None = all)
    "All": None,
    "Sold, bought and gold": ("sold", "bought", "gold"),
    "Received and opened": ("loot", "open", "farm", "learn"),
    "Activity and levels": ("activity", "level", "smelt", "gear", "slayer", "game"),
    "Skipped and warnings": ("skip", "warn"),
}
NO_TARGET = ("Fishing", "Cooking", "Firemaking", "Thieving", "Combat", "Fletching", "Runecrafting", "Crafting", "Herblore",
             "Hunting", "Smithing")
OWN_RULES = ("Fishing", "Cooking", "Firemaking", "Thieving", "Combat")  # these pick their own target
FIXED_AUTO = ("Firemaking", "Combat")  # of those, the ones without target options in the window
TARGET_HELP = {
    "Fishing": "auto: most xp, food fish while good food runs low. food: always the fish that heals most. "
               "xp: most xp only. Or pick a spot by name.",
    "Thieving": "auto: most xp at your minimum success chance. uniques: the NPC whose unique item you do not "
                "have yet (most xp first), then auto. safest: the highest chance. "
                "min 70%: your own minimum for this step. Or pick an NPC by name (Herbalist).",
    "Cooking": "auto: the best-healing food there is fish for. Or pick a recipe by name (Lobster).",
}
AUTO_TARGET = {  # what such a row shows in its (disabled) target box
    "Fishing": "auto: best spot",
    "Cooking": "auto: best food",
    "Firemaking": "auto: best logs",
    "Thieving": "auto: best NPC",
    "Combat": "auto: Slayer task",
}
KEYWORDS = {  # target words per skill, offered above the names the bot has seen
    "Mining": ["smeltable", "best", "best Ore Vein", "least", "random"],
    "Woodcutting": ["best", "best Tree", "best Bush", "random"],
    "Astrology": ["least", "best", "random"],
    "Agility": ["best"],
    "Hunting": ["best"],
    "Fishing": ["auto", "food", "xp"],
    "Thieving": ["auto", "uniques", "safest", "min 70%", "min 90%"],
    "Cooking": ["auto"],
}
KNOWN_BARS = ["Copper Bar", "Bronze Bar", "Iron Bar", "Silver Bar", "Steel Bar", "Gold Bar"]


def fmt_secs(sec: float | None) -> str:
    if sec is None:
        return "—"
    sec = int(sec)
    h, rest = divmod(sec, 3600)
    m, s = divmod(rest, 60)
    return f"{h}:{m:02d}:{s:02d}" if h else f"{m}:{s:02d}"


class QueueLogHandler(logging.Handler):
    def __init__(self, q: queue.Queue):
        super().__init__()
        self.q = q

    def emit(self, record: logging.LogRecord) -> None:
        try:
            self.q.put_nowait((record.levelno, self.format(record)))
        except Exception:
            self.handleError(record)


def setup_logging(q: queue.Queue) -> None:
    (ROOT / "logs").mkdir(exist_ok=True)
    fmt = logging.Formatter("%(asctime)s %(levelname)-7s %(message)s", datefmt="%H:%M:%S")
    file_handler = logging.FileHandler(ROOT / "logs" / "bot.log", encoding="utf-8")
    queue_handler = QueueLogHandler(q)
    for h in (file_handler, queue_handler):
        h.setFormatter(fmt)
        log.addHandler(h)
    log.setLevel(logging.INFO)


# --- clickable widgets: pointer cursor, "no" cursor when disabled --------------------

def button(parent, text: str, command, style: str = "TButton", **kw) -> ttk.Button:
    return ttk.Button(parent, text=text, command=command, style=style, cursor="hand2", **kw)


class FactTable(ttk.Frame):
    """A small table in the status card. `cget("text")` says whether it has rows, for `_sync_facts`."""

    def __init__(self, parent):
        super().__init__(parent, style="Panel.TFrame")
        self._text = ""

    def cget(self, key):
        return self._text if key == "text" else super().cget(key)

    def set_rows(self, head: list[str], rows: list[list[tuple[str, str]]], note: str = "") -> None:
        """`rows`: per row a list of (text, colour); the first column is left-aligned, the rest right."""
        key = (tuple(head), tuple(tuple(r) for r in rows), note)
        if key == getattr(self, "_key", None):
            return  # same content: no flicker from rebuilding every poll
        self._key = key
        self._text = "x" if rows else ""
        # The cells are kept and only their text changes: a ttk widget costs about 1.5 ms to make under
        # Tk 9, and the farm table's countdown note changes every second (it rebuilt ~25 labels a second).
        cells = self.__dict__.setdefault("_cells", {})
        want = {(0, c): (h, None) for c, h in enumerate(head)}
        for r, row in enumerate(rows, 1):
            for c, (text, colour) in enumerate(row):
                want[(r, c)] = (text, colour)
        for pos, w in cells.items():
            if pos not in want:
                w.grid_remove()
        for (r, c), (text, colour) in want.items():
            w = cells.get((r, c))
            if w is None:
                w = cells[(r, c)] = ttk.Label(self, style="CardNote.TLabel" if r == 0 else "Value.TLabel")
            w.configure(text=text, **({"foreground": colour} if colour else {}))
            w.grid(row=r, column=c, sticky="w" if c == 0 else "e", padx=(0 if c == 0 else 10, 0), pady=0 if r == 0 else 1)
        note_w = self.__dict__.get("_note")
        if note:
            if note_w is None:
                note_w = self._note = ttk.Label(self, style="CardNote.TLabel")
            note_w.configure(text=note)
            note_w.grid(row=len(rows) + 1, column=0, columnspan=max(len(head), 1), sticky="w", pady=(2, 0))
        elif note_w is not None:
            note_w.grid_remove()
        self.columnconfigure(0, weight=1)


class Tip:
    """A small tooltip that names what an icon button does (after a short hover, or on focus)."""

    def __init__(self, widget, text):
        self.widget, self.text, self.top, self.job = widget, text, None, None
        widget.bind("<Enter>", self._soon, add="+")
        widget.bind("<Leave>", self.hide, add="+")
        widget.bind("<FocusIn>", self.show, add="+")
        widget.bind("<FocusOut>", self.hide, add="+")
        widget.bind("<ButtonPress>", self.hide, add="+")

    def _soon(self, _e=None) -> None:
        self.job = self.widget.after(450, self.show)

    def show(self, _e=None) -> None:
        self.hide()
        w = self.widget
        if not (self.text() if callable(self.text) else self.text):
            return  # nothing to say (e.g. a rotation row without a note)
        self.top = tk.Toplevel(w)
        self.top.wm_overrideredirect(True)
        self.top.configure(background=BORDER)
        tk.Label(self.top, text=self.text() if callable(self.text) else self.text, background=SURFACE,
                 foreground=TEXT, font=FONT_SMALL, padx=8, pady=4).pack(padx=1, pady=1)
        self.top.wm_geometry(f"+{w.winfo_rootx() + w.winfo_width() + 8}+{w.winfo_rooty() + 4}")

    def hide(self, _e=None) -> None:
        if self.job:
            self.widget.after_cancel(self.job)
            self.job = None
        if self.top:
            self.top.destroy()
            self.top = None


def set_enabled(widget, enabled: bool, readonly: bool = False) -> None:
    if enabled:
        widget.state(["!disabled"] + (["readonly"] if readonly else []))
    else:
        widget.state(["disabled"])
    if not isinstance(widget, (ttk.Entry, ttk.Spinbox)) or isinstance(widget, ttk.Combobox):
        widget.configure(cursor="hand2" if enabled else "no")


class ScrollFrame(ttk.Frame):
    """Vertically scrollable area; put content in `.inner`."""

    def __init__(self, parent):
        super().__init__(parent)
        self.canvas = tk.Canvas(self, background=BG, highlightthickness=0, borderwidth=0)
        self.bar = ttk.Scrollbar(self, orient="vertical", command=self.canvas.yview, cursor="hand2")
        self.inner = ttk.Frame(self.canvas)
        self._win = self.canvas.create_window(0, 0, window=self.inner, anchor="nw")
        self.canvas.configure(yscrollcommand=self.bar.set)
        self.canvas.grid(row=0, column=0, sticky="nsew")
        self.bar.grid(row=0, column=1, sticky="ns", padx=(6, 0))
        self.columnconfigure(0, weight=1)
        self.rowconfigure(0, weight=1)
        self.inner.bind("<Configure>", self._sync)
        self.canvas.bind("<Configure>", self._fit)

    def _fit(self, event) -> None:
        self.canvas.itemconfigure(self._win, width=event.width)
        self._sync()

    def _sync(self, _event=None) -> None:
        self.canvas.configure(scrollregion=self.canvas.bbox("all"))
        if self.inner.winfo_reqheight() > self.canvas.winfo_height() + 2:
            self.bar.grid()
        else:  # everything fits: no bar, and the view back at the top
            self.bar.grid_remove()
            self.canvas.yview_moveto(0)

    def contains(self, widget) -> bool:
        return str(widget).startswith(str(self))

    def wheel(self, event) -> None:
        if self.inner.winfo_height() > self.canvas.winfo_height():
            self.canvas.yview_scroll(int(-event.delta / 120), "units")


class App:
    def __init__(self, root: tk.Tk):
        self.root = root
        self.logq: queue.Queue = queue.Queue()
        setup_logging(self.logq)
        self.ctl = Controls()
        Hotkeys(self.ctl).start()
        self.bot: Bot | None = None
        self.thread: threading.Thread | None = None
        self.cfg = load_config()
        self.updated_from = ""  # set by main() after a self-update; noted in the journal at start
        self.pending_update: tuple[str, object, bool] | None = None  # (version, exe, restart the bot)
        self.updater = update.Updater(lambda: self.cfg)
        self.updater.start()
        self.dry_run = tk.BooleanVar(value=False)
        self.saved_note_until = 0.0
        self.scrolls: list[ScrollFrame] = []
        try:  # the journal of earlier runs, shown until the bot is started
            saved = json.loads(STATE_PATH.read_text(encoding="utf-8"))
            self.saved_events, self.saved_action = saved.get("events", []), saved.get("user_action")
        except (OSError, ValueError):
            self.saved_events, self.saved_action = [], None

        self._style()
        self._build()
        self._load_settings(self.cfg)
        root.protocol("WM_DELETE_WINDOW", self.on_close)
        self.poll()

    # --- look ------------------------------------------------------------------------

    def _style(self) -> None:
        self.root.configure(background=BG)
        s = ttk.Style(self.root)
        s.theme_use("clam")
        s.configure(".", background=BG, foreground=TEXT, font=FONT, bordercolor=BORDER,
                    focuscolor=FOCUS, troughcolor=BG, lightcolor=SURFACE, darkcolor=BORDER)
        s.configure("Card.TFrame", background=SURFACE, relief="solid", borderwidth=1)
        s.configure("Card.TLabel", background=SURFACE)
        s.configure("Key.TLabel", background=SURFACE, foreground=MUTED)
        s.configure("CardNote.TLabel", background=SURFACE, foreground=MUTED, font=FONT_SMALL)
        s.configure("Value.TLabel", background=SURFACE, font=FONT_BOLD)
        s.configure("Group.TLabel", background=SURFACE, foreground=TEXT, font=FONT_SECTION)
        s.configure("ActionHead.TLabel", background=SURFACE, foreground=WARN_TEXT, font=FONT_SECTION)
        s.configure("Muted.TLabel", foreground=MUTED, font=FONT_SMALL)
        s.configure("Title.TLabel", font=FONT_TITLE)
        s.configure("Section.TLabel", font=FONT_SECTION)
        s.configure("Panel.TFrame", background=SURFACE)
        s.configure("Now.TLabel", background=SURFACE, font=FONT_NOW)
        s.configure("TSeparator", background=BORDER)
        s.configure("Now.Horizontal.TProgressbar", troughcolor=TRACK, background=BAR, bordercolor=TRACK,
                    lightcolor=BAR, darkcolor=BAR, thickness=10)

        # Buttons: always a visible border or fill (no ghost buttons), hover + focus ring.
        s.configure("TButton", padding=(14, 8), background=SURFACE, bordercolor=BORDER,
                    lightcolor=SURFACE, darkcolor=SURFACE, focusthickness=2, focuscolor=FOCUS)
        s.map("TButton",
              background=[("disabled", BG), ("pressed", PRESS), ("active", HOVER)],
              lightcolor=[("disabled", BG), ("pressed", PRESS), ("active", HOVER)],
              darkcolor=[("disabled", BG), ("pressed", PRESS), ("active", HOVER)],
              foreground=[("disabled", GREY)],
              bordercolor=[("disabled", EDGE_DISABLED), ("focus", FOCUS), ("active", EDGE_HOVER)])
        s.configure("Big.TButton", padding=(18, 11), font=FONT_BOLD)
        s.configure("Primary.TButton", padding=(18, 11), font=FONT_BOLD, background=GREEN,
                    foreground=ON_GREEN, bordercolor=GREEN, lightcolor=GREEN, darkcolor=GREEN)
        s.map("Primary.TButton",
              background=[("disabled", GREEN_DISABLED), ("pressed", GREEN_PRESS), ("active", GREEN_HOVER)],
              lightcolor=[("disabled", GREEN_DISABLED), ("pressed", GREEN_PRESS), ("active", GREEN_HOVER)],
              darkcolor=[("disabled", GREEN_DISABLED), ("pressed", GREEN_PRESS), ("active", GREEN_HOVER)],
              foreground=[("disabled", GREEN_DISABLED_TEXT)],
              bordercolor=[("disabled", GREEN_DISABLED), ("focus", FOCUS)])
        s.configure("Danger.TButton", padding=(18, 11), font=FONT_BOLD, foreground=RED, bordercolor=RED)
        s.map("Danger.TButton",
              background=[("disabled", BG), ("pressed", DANGER_PRESS), ("active", DANGER_HOVER)],
              lightcolor=[("disabled", BG), ("pressed", DANGER_PRESS), ("active", DANGER_HOVER)],
              darkcolor=[("disabled", BG), ("pressed", DANGER_PRESS), ("active", DANGER_HOVER)],
              foreground=[("disabled", GREY)],
              bordercolor=[("disabled", EDGE_DISABLED), ("focus", FOCUS)])
        s.configure("Small.TButton", padding=(10, 5))
        s.configure("Mode.TButton", padding=(6, 5), font=FONT_BOLD)
        s.configure("Dragged.TFrame", background=HOVER)
        s.configure("Icon.TButton", padding=(9, 8))
        s.configure("Rail.TButton", padding=(7, 7))
        s.configure("RailOn.TButton", padding=(7, 7), background=GREEN_SOFT, bordercolor=GREEN,
                    lightcolor=GREEN_SOFT, darkcolor=GREEN_SOFT)
        s.map("RailOn.TButton",
              background=[("pressed", SOFT_PRESS), ("active", SOFT_HOVER)],
              lightcolor=[("pressed", SOFT_PRESS), ("active", SOFT_HOVER)],
              darkcolor=[("pressed", SOFT_PRESS), ("active", SOFT_HOVER)],
              bordercolor=[("focus", FOCUS)])

        self._images = self._draw_images()  # kept on self: Tk drops an image nobody refers to
        img = self._images
        s.element_create("Check.box", "image", img["box"],
                         ("disabled", "selected", img["box_on_off"]), ("disabled", img["box_off"]),
                         ("selected", img["box_on"]), ("active", img["box_hover"]), sticky="w")
        s.layout("TCheckbutton", [("Checkbutton.padding", {"sticky": "nswe", "children": [
            ("Check.box", {"side": "left", "sticky": ""}),
            ("Checkbutton.focus", {"side": "left", "sticky": "w", "children": [
                ("Checkbutton.label", {"sticky": "nswe"})]})]})])
        s.configure("TCheckbutton", background=BG, focuscolor=FOCUS, padding=(0, 3))
        s.map("TCheckbutton", background=[("active", BG)], foreground=[("disabled", GREY)])
        s.configure("Card.TCheckbutton", background=SURFACE)
        s.map("Card.TCheckbutton", background=[("active", SURFACE)])
        # Tabs: flat, the selected one carries a green line. Same font for every state, so the
        # row never shifts when another tab is picked.
        s.element_create("Flat.tab", "image", img["tab"], ("selected", img["tab_on"]), ("active", img["tab_hover"]),
                         border=(2, 2, 2, 4), sticky="nswe")
        s.layout("TNotebook.Tab", [("Flat.tab", {"sticky": "nswe", "children": [
            ("Notebook.padding", {"side": "top", "sticky": "nswe", "children": [
                ("Notebook.focus", {"side": "top", "sticky": "nswe", "children": [
                    ("Notebook.label", {"side": "top", "sticky": ""})]})]})]})])
        s.configure("TNotebook", background=BG, borderwidth=0, tabmargins=(0, 0, 0, 0))
        s.configure("TNotebook.Tab", padding=(13, 9, 13, 10), background=BG, foreground=MUTED, focuscolor=FOCUS,
                    font=FONT_BOLD)
        s.map("TNotebook.Tab", foreground=[("selected", TEXT), ("active", TEXT)], expand=[("selected", (0, 0, 0, 0))])
        # The settings tabs sit inside a page: a little less air per tab, or the row got squeezed
        # and the last letter of each label was cut ("Genera").
        s.layout("Sub.TNotebook.Tab", s.layout("TNotebook.Tab"))
        s.configure("Sub.TNotebook", background=BG, borderwidth=0, tabmargins=(0, 0, 0, 0))
        s.configure("Sub.TNotebook.Tab", padding=(10, 8, 10, 9), background=BG, foreground=MUTED,
                    focuscolor=FOCUS, font=FONT_BOLD)
        s.map("Sub.TNotebook.Tab", foreground=[("selected", TEXT), ("active", TEXT)],
              expand=[("selected", (0, 0, 0, 0))])
        field = dict(fieldbackground=FIELD, foreground=TEXT, insertcolor=TEXT, arrowcolor=TEXT,
                     selectbackground=SELECT, selectforeground=TEXT, background=SURFACE)
        s.configure("TCombobox", padding=4, arrowsize=14, **field)
        s.map("TCombobox", fieldbackground=[("readonly", FIELD), ("disabled", BG)], background=[("active", HOVER)],
              foreground=[("disabled", GREY), ("readonly", TEXT)],
              bordercolor=[("focus", FOCUS), ("active", EDGE_HOVER)])
        s.configure("TSpinbox", padding=4, arrowsize=12, **field)
        s.map("TSpinbox", bordercolor=[("focus", FOCUS)], background=[("active", HOVER)],
              fieldbackground=[("disabled", BG)], foreground=[("disabled", GREY)])
        s.configure("TEntry", padding=4, **{k: v for k, v in field.items() if k != "arrowcolor"})
        s.map("TEntry", bordercolor=[("focus", FOCUS)], fieldbackground=[("disabled", BG)],
              foreground=[("disabled", GREY)])
        for orient in ("Vertical", "Horizontal"):
            s.configure(f"{orient}.TScrollbar", background=SURFACE, troughcolor=BG, bordercolor=BORDER,
                        arrowcolor=MUTED, lightcolor=SURFACE, darkcolor=SURFACE)
            s.map(f"{orient}.TScrollbar", background=[("active", HOVER), ("pressed", PRESS)])
        # The Combobox list is a plain Tk listbox: colour it through the option database.
        self.root.option_add("*TCombobox*Listbox.background", SURFACE)
        self.root.option_add("*TCombobox*Listbox.foreground", TEXT)
        self.root.option_add("*TCombobox*Listbox.selectBackground", SELECT)
        self.root.option_add("*TCombobox*Listbox.selectForeground", TEXT)
        s.configure("Treeview", background=SURFACE, fieldbackground=SURFACE, foreground=TEXT, rowheight=28,
                    borderwidth=0)
        s.map("Treeview", background=[("selected", SELECT)], foreground=[("selected", TEXT)])
        s.configure("Treeview.Heading", font=FONT_BOLD, background=SURFACE, foreground=MUTED, relief="flat",
                    padding=(6, 6))
        s.map("Treeview.Heading", background=[("active", SURFACE)])

    @staticmethod
    def _draw_images() -> dict[str, ImageTk.PhotoImage]:
        """Checkbox and tab pictures in the window's own colours, drawn large and scaled down."""
        def box(fill: str, edge: str, tick: str | None) -> ImageTk.PhotoImage:
            size, k = 18, 4
            im = Image.new("RGBA", ((size + 8) * k, size * k), (0, 0, 0, 0))  # 8 px of air before the label
            d = ImageDraw.Draw(im)
            d.rounded_rectangle((k, k, (size - 1) * k, (size - 1) * k), radius=4 * k, fill=fill, outline=edge, width=int(1.5 * k))
            if tick:
                d.line([(4.6 * k, 9.4 * k), (7.9 * k, 12.6 * k), (13.6 * k, 5.8 * k)], fill=tick, width=int(2.2 * k), joint="curve")
            return ImageTk.PhotoImage(im.resize((size + 8, size), Image.LANCZOS))

        def tab(fill: str, line: str, thick: int) -> ImageTk.PhotoImage:
            im = Image.new("RGB", (12, 40), fill)
            ImageDraw.Draw(im).rectangle((0, 40 - thick, 12, 40), fill=line)
            return ImageTk.PhotoImage(im)

        def arrow(up: bool, colour: str) -> ImageTk.PhotoImage:
            k = 4
            im = Image.new("RGBA", (14 * k, 14 * k), (0, 0, 0, 0))
            tip, base = (4.5, 9.5) if up else (9.5, 4.5)
            ImageDraw.Draw(im).line([(3 * k, base * k), (7 * k, tip * k), (11 * k, base * k)], fill=colour,
                                    width=int(1.8 * k), joint="curve")
            return ImageTk.PhotoImage(im.resize((14, 14), Image.LANCZOS))

        def panel(open_: bool) -> ImageTk.PhotoImage:
            """A window with a side panel and a chevron: towards the panel to fold it, away to open it."""
            k, n = 4, 22
            im = Image.new("RGBA", (n * k, n * k), (0, 0, 0, 0))
            d = ImageDraw.Draw(im)
            w = int(1.8 * k)
            d.rounded_rectangle((2 * k, 3 * k, 20 * k, 19 * k), radius=3 * k, outline=TEXT, width=w)
            d.line([(14 * k, 3 * k), (14 * k, 19 * k)], fill=TEXT, width=w)
            apex, arms = (6.5 * k, 10 * k) if open_ else (10 * k, 6.5 * k)  # open: points left, fold: right
            d.line([(arms, 7.5 * k), (apex, 11 * k), (arms, 14.5 * k)], fill=TEXT, width=w, joint="curve")
            return ImageTk.PhotoImage(im.resize((n, n), Image.LANCZOS))

        def magnet(colour: str) -> ImageTk.PhotoImage:
            """A horseshoe magnet: an arch with two light pole ends."""
            k, n = 4, 22
            im = Image.new("RGBA", (n * k, n * k), (0, 0, 0, 0))
            d = ImageDraw.Draw(im)
            band = 5 * k
            d.arc((3 * k, 2 * k, 19 * k, 18 * k), start=180, end=360, fill=colour, width=band)
            d.rectangle((3 * k, 10 * k, 3 * k + band, 15 * k), fill=colour)
            d.rectangle((19 * k - band, 10 * k, 19 * k, 15 * k), fill=colour)
            pole = POLE if colour == TEXT else POLE_ON
            d.rectangle((3 * k, 15.5 * k, 3 * k + band, 20 * k), fill=pole)
            d.rectangle((19 * k - band, 15.5 * k, 19 * k, 20 * k), fill=pole)
            return ImageTk.PhotoImage(im.resize((n, n), Image.LANCZOS))

        def grip() -> ImageTk.PhotoImage:
            """Six dots: the handle that says "drag me"."""
            k = 4
            im = Image.new("RGBA", (12 * k, 18 * k), (0, 0, 0, 0))
            d = ImageDraw.Draw(im)
            for cx in (4, 8):
                for cy in (4, 9, 14):
                    d.ellipse(((cx - 1.4) * k, (cy - 1.4) * k, (cx + 1.4) * k, (cy + 1.4) * k), fill=MUTED)
            return ImageTk.PhotoImage(im.resize((12, 18), Image.LANCZOS))

        return {
            "grip": grip(),
            "fold": panel(False), "unfold": panel(True), "magnet": magnet(TEXT), "magnet_on": magnet(GREEN),
            "up": arrow(True, TEXT), "up_off": arrow(True, ICON_OFF),
            "down": arrow(False, TEXT), "down_off": arrow(False, ICON_OFF),
            "box": box(SURFACE, BOX_EDGE, None), "box_hover": box(SURFACE, GREEN, None),
            "box_on": box(GREEN, GREEN, ON_GREEN), "box_off": box(BG, BOX_OFF_EDGE, None),
            "box_on_off": box(GREEN_DISABLED, GREEN_DISABLED, ON_GREEN),
            "tab": tab(BG, BORDER, 1), "tab_hover": tab(HOVER, EDGE_HOVER, 1), "tab_on": tab(BG, TAB_LINE, 3),
        }

    def _icon(self) -> None:
        """Own window and taskbar icon instead of the Tk feather / Python logo."""
        self._icon_image = ImageTk.PhotoImage(autostart.icon_image(64))
        self.root.iconphoto(True, self._icon_image)
        if DARK_TITLE:  # a dark title bar to go with the dark window (Windows 10 20H1 and later)
            try:
                self.root.update_idletasks()
                on = ctypes.c_int(1)
                ctypes.windll.dwmapi.DwmSetWindowAttribute(int(self.root.wm_frame(), 16), 20, ctypes.byref(on),
                                                           ctypes.sizeof(on))
            except (OSError, ValueError, tk.TclError):
                pass

    # --- layout ----------------------------------------------------------------------

    def _build(self) -> None:
        root = self.root
        root.title("Melvor Bot")
        self._icon()
        root.minsize(1280, 780)  # narrower than this and the settings tabs and fields would fall off the right edge
        width = min(1340, root.winfo_screenwidth() - 80)
        height = min(900, root.winfo_screenheight() - 120)
        root.geometry(f"{width}x{height}")

        outer = ttk.Frame(root, padding=OUTER_PAD)
        outer.pack(fill="both", expand=True)
        outer.columnconfigure(1, weight=1)
        outer.rowconfigure(0, weight=1)
        self.outer = outer
        # Left: what is going on and the controls. Right: everything to read or set, at full height.
        left = ttk.Frame(outer, width=LEFT_W)
        left.grid(row=0, column=0, sticky="ns")
        left.pack_propagate(False)
        self.left = left
        right = ttk.Frame(outer)
        right.grid(row=0, column=1, sticky="nsew", padx=(COL_GAP, 0))
        self.right = right

        # Status header: light + state + one-line detail.
        head = ttk.Frame(left)
        head.pack(fill="x")
        self.light = tk.Canvas(head, width=22, height=22, highlightthickness=0, background=BG)
        self.light_dot = self.light.create_oval(2, 2, 20, 20, fill=GREY, outline="")
        self.light.grid(row=0, column=0, rowspan=2, padx=(0, 12), sticky="n", pady=(6, 0))
        self.state_label = ttk.Label(head, text="Stopped", style="Title.TLabel")
        self.state_label.grid(row=0, column=1, sticky="w")
        self.detail_label = ttk.Label(head, text="Press Start.", style="Muted.TLabel", wraplength=LEFT_W - 50,
                                      justify="left")
        self.detail_label.grid(row=1, column=1, sticky="w")
        head.columnconfigure(1, weight=1)
        tools = ttk.Frame(head)  # window toggles, top right: fold the panel, dock to the game
        tools.grid(row=0, column=2, rowspan=2, sticky="ne", padx=(8, 0))

        # Controls.
        bar = ttk.Frame(left)
        bar.pack(fill="x", pady=(14, 4))
        self.btn_start = button(bar, "Start", self.start, "Primary.TButton")
        self.btn_pause = button(bar, "Pause", self.pause, "Big.TButton")
        self.btn_stop = button(bar, "Stop", self.stop, "Danger.TButton")
        for i, b in enumerate((self.btn_start, self.btn_pause, self.btn_stop)):
            b.grid(row=0, column=i, sticky="ew", padx=(0 if i == 0 else 8, 0))
            bar.columnconfigure(i, weight=1, uniform="btn")
        self.chk_dry = ttk.Checkbutton(left, text="Dry run: look and navigate, start no actions",
                                       variable=self.dry_run, cursor="hand2")
        self.chk_dry.pack(anchor="w", pady=(6, 0))
        ttk.Label(left, text="Hotkeys: Ctrl+Alt+P pause, Ctrl+Alt+Q stop", style="Muted.TLabel").pack(
            anchor="w", pady=(2, 10))

        # Window toggles in the header: fold the right panel away, and dock the window left of the
        # game at its height (a magnet).
        gui = self.cfg.get("gui", {})
        self.v_folded = tk.BooleanVar(value=bool(gui.get("folded", False)))
        self.v_docked = tk.BooleanVar(value=bool(gui.get("docked", False)))
        self.btn_dock = ttk.Button(tools, image=self._images["magnet"], command=self.toggle_dock_button,
                                   style="Rail.TButton", cursor="hand2")
        self.btn_dock.pack(side="right")
        self.btn_fold = ttk.Button(tools, image=self._images["fold"], command=self.toggle_fold,
                                   style="Rail.TButton", cursor="hand2")
        self.btn_fold.pack(side="right", padx=(0, 6))
        Tip(self.btn_fold, lambda: "Show the panel" if self.v_folded.get() else "Hide the panel")
        Tip(self.btn_dock, lambda: "Docked left of the game (click to release)" if self.v_docked.get()
            else "Dock left of the game, as tall as the game")
        self._show_dock_state()
        self._dock_last = None
        self._unfolded_width = width

        self._build_status(left)

        self.tabs = ttk.Notebook(right)
        self.tabs.pack(fill="both", expand=True)
        self._hand_on_tabs(self.tabs)
        self._build_journal()
        self._build_shop()
        self._build_overview()
        self._build_settings()
        self._build_log()
        if self.v_folded.get():
            self._apply_fold()
        if self.v_docked.get():
            self.root.after(500, self._dock)

    # --- window: fold and dock ------------------------------------------------------------

    def _remember_window(self) -> None:
        self.cfg = {**self.cfg, "gui": {**self.cfg.get("gui", {}), "folded": self.v_folded.get(),
                                        "docked": self.v_docked.get()}}
        try:
            save_config(self.cfg)
        except OSError as e:
            log.warning("could not save the window settings: %s", e)

    def _apply_fold(self) -> None:
        """Show or hide the right panel; the window narrows to the left column and widens back."""
        root = self.root
        folded = self.v_folded.get()
        narrow = LEFT_W + 2 * OUTER_PAD
        if folded:
            if self.right.winfo_ismapped():
                self._unfolded_width = max(root.winfo_width(), 1280)
            self.right.grid_remove()
            root.minsize(narrow, 600)
            root.geometry(f"{narrow}x{root.winfo_height()}")
        else:
            self.right.grid()
            root.minsize(1280, 600 if self.v_docked.get() else 780)
            root.geometry(f"{self._unfolded_width}x{root.winfo_height()}")
        self.btn_fold.configure(image=self._images["unfold" if folded else "fold"])
        # Folded, the left column gets the recent journal lines under the status, down to the bottom.
        if folded:
            self.recent_box.pack(fill="both", expand=True, pady=(12, 0))
            self._recent_key = None
        else:
            self.recent_box.pack_forget()
        self._dock_last = None  # the width changed: place the window again

    def toggle_fold(self) -> None:
        self.v_folded.set(not self.v_folded.get())
        self._apply_fold()
        self._remember_window()

    def _show_dock_state(self) -> None:
        on = self.v_docked.get()
        self.btn_dock.configure(image=self._images["magnet_on" if on else "magnet"],
                                style="RailOn.TButton" if on else "Rail.TButton")

    def toggle_dock_button(self) -> None:
        self.v_docked.set(not self.v_docked.get())
        self._show_dock_state()
        self.toggle_dock()

    def toggle_dock(self) -> None:
        self._dock_last = None
        if not self.v_docked.get() and not self.v_folded.get():
            self.root.minsize(1280, 780)
        self._remember_window()
        if self.v_docked.get():
            self._dock()

    @staticmethod
    def _frame_rect(hwnd: int) -> tuple[int, int, int, int] | None:
        """The visible frame of a window (left, top, right, bottom), without the invisible resize border."""
        rect = ctypes.wintypes.RECT()
        try:
            if ctypes.windll.dwmapi.DwmGetWindowAttribute(hwnd, 9, ctypes.byref(rect), ctypes.sizeof(rect)) == 0:
                return rect.left, rect.top, rect.right, rect.bottom
        except OSError:
            pass
        r = ctypes.wintypes.RECT()
        if ctypes.windll.user32.GetWindowRect(hwnd, ctypes.byref(r)):
            return r.left, r.top, r.right, r.bottom
        return None

    def _dock(self) -> None:
        """Magnet: keep the window as tall as the game and against its left edge. Follows the game
        when it moves or resizes; stays put while the game is minimized or gone."""
        if getattr(self, "_dock_job", None):
            self.root.after_cancel(self._dock_job)  # one loop only, also after toggling twice
            self._dock_job = None
        if not self.v_docked.get():
            return
        try:
            user32 = ctypes.windll.user32
            game = user32.FindWindowW(None, "Melvor2")
            if game and not user32.IsIconic(game) and self.root.state() != "iconic":
                g = self._frame_rect(game)
                me = int(self.root.wm_frame(), 16)
                # Docked, the two windows act as one: the one brought to the front pulls the other up
                # right behind it, and the focus stays where the user clicked.
                front = user32.GetForegroundWindow()
                if front != getattr(self, "_front_last", None):
                    self._front_last = front
                    flags = 0x0001 | 0x0002 | 0x0010  # no size, no move, no activate
                    if front == game:
                        user32.SetWindowPos(me, game, 0, 0, 0, 0, flags)
                    elif front == me:
                        user32.SetWindowPos(game, me, 0, 0, 0, 0, flags)
                mine = self._frame_rect(me)
                if g and mine and (g, mine) != self._dock_last:
                    # Tk sizes the client area; the frame adds a title bar and borders around it.
                    extra_h = (mine[3] - mine[1]) - self.root.winfo_height()
                    width = mine[2] - mine[0]
                    height = max(g[3] - g[1] - extra_h, 400)
                    # Tk places the outer window, which includes the invisible resize border.
                    outer = ctypes.wintypes.RECT()
                    ctypes.windll.user32.GetWindowRect(me, ctypes.byref(outer))
                    pad_left, pad_top = mine[0] - outer.left, mine[1] - outer.top
                    # Stay on the game's monitor. Without room left of the game, slide the game right
                    # (as far as needed and its monitor allows); the bot works in client coordinates.
                    work = win32api.GetMonitorInfo(win32api.MonitorFromWindow(game, 2))["Work"]
                    short = work[0] - (g[0] - width)
                    if short > 0:
                        room = work[2] - g[2]
                        shift = min(short, max(room, 0))
                        if shift > 0:
                            gr = ctypes.wintypes.RECT()
                            ctypes.windll.user32.GetWindowRect(game, ctypes.byref(gr))
                            ctypes.windll.user32.SetWindowPos(game, 0, gr.left + shift, gr.top, 0, 0,
                                                              0x0001 | 0x0004 | 0x0010)  # no size, z-order, activate
                            g = self._frame_rect(game) or g
                    x = max(g[0] - width, work[0]) - pad_left
                    y = g[1] - pad_top
                    self.root.minsize(self.root.minsize()[0], min(600, height))
                    self.root.geometry(f"{self.root.winfo_width()}x{height}+{x}+{y}")
                    self.root.update_idletasks()
                    self._dock_last = (self._frame_rect(game), self._frame_rect(me))
        except (OSError, tk.TclError) as e:
            log.debug("dock: %s", e)
        self._dock_job = self.root.after(250, self._dock)

    def _hand_on_tabs(self, book: ttk.Notebook) -> None:
        """Pointer cursor over the tabs of `book` (a notebook has no cursor option per tab)."""
        def move(event) -> None:
            try:
                over = book.identify(event.x, event.y) != "" and book.index(f"@{event.x},{event.y}") is not None
            except tk.TclError:
                over = False
            book.configure(cursor="hand2" if over else "")

        book.bind("<Motion>", move)
        book.bind("<Leave>", lambda e: book.configure(cursor=""))



    def _wheel(self, event) -> None:
        for area in self.scrolls:
            if area.contains(event.widget):
                area.wheel(event)
                return

    def _card(self, parent) -> ttk.Frame:
        card = ttk.Frame(parent, style="Card.TFrame", padding=14)
        card.pack(fill="x", pady=(0, 10))
        return card

    def _build_status(self, parent) -> None:
        """The card that says what is going on right now. Always visible, under the controls. The
        state's colour lives in the light at the top; the card itself stays quiet."""
        box = ttk.Frame(parent, style="Card.TFrame", padding=(18, 14))
        box.pack(fill="x")
        self.status_box = box
        wrap = LEFT_W - 46

        top = ttk.Frame(box, style="Panel.TFrame")
        top.pack(fill="x")
        head = ttk.Frame(top, style="Panel.TFrame")
        head.pack(fill="x")
        ttk.Label(head, text="Now doing", style="Key.TLabel").pack(side="left", anchor="s")
        self.btn_skip = button(head, "Next activity", self.skip, "Small.TButton")
        self.btn_skip.pack(side="right")
        # Shown only while plots wait for seeds: the crop picker needs the real mouse, so this lends it
        # to the bot for one farm visit (about half a minute; keep your hands off the mouse meanwhile).
        self.btn_crops = button(head, "Choose crops", self.choose_crops, "Small.TButton")
        Tip(self.btn_crops, "Plots wait for seeds. The bot borrows your mouse for about half a minute "
                            "to pick crops that do have seeds: do not touch the mouse meanwhile.")
        self.crops_shown = False
        self.now_label = ttk.Label(top, text="Not started yet", style="Now.TLabel", wraplength=wrap, justify="left")
        self.now_label.pack(anchor="w", pady=(2, 8))
        self.progress = ttk.Progressbar(top, style="Now.Horizontal.TProgressbar", maximum=1000, mode="determinate")
        self.progress.pack(fill="x")
        self.next_label = ttk.Label(top, text="", style="Card.TLabel", wraplength=wrap, justify="left")
        self.next_label.pack(anchor="w", pady=(8, 0))
        self.last_line = ttk.Label(top, text="", style="Key.TLabel", wraplength=wrap, justify="left")
        self.last_line.pack(anchor="w", pady=(2, 0))

        # A quest step the bot leaves to the user ("slay 1 Tainted Treant"): an amber bar and its own
        # heading, shown only while the bot has one (`Bot.user_action`, `_sync_action`).
        self.action_box = ttk.Frame(box, style="Panel.TFrame")
        tk.Frame(self.action_box, background=AMBER, width=3).pack(side="left", fill="y", padx=(0, 10))
        inner = ttk.Frame(self.action_box, style="Panel.TFrame")
        inner.pack(side="left", fill="x", expand=True)
        ttk.Label(inner, text="Action for you", style="ActionHead.TLabel").pack(anchor="w")
        self.action_label = ttk.Label(inner, text="", style="Value.TLabel", wraplength=wrap - 14, justify="left")
        self.action_label.pack(anchor="w", pady=(2, 0))
        self.action_shown = False

        # Facts in three small groups; a row without a value is left out, and so is an empty group.
        facts = ttk.Frame(box, style="Panel.TFrame")
        facts.pack(fill="x", pady=(6, 0))
        self.facts_frame = facts
        self.info, self.fact_rows, self.fact_groups = {}, {}, []
        groups = [("Activity", [("activity", "Rotation"), ("health", "HP"), ("equipped", "Food equipped"),
                           ("slayer", "Slayer task"), ("smelt", "Smelting"), ("farm", "Farming")]),
                  ("Stock", [("gold", "Gold"), ("bank", "Bank"), ("food", "Food"), ("cooking", "Cooking"),
                             ("fire", "Firemaking")]),
                  ("Upkeep", [("ranch", "Ranching"), ("gear", "Gear")])]
        r = 0
        for title, rows in groups:
            header = ttk.Label(facts, text=title, style="Group.TLabel")
            header.grid(row=r, column=0, columnspan=2, sticky="w", pady=(10, 2))
            keys = []
            r += 1
            for key, label in rows:
                name = ttk.Label(facts, text=label, style="Key.TLabel")
                name.grid(row=r, column=0, sticky="nw", pady=1, padx=(0, 12))
                if key in ("ranch", "farm"):  # tables, not running text: the full width, under their label
                    r += 1
                    val = FactTable(facts)
                    val.grid(row=r, column=0, columnspan=2, sticky="new", pady=(2, 6))
                else:
                    val = ttk.Label(facts, text="", style="Value.TLabel", wraplength=wrap - 116, justify="left")
                    val.grid(row=r, column=1, sticky="nw", pady=1)
                self.info[key], self.fact_rows[key] = val, (name, val)
                keys.append(key)
                r += 1
            self.fact_groups.append((header, keys))
        facts.columnconfigure(0, minsize=104)
        facts.columnconfigure(1, weight=1)

        # Folded only: the latest journal lines fill the column below the card.
        self.recent_box = ttk.Frame(parent, style="Card.TFrame", padding=1)
        self.recent = tk.Text(self.recent_box, wrap="word", font=FONT_SMALL, relief="flat", borderwidth=0,
                              highlightthickness=0, background=SURFACE, foreground=TEXT, state="disabled",
                              selectbackground=SELECT, selectforeground=TEXT, insertbackground=TEXT,
                              cursor="arrow", padx=14, pady=10, spacing1=2, spacing3=2, tabs=(46,))
        self.recent.tag_configure("row", lmargin2=46)
        self.recent.tag_configure("time", foreground=MUTED)
        self.recent.tag_configure("head", font=FONT_BOLD, foreground=MUTED, spacing3=6)
        self.recent.tag_configure("good", foreground=GOOD_TEXT)
        self.recent.tag_configure("warn", foreground=WARN_TEXT)
        self.recent.tag_configure("quiet", foreground=MUTED)
        self.recent.pack(fill="both", expand=True)
        self._recent_key = None

    @staticmethod
    def _known_name(b, skill: str, detail: str) -> str:
        """The status bar's detail, matched to a name the bot knows ("NorrnalTree" -> "Normal Tree")."""
        names = list((b.cards or {}).get(skill, [])) + list((b.known_targets or {}).get(skill, []))
        names += [n for n, (sk, _c) in (getattr(b, "recipe_index", {}) or {}).get("items", {}).items() if sk == skill]
        squeezed = detail.replace(" ", "").lower()
        best = max(names, key=lambda n: similar(n.replace(" ", "").lower(), squeezed), default=None)
        if best and similar(best.replace(" ", "").lower(), squeezed) >= 0.8:
            return best
        return detail

    def _sync_action(self, text: str | None) -> None:
        """Show or hide the "Action for you" block; widgets are only touched when something changed."""
        text = (text or "").strip()
        if text and str(self.action_label.cget("text")) != text:
            self.action_label.configure(text=text)
        if bool(text) != self.action_shown:
            self.action_shown = bool(text)
            if text:
                self.action_box.pack(fill="x", pady=(12, 0), before=self.facts_frame)
            else:
                self.action_box.pack_forget()

    def _sync_facts(self) -> None:
        """Hide fact rows without a value, and a group header whose rows are all hidden."""
        # Only rows whose visibility changes are touched: a grid call on every poll re-laid out the column.
        was = self.__dict__.setdefault("_fact_shown", {})

        def show(widgets, on: bool) -> None:
            if was.get(widgets[0]) == on:
                return
            was[widgets[0]] = on
            for w in widgets:
                w.grid() if on else w.grid_remove()

        for header, keys in self.fact_groups:
            shown = 0
            for key in keys:
                name, val = self.fact_rows[key]
                on = str(val.cget("text")).strip() not in ("", "—")
                show((name, val), on)
                shown += on
            show((header,), bool(shown))

    def _render_recent(self) -> None:
        """The newest journal lines, for the folded window."""
        if not self.v_folded.get():
            return
        events = self.bot.events if self.bot else self.saved_events
        key = (len(events), events[-1]["t"] if events else 0)
        if key == self._recent_key:
            return
        self._recent_key = key
        self.recent.configure(state="normal")
        self.recent.delete("1.0", "end")
        self.recent.insert("end", "Recently\n", ("head",))
        for e in list(reversed(events))[:60]:
            colour = ("good" if e["kind"] in ("sold", "bought", "loot", "level", "gold") else
                      "warn" if e["kind"] == "warn" else "quiet" if e["kind"] == "skip" else "")
            self.recent.insert("end", time.strftime("%H:%M", time.localtime(e["t"])), ("row", "time"))
            self.recent.insert("end", "\t" + e["text"] + "\n", ("row",) + ((colour,) if colour else ()))
        self.recent.configure(state="disabled")

    def _build_journal(self) -> None:
        """What the bot did, sold, bought and received, newest first."""
        tab = ttk.Frame(self.tabs, padding=PAGE_PAD)
        self.tabs.add(tab, text="Journal")
        top = ttk.Frame(tab)
        top.pack(fill="x")
        ttk.Label(top, text="What the bot did", style="Section.TLabel").pack(side="left")
        self.v_journal = tk.StringVar(value="All")
        pick = ttk.Combobox(top, textvariable=self.v_journal, values=list(JOURNAL_FILTERS), state="readonly",
                            width=24, cursor="hand2")
        pick.pack(side="right")
        pick.bind("<<ComboboxSelected>>", lambda e: self._render_journal())
        ttk.Label(top, text="Show", style="Muted.TLabel").pack(side="right", padx=(0, 8))
        self.journal_sum = ttk.Label(tab, text="", style="Muted.TLabel", justify="left")
        self.journal_sum.pack(anchor="w", pady=(6, 14))
        box = ttk.Frame(tab, style="Card.TFrame", padding=1)
        box.pack(fill="both", expand=True)
        # A text widget instead of a table: long lines wrap under their own text, and only the
        # kind of a line carries colour.
        self.journal = tk.Text(box, wrap="word", font=FONT, relief="flat", borderwidth=0, highlightthickness=0,
                               background=SURFACE, foreground=TEXT, state="disabled", cursor="arrow",
                               selectbackground=SELECT, selectforeground=TEXT, insertbackground=TEXT,
                               padx=16, pady=10, spacing1=4, spacing3=4, tabs=(62, 176))
        self.journal.tag_configure("row", lmargin2=176)
        self.journal.tag_configure("time", foreground=MUTED)
        self.journal.tag_configure("kind", font=FONT_BOLD)
        self.journal.tag_configure("good", foreground=GOOD_TEXT)
        self.journal.tag_configure("warn", foreground=WARN_TEXT)
        self.journal.tag_configure("quiet", foreground=MUTED)
        self.journal.tag_configure("day", font=FONT_BOLD, foreground=MUTED, spacing1=12, spacing3=6)
        bar = ttk.Scrollbar(box, orient="vertical", command=self.journal.yview, cursor="hand2")
        self.journal.configure(yscrollcommand=bar.set)
        bar.pack(side="right", fill="y")
        self.journal.pack(fill="both", expand=True)
        self._journal_key = None

    def _render_journal(self) -> None:
        events = self.bot.events if self.bot else self.saved_events
        key = (len(events), events[-1]["t"] if events else 0, self.v_journal.get(), time.strftime("%d"))
        if key == self._journal_key:
            return
        self._journal_key = key
        kinds = JOURNAL_FILTERS.get(self.v_journal.get())
        days = {time.strftime("%d-%m"): "Today", time.strftime("%d-%m", time.localtime(time.time() - 86400)): "Yesterday"}
        view = self.journal.yview()[0]
        self.journal.configure(state="normal")
        self.journal.delete("1.0", "end")
        shown_day = None
        for e in reversed(events):
            if kinds and e["kind"] not in kinds:
                continue
            when = time.localtime(e["t"])
            day = time.strftime("%d-%m", when)
            if day != shown_day:
                shown_day = day
                self.journal.insert("end", days.get(day, day) + "\n", ("day",))
            colour = ("good" if e["kind"] in ("sold", "bought", "loot", "level", "gold") else
                      "warn" if e["kind"] == "warn" else "quiet" if e["kind"] == "skip" else "")
            self.journal.insert("end", time.strftime("%H:%M", when), ("row", "time"))
            self.journal.insert("end", "\t" + KINDS.get(e["kind"], e["kind"]), ("row", "kind") + ((colour,) if colour else ()))
            self.journal.insert("end", "\t" + e["text"] + "\n", ("row", "quiet") if colour == "quiet" else ("row",))
        self.journal.configure(state="disabled")
        if view > 0:  # the reader had scrolled down: stay there
            self.journal.yview_moveto(view)
        recent = [e for e in events if e["t"] >= time.time() - 86400]
        sold = sum(e.get("gp", 0) for e in recent if e["kind"] == "sold")
        bought = [e for e in recent if e["kind"] == "bought"]
        levels = sum(1 for e in recent if e["kind"] == "level")
        parts = [f"sold for {sold:,} GP",
                 f"{len(bought)} bought for {sum(e.get('gp', 0) for e in bought):,} GP",
                 f"{levels} levels gained"]
        self.journal_sum.configure(text="Last 24 hours: " + ", ".join(parts) if events else
                                   "Nothing yet. Once the bot runs, what it does, sells, buys and receives shows up here.")

    def _build_overview(self) -> None:
        tab = ttk.Frame(self.tabs, padding=PAGE_PAD)
        self.tabs.add(tab, text="Ores")
        ttk.Label(tab, text="Ores for bars (last read)", style="Section.TLabel").pack(anchor="w", pady=(4, 6))
        box = ttk.Frame(tab, style="Card.TFrame", padding=1)
        box.pack(fill="both", expand=True)
        self.ore_tree = ttk.Treeview(box, columns=("bar", "ore", "rule"), show="headings", height=4, selectmode="none")
        for col, text, width in (("bar", "Bar", 170), ("ore", "Ore in bank", 120), ("rule", "Smelt from", 120)):
            self.ore_tree.heading(col, text=text, anchor="w")
            self.ore_tree.column(col, width=width, anchor="w")
        self.ore_tree.tag_configure("ready", foreground=GOOD_TEXT)
        self.ore_tree.pack(fill="both", expand=True)

    def _build_shop(self) -> None:
        tab = ttk.Frame(self.tabs, padding=PAGE_PAD)
        self.tabs.add(tab, text="Shop")
        ttk.Label(tab, text="Upgrades in the Shop", style="Section.TLabel").pack(anchor="w", pady=(4, 2))
        ttk.Label(tab, text="Green is within reach. Set what the bot buys itself under Settings, in Bank and buying.",
                  style="Muted.TLabel").pack(anchor="w", pady=(0, 6))
        box = ttk.Frame(tab, style="Card.TFrame", padding=1)
        box.pack(fill="both", expand=True)
        self.shop_tree = ttk.Treeview(box, columns=("cat", "name", "need"), show="headings", height=8, selectmode="none")
        for col, text, width in (("cat", "Category", 110), ("name", "Upgrade", 190), ("need", "Still missing (estimate)", 330)):
            self.shop_tree.heading(col, text=text, anchor="w")
            self.shop_tree.column(col, width=width, anchor="w")
        self.shop_tree.tag_configure("ready", foreground=GOOD_TEXT)
        bar = ttk.Scrollbar(box, orient="vertical", command=self.shop_tree.yview, cursor="hand2")
        self.shop_tree.configure(yscrollcommand=bar.set)
        bar.pack(side="right", fill="y")
        self.shop_tree.pack(fill="both", expand=True)

    def _build_settings(self) -> None:
        outer = ttk.Frame(self.tabs, padding=PAGE_PAD)
        self.tabs.add(outer, text="Settings")
        foot = ttk.Frame(outer)
        foot.pack(fill="x", side="bottom", pady=(8, 0))
        button(foot, "Save", self.save_settings, "Primary.TButton").pack(side="left")
        button(foot, "Reset", lambda: self._load_settings(load_config()), "Big.TButton").pack(side="left", padx=(8, 0))
        self.saved_label = ttk.Label(foot, text="", style="Muted.TLabel")
        self.saved_label.pack(side="left", padx=(12, 0))
        # One sub-tab per subject, so a page fits without scrolling on a normal window.
        self.set_tabs = ttk.Notebook(outer, style="Sub.TNotebook")
        self.set_tabs.pack(fill="both", expand=True)
        self._hand_on_tabs(self.set_tabs)
        # Wheel scrolls the page; it must not silently change spinbox/combobox values.
        for cls in ("TSpinbox", "TCombobox"):
            self.root.unbind_class(cls, "<MouseWheel>")
        self.root.bind_all("<MouseWheel>", self._wheel)

        def page(title: str) -> ttk.Frame:
            area = ScrollFrame(self.set_tabs)
            self.scrolls.append(area)
            self.set_tabs.add(area, text=title)
            area.inner.configure(padding=(2, 12, 2, 4))
            return area.inner

        def group(parent, title: str, note: str = "") -> ttk.Frame:
            ttk.Label(parent, text=title, style="Section.TLabel").pack(anchor="w", pady=(2, 2 if note else 4))
            if note:
                ttk.Label(parent, text=note, style="Muted.TLabel", wraplength=700, justify="left").pack(anchor="w", pady=(0, 4))
            card = self._card(parent)
            card.columnconfigure(0, minsize=400)
            return card

        def spin(card, row: int, label: str, var, lo: int, hi: int, inc: int = 1) -> None:
            ttk.Label(card, text=label, style="Card.TLabel").grid(row=row, column=0, sticky="w", pady=3, padx=(0, 12))
            ttk.Spinbox(card, from_=lo, to=hi, increment=inc, textvariable=var, width=9).grid(
                row=row, column=1, sticky="w", pady=3)

        def text(card, row: int, label: str, var, width: int = 30) -> None:
            ttk.Label(card, text=label, style="Card.TLabel").grid(row=row, column=0, sticky="w", pady=3, padx=(0, 12))
            ttk.Entry(card, textvariable=var, width=width).grid(row=row, column=1, sticky="w", pady=3)

        def check(card, row: int, label: str, var) -> None:
            ttk.Checkbutton(card, text=label, variable=var, cursor="hand2", style="Card.TCheckbutton").grid(
                row=row, column=0, columnspan=2, sticky="w", pady=3)

        def note(card, row: int, label: str) -> None:
            ttk.Label(card, text=label, style="CardNote.TLabel", wraplength=660, justify="left").grid(
                row=row, column=0, columnspan=2, sticky="w", pady=(0, 6), padx=(24, 0))

        # --- Rotation ---
        tab = page("Rotation")
        ttk.Label(tab, text="Rotation", style="Section.TLabel").pack(anchor="w", pady=(2, 2))
        ttk.Label(tab, text="Untick to skip a step. Target: 'best' = highest unlocked, 'best Tree' or 'best Bush' per "
                            "kind, 'least' = least explored, 'random', 'smeltable' (Mining: the ore for a bar Smithing can make, least in stock first), a name, or 'level 5' (Fletching etc.: train "
                            "until that level); type to search what the bot has seen. 'for' runs a random time between the two "
                            "numbers (0 = stay); 'until' runs until the bank holds that many of the target.",
                  style="Muted.TLabel", wraplength=700, justify="left").pack(anchor="w", pady=(0, 8))
        tpl = ttk.Frame(tab)
        tpl.pack(fill="x", pady=(0, 10))
        ttk.Label(tpl, text="Template").pack(side="left", padx=(0, 8))
        self.v_template = tk.StringVar(value=self.cfg.get("rotation_template", ""))
        self.template_pick = ttk.Combobox(tpl, textvariable=self.v_template, width=26, cursor="xterm")
        self.template_pick.pack(side="left")
        self.template_pick.bind("<<ComboboxSelected>>", lambda e: self._load_template())
        button(tpl, "Load", self._load_template, "Small.TButton").pack(side="left", padx=(8, 0))
        button(tpl, "Save as template", self._save_template, "Small.TButton").pack(side="left", padx=(6, 0))
        button(tpl, "Duplicate", self._duplicate_template, "Small.TButton").pack(side="left", padx=(6, 0))
        button(tpl, "Delete", self._delete_template, "Small.TButton").pack(side="left", padx=(6, 0))
        Tip(self.template_pick, "Pick a saved rotation, or type a new name and press Save as template")
        self._refresh_templates()
        self.rot_frame = ttk.Frame(tab)
        self.rot_frame.pack(fill="x")
        button(tab, "+ Activity", self._add_rotation, "Small.TButton").pack(anchor="w", pady=(6, 10))

        # --- General ---
        tab = page("General")
        gen = group(tab, "General")
        self.v_tick = tk.StringVar()
        self.v_reselect = tk.StringVar()
        self.v_start_current = tk.BooleanVar(value=True)
        self.v_restore = tk.BooleanVar(value=True)
        self.v_yield = tk.BooleanVar(value=True)
        self.v_yield_secs = tk.StringVar()
        spin(gen, 0, "Look every (seconds)", self.v_tick, 2, 60)
        spin(gen, 1, "Look for new unlocks every (min)", self.v_reselect, 1, 240)
        check(gen, 2, "On a first start, begin with what the game is already doing if it is in the rotation", self.v_start_current)
        note(gen, 3, "After a restart the bot carries on at the step it was at, with the time that was left.")
        check(gen, 4, "Put a minimized game window back, behind your other windows", self.v_restore)
        note(gen, 5, "A minimized window cannot be read. During a fight the bot always puts it back.")
        self.v_blur_secs = tk.StringVar()
        check(gen, 6, "Stand back while I use the game myself (during a fight the bot keeps eating)", self.v_yield)
        spin(gen, 7, "In the game: carry on after this many seconds without a click or key", self.v_yield_secs, 3, 600)
        spin(gen, 8, "After I switch to another window: carry on after (seconds)", self.v_blur_secs, 0, 120)
        self.v_scale = tk.BooleanVar(value=True)
        self.v_min_turn = tk.StringVar()
        check(gen, 9, "Spend a bit more time on low skills and a bit less on high ones", self.v_scale)
        note(gen, 10, "Turns of a low skill last up to 1.6 times as long, those of a high skill down to 0.6 times, "
                      "compared with the middle level of the rotation.")
        spin(gen, 11, "Shortest turn (min)", self.v_min_turn, 1, 60)
        self.v_real = tk.BooleanVar(value=True)
        self.v_real_idle = tk.StringVar()
        check(gen, 12, "Use the real mouse while I am away", self.v_real)
        note(gen, 13, "Only when the PC has had no input for a while, the screen is not locked and nothing is "
                      "playing sound. Needed for menus that ignore the bot's normal clicks (crop choice).")
        spin(gen, 14, "Away for at least (min)", self.v_real_idle, 1, 120)
        self.v_autostart = tk.BooleanVar(value=False)
        check(gen, 15, "Start the bot when I sign in to Windows", self.v_autostart)
        note(gen, 16, "A shortcut in your Startup folder. The bot then starts the game through Steam and loads "
                      "your character when there is only one.")
        self.v_self_update = tk.BooleanVar(value=True)
        check(gen, 17, "Update automatically from GitHub releases", self.v_self_update)
        ttk.Label(gen, text="Colours", style="Card.TLabel").grid(row=20, column=0, sticky="w", pady=(10, 3), padx=(0, 12))
        self.v_theme = tk.StringVar(value=THEME_NAMES.get(self.cfg.get("gui", {}).get("theme", "game"), THEME_NAMES["game"]))
        theme_pick = ttk.Combobox(gen, textvariable=self.v_theme, values=list(THEME_NAMES.values()), state="readonly",
                                  width=30, cursor="hand2")
        theme_pick.grid(row=20, column=1, sticky="w", pady=(10, 3))
        theme_pick.bind("<<ComboboxSelected>>", lambda e: self._pick_theme())
        self.theme_note = ttk.Label(gen, text="", style="CardNote.TLabel", wraplength=660, justify="left")
        self.theme_note.grid(row=21, column=0, columnspan=2, sticky="w", pady=(0, 6), padx=(24, 0))
        self.update_note = ttk.Label(gen, text="", style="CardNote.TLabel", wraplength=660, justify="left")
        self.update_note.grid(row=18, column=0, columnspan=2, sticky="w", pady=(0, 6), padx=(24, 0))
        self.btn_update = button(gen, "Check for updates", self.update_button, "Small.TButton")
        self.btn_update.grid(row=19, column=0, sticky="w", pady=(0, 6), padx=(24, 0))

        # --- Fishing and cooking ---
        tab = page("Fishing and cooking")
        fish = group(tab, "Fishing")
        self.v_auto_spot = tk.BooleanVar(value=True)
        self.v_use_bait = tk.BooleanVar(value=False)
        self.v_bait_spot = tk.StringVar()
        self.v_variety = tk.StringVar()
        self.v_backlog = tk.StringVar()
        check(fish, 0, "Choose the spot automatically", self.v_auto_spot)
        note(fish, 1, "Mostly the highest xp, less often where all rares are already collected.")
        check(fish, 2, "Watch the bait", self.v_use_bait)
        note(fish, 3, "If the chosen bait runs out, first fish bait boxes at the spot below.")
        text(fish, 4, "Fish bait boxes at spot", self.v_bait_spot, 20)
        spin(fish, 5, "Variety: chance of another spot (%)", self.v_variety, 0, 100, 5)
        spin(fish, 6, "Fish Cooking cannot cook yet: enough from (pieces)", self.v_backlog, 0, 100000, 50)
        cook = group(tab, "Cooking and Firemaking")
        self.v_min_raw = tk.StringVar()
        self.v_fire_keep = tk.StringVar()
        spin(cook, 0, "Cooking: cook a recipe from this much raw", self.v_min_raw, 1, 1000)
        spin(cook, 1, "Firemaking: keep of each log type (pieces)", self.v_fire_keep, 0, 100000, 50)

        # --- Combat and thieving ---
        tab = page("Combat and thieving")
        fight = group(tab, "Combat", "Slayer task: fight the monster of the current task and move on when a new "
                                     "task comes. Fixed monster: always the area and monster below, which are also "
                                     "the fallback when no task can be read.")
        self.v_area = tk.StringVar()
        self.v_monster = tk.StringVar()
        self.v_stance = tk.StringVar()
        self.v_mode = tk.StringVar()
        self.v_fight_food = tk.StringVar()
        self.v_fight_eat = tk.StringVar()
        text(fight, 0, "Area", self.v_area, 26)
        text(fight, 1, "Monster", self.v_monster, 26)
        ttk.Label(fight, text="Stance (balance = train the lowest of Attack, Strength, Defence; keep = leave it)",
                  style="Card.TLabel").grid(
            row=2, column=0, sticky="w", pady=3, padx=(0, 12))
        ttk.Combobox(fight, textvariable=self.v_stance, width=12, cursor="hand2", state="readonly",
                     values=["balance", "keep", "Stab", "Slash", "Block", "Crush"]).grid(row=2, column=1, sticky="w", pady=3)
        spin(fight, 3, "Only with at least this much food equipped", self.v_fight_food, 1, 1000)
        spin(fight, 4, "Eat when HP below (%)", self.v_fight_eat, 10, 95)
        ttk.Label(fight, text="What to fight", style="Card.TLabel").grid(row=5, column=0, sticky="w", pady=3, padx=(0, 12))
        ttk.Combobox(fight, textvariable=self.v_mode, width=16, cursor="hand2", state="readonly",
                     values=["Slayer task", "Fixed monster"]).grid(row=5, column=1, sticky="w", pady=3)
        note(fight, 6, "During a fight the bot stays on the Combat page: farm, bank and smelting checks wait. It eats "
                       "earlier against a monster that hits hard and runs when HP stays under a quarter after eating.")
        self.v_armour = tk.BooleanVar(value=True)
        check(fight, 7, "Keep the best normal armour set on", self.v_armour)
        note(fight, 8, "When Defence reaches a new tier, and every 6 hours: put on the best normal set (Stone, Copper, "
                       "Iron ...), smith a missing piece once, and sell older normal sets. Armour with bonuses from "
                       "other sources is never sold.")
        thief = group(tab, "Thieving")
        self.v_min_food = tk.StringVar()
        self.v_eat_below = tk.StringVar()
        self.v_min_success = tk.StringVar()
        spin(thief, 0, "Only with at least this much food equipped", self.v_min_food, 1, 1000)
        spin(thief, 1, "Eat when HP below (%)", self.v_eat_below, 10, 95)
        spin(thief, 2, "Pick a target with success chance from (%)", self.v_min_success, 30, 100)
        self.v_stall_share = tk.StringVar()
        self.v_stall_minutes = tk.StringVar()
        self.v_stall_success = tk.StringVar()
        spin(thief, 3, "Time on stalls, for their loot (%)", self.v_stall_share, 0, 100, 5)
        spin(thief, 4, "Minutes per stall turn", self.v_stall_minutes, 5, 120, 5)
        spin(thief, 5, "Stalls with success chance from (%)", self.v_stall_success, 10, 100, 5)
        note(thief, 6, "Stalls give less xp than the best NPC but have loot of their own. The bot takes turns on "
                       "them, the stall visited longest ago first. 0% leaves stalls alone.")

        # --- Bank and buying ---
        tab = page("Bank and buying")
        bank = group(tab, "Bank")
        self.v_bank_free = tk.StringVar()
        self.v_block_free = tk.StringVar()
        self.v_open_names = tk.StringVar()
        self.v_open_every = tk.StringVar()
        self.v_gear = tk.BooleanVar(value=True)
        spin(bank, 0, "Warn at this many free bank slots or fewer", self.v_bank_free, 0, 50)
        spin(bank, 1, "Fetch nothing new at this many free slots or fewer", self.v_block_free, 0, 50)
        text(bank, 2, "Open in the bank (names, comma separated)", self.v_open_names)
        spin(bank, 3, "Open every (min)", self.v_open_every, 5, 1440, 15)
        check(bank, 4, "Equip skill gear with a boost automatically", self.v_gear)
        note(bank, 5, "Only Toolbelt items from the bank, and only in an empty slot of that skill.")
        buy = group(tab, "Buying in the Shop")
        self.v_buy_bank = tk.BooleanVar(value=True)
        self.v_buy_upgrades = tk.BooleanVar(value=True)
        self.v_keep_gold = tk.StringVar()
        check(buy, 0, "Buy bank space automatically once level and gold allow", self.v_buy_bank)
        check(buy, 1, "Buy other upgrades automatically (after bank space, cheapest first)", self.v_buy_upgrades)
        spin(buy, 2, "Always keep at least this much gold", self.v_keep_gold, 0, 10000000, 1000)

        # --- Selling ---
        tab = page("Selling")
        sell = group(tab, "Selling")
        self.v_sell = tk.BooleanVar(value=True)
        self.v_keep_logs = tk.StringVar()
        self.v_keep_ores = tk.StringVar()
        self.v_keep_bars = tk.StringVar()
        self.v_keep_food = tk.StringVar()
        self.v_sell_gap = tk.StringVar()
        self.v_dupes = tk.StringVar()
        check(sell, 0, "Sell surplus when only gold is missing for an upgrade", self.v_sell)
        note(sell, 1, "Only your own logs, ores, bars and cheap food. The best food, what you carry and loot stay "
                      "put. At most one selling round per Shop check.")
        spin(sell, 2, "Keep of each log type", self.v_keep_logs, 0, 1000000, 50)
        spin(sell, 3, "Keep of each ore", self.v_keep_ores, 0, 1000000, 50)
        spin(sell, 4, "Keep of each bar", self.v_keep_bars, 0, 1000000, 50)
        spin(sell, 5, "Keep of each food", self.v_keep_food, 0, 1000000, 50)
        spin(sell, 6, "Sell only for a shortfall of up to (gold)", self.v_sell_gap, 0, 1000000, 1000)
        text(sell, 7, "Duplicate loot where 1 is enough (names, comma separated)", self.v_dupes)
        note(sell, 8, "One piece stays: the one you wear, or else one in the bank. The rest is sold about once an "
                      "hour. Exact item names.")

        # --- Smelting and farming ---
        tab = page("Smelting and farming")
        smelt = group(tab, "Smelting", "Smelt a bar as soon as there is this much ore.")
        self.v_smelt_every = tk.StringVar()
        spin(smelt, 0, "Check smelting every (min)", self.v_smelt_every, 1, 240)
        self.rule_frame = ttk.Frame(tab)
        self.rule_frame.pack(fill="x")
        button(tab, "+ Rule", self._add_rule, "Small.TButton").pack(anchor="w", pady=(6, 12))
        farm = group(tab, "Farming")
        self.v_farm = tk.BooleanVar(value=True)
        self.v_farm_every = tk.StringVar()
        check(farm, 0, "Harvest, replant and water; skip plots without seeds", self.v_farm)
        spin(farm, 1, "Also look every (min), for watering and plot prices", self.v_farm_every, 1, 480)
        note(farm, 2, "Harvesting starts as soon as the red ! shows at Farming in the sidebar.")

        self.rot_rows: list[dict] = []
        self.rule_rows: list[dict] = []

    def _build_log(self) -> None:
        tab = ttk.Frame(self.tabs, padding=PAGE_PAD)
        self.tabs.add(tab, text="Technical log")
        self.log_text = ScrolledText(tab, height=10, wrap="word", font=("Consolas", 9), relief="flat",
                                     borderwidth=0, highlightthickness=1, highlightbackground=BORDER,
                                     highlightcolor=BORDER, background=SURFACE, foreground=TEXT,
                                     selectbackground=SELECT, selectforeground=TEXT, insertbackground=TEXT,
                                     state="disabled", padx=10, pady=8)
        self.log_text.vbar.configure(background=SURFACE, troughcolor=BG, activebackground=HOVER,
                                     highlightthickness=0, borderwidth=0)
        self.log_text.pack(fill="both", expand=True)
        self.log_text.tag_configure("warn", foreground=LOG_WARN)
        self.log_text.tag_configure("err", foreground=RED)
        foot = ttk.Frame(tab)
        foot.pack(fill="x", pady=(8, 0))
        button(foot, "Open log file", self.open_log, "Small.TButton").pack(side="left")
        button(foot, "Clear window", self.clear_log, "Small.TButton").pack(side="left", padx=(8, 0))

    # --- settings rows ---------------------------------------------------------------

    def _load_settings(self, cfg: dict) -> None:
        self.v_tick.set(cfg.get("tick_seconds", 5))
        self.v_autostart.set(autostart.enabled())
        self.v_reselect.set(cfg.get("reselect_minutes", 10))
        self.v_smelt_every.set(cfg.get("smelting", {}).get("check_minutes", 10))
        self.v_bank_free.set(cfg.get("bank_warn_free", 2))
        self.v_start_current.set(cfg.get("start_with_current", True))
        self.v_restore.set(cfg.get("restore_window", True))
        self.v_yield.set(cfg.get("yield_to_user", True))
        self.v_yield_secs.set(cfg.get("yield_seconds", 20))
        self.v_blur_secs.set(cfg.get("yield_after_leaving", 3))
        self.v_scale.set(cfg.get("level_scaling", True))
        self.v_min_turn.set(cfg.get("min_turn_minutes", 8))
        self.v_real.set(cfg.get("real_mouse", {}).get("enabled", True))
        self.v_self_update.set(cfg.get("self_update", {}).get("enabled", True))
        self.v_real_idle.set(cfg.get("real_mouse", {}).get("idle_minutes", 10))
        fcfg = cfg.get("fishing", {})
        self.v_auto_spot.set(fcfg.get("auto_spot", True))
        self.v_use_bait.set(fcfg.get("use_bait", False))
        self.v_bait_spot.set(fcfg.get("bait_spot", "Dock Waters"))
        self.v_variety.set(int(round(fcfg.get("variety", 0.25) * 100)))
        self.v_backlog.set(fcfg.get("backlog_limit", 200))
        self.v_farm.set(cfg.get("farming", {}).get("enabled", True))
        self.v_farm_every.set(cfg.get("farming", {}).get("check_minutes", 60))
        ccfg = cfg.get("combat", {})
        self.v_area.set(ccfg.get("area", "Corrupted Farmlands"))
        self.v_monster.set(ccfg.get("monster", "Evil Plant"))
        self.v_stance.set("keep" if ccfg.get("stance", "keep") in ("auto", "keep") else ccfg["stance"])
        self.v_mode.set("Fixed monster" if ccfg.get("mode", "slayer") == "fixed" else "Slayer task")
        self.v_armour.set(cfg.get("armour", {}).get("enabled", True))
        self.v_fight_food.set(ccfg.get("min_food", 20))
        self.v_fight_eat.set(ccfg.get("eat_below", 50))
        sell = cfg.get("sell", {})
        self.v_sell.set(sell.get("enabled", True))
        self.v_keep_logs.set(sell.get("keep_logs", 200))
        self.v_keep_ores.set(sell.get("keep_ores", 200))
        self.v_keep_bars.set(sell.get("keep_bars", 100))
        self.v_keep_food.set(sell.get("keep_food", 100))
        self.v_sell_gap.set(sell.get("max_gap", 20000))
        self.v_dupes.set(", ".join(sell.get("duplicates", [])))
        self.v_buy_bank.set(cfg.get("shop", {}).get("buy_bank", True))
        self.v_buy_upgrades.set(cfg.get("shop", {}).get("buy_upgrades", True))
        self.v_keep_gold.set(cfg.get("shop", {}).get("keep_gold", 0))
        self.v_gear.set(cfg.get("gear", {}).get("equip", True))
        self.v_block_free.set(cfg.get("bank", {}).get("block_free", 2))
        self.v_fire_keep.set(cfg.get("firemaking", {}).get("keep", 200))
        self.v_open_names.set(", ".join(cfg.get("open_items", {}).get("names", [])))
        self.v_open_every.set(cfg.get("open_items", {}).get("every_minutes", 60))
        self.v_min_raw.set(cfg.get("cooking", {}).get("min_raw", 10))
        self.v_min_food.set(cfg.get("thieving", {}).get("min_food", 20))
        self.v_eat_below.set(cfg.get("thieving", {}).get("eat_below", 60))
        self.v_min_success.set(cfg.get("thieving", {}).get("min_success", 50))
        self.v_stall_share.set(round(100 * cfg.get("thieving", {}).get("stall_share", 0.3)))
        self.v_stall_minutes.set(cfg.get("thieving", {}).get("stall_minutes", 15))
        self.v_stall_success.set(cfg.get("thieving", {}).get("stall_min_success", 40))
        self.rot_rows = [self._row_from(a) for a in cfg.get("rotation", [])]
        self.rule_rows = [{"bar": tk.StringVar(value=r["bar"]), "min_ore": tk.StringVar(value=r["min_ore"]),
                           "until": tk.StringVar(value=r.get("until", 0))}
                          for r in cfg.get("smelting", {}).get("rules", [])]
        self._render_rotation()
        self._render_rules()

    @staticmethod
    def _row_from(a: dict) -> dict:
        lo, hi = minutes_range(a)
        return {"skill": tk.StringVar(value=a["skill"]),
                "target": tk.StringVar(value=a.get("target", "" if a["skill"] in NO_TARGET else "best")),
                "lo": tk.StringVar(value=int(lo) if not a.get("until") else 20),
                "hi": tk.StringVar(value=int(hi) if not a.get("until") else 40),
                "mode": tk.StringVar(value="until" if a.get("until") else "for"),
                "until": tk.StringVar(value=int(a.get("until") or 1000)),
                "anvil": tk.BooleanVar(value=bool(a.get("anvil"))),
                "on": tk.BooleanVar(value=a.get("enabled", True)),
                # Keys the form has no field for (only_while_below, categories ...) ride along.
                "extra": {k: v for k, v in a.items() if k not in ("skill", "target", "minutes", "enabled", "until", "anvil")}}

    def _rows_to_rotation(self) -> list[dict]:
        """The rotation as the form shows it; raises ValueError with a readable message."""
        def num(var: tk.StringVar, label: str, lo: int) -> int:
            try:
                value = int(str(var.get()).replace(",", "").strip())
            except ValueError:
                raise ValueError(f"{label}: enter a whole number.") from None
            if value < lo:
                raise ValueError(f"{label}: minimum {lo}.")
            return value

        rotation = []
        for i, row in enumerate(self.rot_rows, 1):
            act = {**row.get("extra", {}), "skill": row["skill"].get()}
            target = row["target"].get().strip()
            if act["skill"] not in NO_TARGET:
                act["target"] = target or "best"
            elif target and target.lower() not in ("best", "auto") and not target.lower().startswith("auto:"):
                act["target"] = target  # e.g. "level 5" for a recipe skill, "food" for Fishing, "Herbalist"
            if row["mode"].get() == "until" and act["skill"] not in OWN_RULES:
                if not act.get("target") or act["target"].split()[0].lower() in ("best", "least", "random", "smeltable"):
                    raise ValueError(f"Rotation {i}: 'until' needs an item as target (e.g. Coal, Ironsteel Bar).")
                act["until"] = num(row["until"], f"Rotation {i}, until", 1)
            else:
                lo = num(row["lo"], f"Rotation {i}, minutes from", 0)
                hi = num(row["hi"], f"Rotation {i}, minutes to", 0)
                if hi < lo:
                    raise ValueError(f"Rotation {i}: 'to' must be at least 'from'.")
                if hi:
                    act["minutes"] = lo if lo == hi else [lo, hi]
            if act["skill"] == "Smithing" and row["anvil"].get() and "until" not in act:
                act["anvil"] = True  # pure xp: outputs destroyed for their sale value
            if not row["on"].get():
                act["enabled"] = False
            rotation.append(act)
        if not rotation:
            raise ValueError("Rotation: at least one activity.")
        return rotation

    def _flip_mode(self, row: dict) -> None:
        row["mode"].set("for" if row["mode"].get() == "until" else "until")
        self._render_rotation(only=row)

    def _target_options(self, skill: str) -> list[str]:
        """What the bot has seen for a skill: its cards (gathering) or its recipes in category order."""
        cache = getattr(self, "_options_cache", None)
        if cache is not None and skill in cache:
            return cache[skill]
        if cache is not None and "_state" in cache:
            st = cache["_state"]
        else:
            st = None
        try:
            if st is None:
                st = self.bot.__dict__ if self.bot else json.loads(STATE_PATH.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            st = {}
        if cache is not None:
            cache["_state"] = st
        names: list[str] = []
        names += (st.get("cards") or {}).get(skill, []) or []
        names += (st.get("known_targets") or {}).get(skill, []) or []
        index = (st.get("recipe_index") or {}).get("items", {})
        by_cat = [(cat, name) for name, (sk, cat) in index.items() if sk == skill]
        names += [name for _, name in by_cat]  # the index keeps the page's order: category by category
        if skill == "Fishing":  # spots the surveys have read
            names += sorted(set(st.get("known_spots") or []) | set(st.get("fish_table") or {}))
        elif skill == "Thieving":  # NPCs of the last location survey
            names += [n for npcs in ((st.get("thief_survey") or {}).get("spots") or {}).values() for n, *_ in npcs]
        elif skill == "Cooking":  # food recipes first, best healing first; the other recipes after them
            food = st.get("food") or {}
            names = sorted(food, key=lambda k: -((food[k] or [0, 0])[1] or 0)) + names
        names = [n for n in dict.fromkeys(n.strip() for n in names) if len(n) >= 3 and re.match(r"[A-Z]", n)]
        result = KEYWORDS.get(skill, []) + names
        if cache is not None:
            cache[skill] = result
        return result

    @staticmethod
    def _filter_targets(event, box: ttk.Combobox, options: list[str]) -> None:
        """Type to narrow the list: every option that contains what was typed."""
        if event.keysym in ("Up", "Down", "Return", "Escape", "Tab"):
            return
        typed = box.get().strip().lower()
        box.configure(values=[o for o in options if typed in o.lower()] if typed else options)

    # --- rotation templates

    def _refresh_templates(self) -> None:
        self.template_pick.configure(values=sorted(self.cfg.get("rotation_templates", {})))

    def _save_template(self) -> None:
        name = self.v_template.get().strip()
        if not name:
            messagebox.showinfo("Template", "Type a name for the template first.", parent=self.root)
            return
        try:
            rotation = self._rows_to_rotation()
        except ValueError as e:
            messagebox.showerror("Not saved", str(e), parent=self.root)
            return
        templates = {**self.cfg.get("rotation_templates", {}), name: rotation}
        self.cfg = {**self.cfg, "rotation_templates": templates, "rotation_template": name}
        save_config(self.cfg)
        self._refresh_templates()
        self.saved_label.configure(text=f"Template {name} saved")
        self.saved_note_until = time.time() + 4

    def _load_template(self) -> None:
        name = self.v_template.get().strip()
        rotation = self.cfg.get("rotation_templates", {}).get(name)
        if not rotation:
            messagebox.showinfo("Template", f"No template called {name!r}.", parent=self.root)
            return
        self.rot_rows = [self._row_from(a) for a in rotation]
        self._render_rotation()
        self.cfg = {**self.cfg, "rotation_template": name}
        self.save_settings()  # the loaded rotation takes over at once, also in a running bot

    def _duplicate_template(self) -> None:
        """A copy of the chosen template (or of the rotation on screen) under a free name, to edit."""
        name = self.v_template.get().strip() or "Rotation"
        templates = dict(self.cfg.get("rotation_templates", {}))
        try:
            rotation = templates.get(name) or self._rows_to_rotation()
        except ValueError as e:
            messagebox.showerror("Not copied", str(e), parent=self.root)
            return
        n, copy = 2, f"{name} copy"
        while copy in templates:
            copy, n = f"{name} copy {n}", n + 1
        templates[copy] = [dict(a) for a in rotation]
        self.cfg = {**self.cfg, "rotation_templates": templates}
        save_config(self.cfg)
        self.v_template.set(copy)
        self._refresh_templates()
        self.saved_label.configure(text=f"Template {copy} made; change it and press Save as template")
        self.saved_note_until = time.time() + 5

    def _delete_template(self) -> None:
        name = self.v_template.get().strip()
        templates = dict(self.cfg.get("rotation_templates", {}))
        if name not in templates:
            return
        if not messagebox.askyesno("Delete template", f"Delete the template {name!r}? The rotation itself stays.",
                                   parent=self.root):
            return
        templates.pop(name)
        self.cfg = {**self.cfg, "rotation_templates": templates,
                    "rotation_template": "" if self.cfg.get("rotation_template") == name else self.cfg.get("rotation_template", "")}
        save_config(self.cfg)
        self.v_template.set("")
        self._refresh_templates()

    def _render_rotation(self, only: dict | None = None) -> None:
        """Show the rotation rows. Every row keeps its widgets: a ttk widget costs about 1.5 ms to make
        under Tk 9 on Windows, and rebuilding all rows on each change made the list crawl. New rows are
        built, rows that left are destroyed, the rest are only re-packed in order; `only` rebuilds that
        one row (its skill or mode changed)."""
        self._options_cache = {}  # one read of the bot's knowledge per render, not one per row
        live = {str(r["frame"]) for r in self.rot_rows if r.get("frame") is not None and r["frame"].winfo_exists()}
        drop = getattr(self, "_drop_line", None)
        for w in self.rot_frame.winfo_children():
            if str(w) not in live and w is not drop:
                w.destroy()
        for row in self.rot_rows:
            if row.get("frame") is None or not row["frame"].winfo_exists():
                row["frame"] = ttk.Frame(self.rot_frame)
                self._build_rotation_row(row)
            elif row is only:
                self._build_rotation_row(row)
            row["frame"].pack_forget()
        n = len(self.rot_rows)
        for i, row in enumerate(self.rot_rows):
            row["frame"].configure(style="TFrame")
            row["frame"].pack(fill="x", pady=2)
            row["num"].configure(text=f"{i + 1}.")
            set_enabled(row["rm"], n > 1)
        self._rot_frames = [r["frame"] for r in self.rot_rows]
        self._sync_rotation_notes()
        # The line that shows where a dragged row lands.
        if drop is None or not drop.winfo_exists():
            self._drop_line = tk.Frame(self.rot_frame, height=3, background=TAB_LINE)

    def _build_rotation_row(self, row: dict) -> None:
        """(Re)build the widgets of one rotation row inside its own frame."""
        f = row["frame"]
        for w in f.winfo_children():
            w.destroy()

        def idx() -> int:
            return self.rot_rows.index(row)
        # Drag handle: press and drag the row to where it should go; Up/Down keys move it too.
        grip = ttk.Label(f, image=self._images["grip"], cursor="fleur", takefocus=1, padding=(4, 6))
        grip.pack(side="left", padx=(0, 4))
        grip.bind("<ButtonPress-1>", lambda e: self._drag_start(e, idx()))
        grip.bind("<B1-Motion>", self._drag_move)
        grip.bind("<ButtonRelease-1>", self._drag_end)
        grip.bind("<Up>", lambda e: self._move_rotation(idx(), -1) if idx() > 0 else None)
        grip.bind("<Down>", lambda e: self._move_rotation(idx(), 1) if idx() < len(self.rot_rows) - 1 else None)
        Tip(grip, "Drag to move this step (or focus it and use the arrow keys)")
        num = row["num"] = ttk.Checkbutton(f, text="", variable=row["on"], cursor="hand2", width=3)
        num.pack(side="left")
        skill = ttk.Combobox(f, textvariable=row["skill"], values=SUPPORTED_SKILLS, state="readonly",
                             width=12, cursor="hand2")
        skill.pack(side="left")
        skill.bind("<<ComboboxSelected>>", lambda e: self._render_rotation(only=row))
        options = self._target_options(row["skill"].get())
        own = row["skill"].get() in FIXED_AUTO
        if own:  # these choose by their own rules: say so, an empty grey box looked broken
            row["target"].set("")
            shown = row["shown"] = tk.StringVar(value=AUTO_TARGET.get(row["skill"].get(), "auto"))  # kept alive
        target = ttk.Combobox(f, textvariable=shown if own else row["target"], values=options, width=22,
                              cursor="xterm")
        target.pack(side="left", padx=(6, 0))
        target.bind("<KeyRelease>", lambda e, t=target, o=options: self._filter_targets(e, t, o))
        if own:
            target.state(["disabled"])
            Tip(target, "The bot picks this itself: " + AUTO_TARGET.get(row["skill"].get(), "auto"))
        elif row["skill"].get() in OWN_RULES:  # Fishing, Thieving, Cooking: auto, or a choice of your own
            if not row["target"].get().strip():
                row["target"].set("auto")
            Tip(target, TARGET_HELP.get(row["skill"].get(), ""))
        until = row["mode"].get() == "until"
        mode = button(f, "until" if until else "for", lambda r=row: self._flip_mode(r), "Mode.TButton", width=5)
        mode.pack(side="left", padx=(6, 0))
        Tip(mode, "Runs until the bank holds this many of the target (click for a time)" if until
            else "Runs for a random time between the two numbers (click to run until a count)")
        # The amount fields sit in a box of one width, so the arrows line up in both modes.
        amount = ttk.Frame(f, width=200, height=34)
        amount.pack(side="left", padx=(6, 8))
        amount.pack_propagate(False)
        if until:
            ttk.Spinbox(amount, from_=1, to=10_000_000, increment=100, textvariable=row["until"], width=9).pack(
                side="left", pady=2)
            ttk.Label(amount, text="in the bank").pack(side="left", padx=(6, 0))
        else:
            ttk.Spinbox(amount, from_=0, to=600, increment=5, textvariable=row["lo"], width=4).pack(side="left", pady=2)
            ttk.Label(amount, text="to").pack(side="left", padx=4)
            ttk.Spinbox(amount, from_=0, to=600, increment=5, textvariable=row["hi"], width=4).pack(side="left", pady=2)
            ttk.Label(amount, text="min").pack(side="left", padx=(4, 0))
        set_enabled(mode, row["skill"].get() not in OWN_RULES)
        if row["skill"].get() == "Smithing":
            anvil = ttk.Checkbutton(f, text="Anvil", variable=row["anvil"], cursor="hand2")
            anvil.pack(side="left", padx=(0, 8))
            set_enabled(anvil, not until)
            Tip(anvil, "Sacrificial Anvil: what is made is destroyed for its sale value, with a chance of 1.1x xp "
                       "or 1.1x value. Only for pure xp; never with 'until' (those items are wanted).")
        rm = row["rm"] = button(f, "Remove", lambda: self._remove(self.rot_rows, idx(), self._render_rotation),
                                "Small.TButton")
        rm.pack(side="left", padx=(4, 0))
        # What the bot knows about this step: progress, or why it is skipped (`Bot.step_note`). A step
        # that is done for good gets a line through its number, skill and target; the controls stay usable.
        row["note"] = ttk.Label(f, text="")
        row["note"].pack(side="left", padx=(10, 0))
        row["note_full"] = ""
        Tip(row["note"], lambda r=row: r.get("note_full", ""))
        row["strike"] = tk.Frame(f, height=2, background=MUTED)
        row["strike_span"] = (num, target)

    def _sync_rotation_notes(self) -> None:
        """Refresh each rotation row's note and its line-through from what the bot knows (no re-render)."""
        if not getattr(self, "_rot_frames", None):
            return
        self.root.after(50, self._place_rotation_notes)  # after layout, so the row widths are known

    def _place_rotation_notes(self) -> None:
        for row in self.rot_rows:
            note_w = row.get("note")
            if note_w is None or not note_w.winfo_exists():
                continue
            act = {**row.get("extra", {}), "skill": row["skill"].get(), "target": row["target"].get().strip() or "best"}
            if row["mode"].get() == "until":
                try:
                    act["until"] = int(str(row["until"].get()).replace(",", "").strip())
                except ValueError:
                    pass
            try:
                found = self.bot.step_note(act) if self.bot else None
            except Exception:  # noqa: BLE001 - a note is never worth an error in the window
                found = None
            text, done = found or ("", False)
            row["note_full"] = text
            # Short in the row (the full text is the tooltip): the rows are already wide.
            short = text
            if done and ":" in text:
                short = "done " + text.split(":", 1)[1].strip()
            elif text.startswith("skipped "):
                short = text.split(":", 1)[0]
            note_w.configure(text=short, foreground=GOOD_TEXT if done else MUTED)
            strike = row["strike"]
            first, last = row["strike_span"]
            x0, x1 = first.winfo_x(), last.winfo_x() + last.winfo_width()
            if done and x1 > x0:
                strike.place(x=x0, y=first.master.winfo_height() // 2 - 1, width=x1 - x0, height=2)
                strike.lift()
            elif done:
                self.root.after(200, self._place_rotation_notes)  # not laid out yet
            else:
                strike.place_forget()

    # --- drag and drop in the rotation list

    def _drag_start(self, event, i: int) -> None:
        self._drag = {"from": i, "to": i}
        self._rot_frames[i].configure(style="Dragged.TFrame")

    def _drop_index(self, y_root: int) -> int:
        """Where a row dropped at this screen height goes: before the first row whose middle is below it."""
        for j, f in enumerate(self._rot_frames):
            if y_root < f.winfo_rooty() + f.winfo_height() / 2:
                return j
        return len(self._rot_frames)

    def _drag_move(self, event) -> None:
        if not getattr(self, "_drag", None):
            return
        j = self._drop_index(event.y_root)
        self._drag["to"] = j
        frames = self._rot_frames
        y = (frames[j].winfo_y() - 2) if j < len(frames) else (frames[-1].winfo_y() + frames[-1].winfo_height() + 1)
        self._drop_line.place(x=0, y=y, relwidth=1.0)
        self._drop_line.lift()

    def _drag_end(self, event) -> None:
        drag, self._drag = getattr(self, "_drag", None), None
        self._drop_line.place_forget()
        if not drag:
            return
        a, b = drag["from"], drag["to"]
        if b > a:
            b -= 1  # the row leaves its old place first
        if a == b:
            self._rot_frames[a].configure(style="TFrame")
            return
        self.rot_rows.insert(b, self.rot_rows.pop(a))
        self._render_rotation()

    def _render_rules(self) -> None:
        for w in self.rule_frame.winfo_children():
            w.destroy()
        bars = sorted(set(KNOWN_BARS) | set(self.bot.smelt_counts if self.bot else {}))
        for i, row in enumerate(self.rule_rows):
            f = ttk.Frame(self.rule_frame)
            f.pack(fill="x", pady=2)
            ttk.Combobox(f, textvariable=row["bar"], values=bars, width=16, cursor="hand2").pack(side="left")
            ttk.Label(f, text="from").pack(side="left", padx=(8, 6))
            ttk.Spinbox(f, from_=1, to=100000, increment=50, textvariable=row["min_ore"], width=7).pack(side="left")
            ttk.Label(f, text="ore, until").pack(side="left", padx=(4, 6))
            ttk.Spinbox(f, from_=0, to=10_000_000, increment=100, textvariable=row["until"], width=8).pack(side="left")
            ttk.Label(f, text="bars (0 = no limit)").pack(side="left", padx=(4, 8))
            button(f, "Remove", lambda i=i: self._remove(self.rule_rows, i, self._render_rules), "Small.TButton").pack(side="left")

    def _add_rotation(self) -> None:
        self.rot_rows.append(self._row_from({"skill": "Mining", "target": "best", "minutes": [20, 40]}))
        self._render_rotation()

    def _add_rule(self) -> None:
        self.rule_rows.append({"bar": tk.StringVar(value="Copper Bar"), "min_ore": tk.StringVar(value=100),
                               "until": tk.StringVar(value=0)})
        self._render_rules()

    def _move_rotation(self, i: int, step: int) -> None:
        j = i + step
        self.rot_rows[i], self.rot_rows[j] = self.rot_rows[j], self.rot_rows[i]
        self._render_rotation()

    @staticmethod
    def _remove(rows: list, i: int, render) -> None:
        rows.pop(i)
        render()

    def save_settings(self) -> None:
        def num(var: tk.StringVar, label: str, lo: int) -> int:
            try:
                value = int(str(var.get()).strip())
            except ValueError:
                raise ValueError(f"{label}: enter a whole number.") from None
            if value < lo:
                raise ValueError(f"{label}: minimum {lo}.")
            return value

        try:
            rotation = self._rows_to_rotation()
            rules = []
            for i, row in enumerate(self.rule_rows, 1):
                bar = row["bar"].get().strip()
                if not bar:
                    raise ValueError(f"Smelt rule {i}: pick a bar.")
                rule = {"bar": bar, "min_ore": num(row["min_ore"], f"Smelt rule {i}", 1)}
                until = num(row["until"], f"Smelt rule {i}, until", 0)
                if until:
                    rule["until"] = until
                rules.append(rule)
            cfg = {
                **self.cfg,  # keys the window has no field for (game_launch, update_check, ...) stay
                "tick_seconds": num(self.v_tick, "Look every", 2),
                "reselect_minutes": num(self.v_reselect, "Look for new unlocks", 1),
                "bank_warn_free": num(self.v_bank_free, "Bank warning", 0),
                "start_with_current": bool(self.v_start_current.get()),
                "restore_window": bool(self.v_restore.get()),
                "yield_to_user": bool(self.v_yield.get()),
                "yield_seconds": num(self.v_yield_secs, "Seconds without input", 3),
                "yield_after_leaving": num(self.v_blur_secs, "After switching window", 0),
                "level_scaling": bool(self.v_scale.get()),
                "min_turn_minutes": num(self.v_min_turn, "Shortest turn", 1),
                "self_update": {**self.cfg.get("self_update", {}), "enabled": bool(self.v_self_update.get())},
                "real_mouse": {**self.cfg.get("real_mouse", {}), "enabled": bool(self.v_real.get()),
                               "idle_minutes": num(self.v_real_idle, "Away for at least", 1)},
                "fishing": {
                    **self.cfg.get("fishing", {}),
                    "auto_spot": bool(self.v_auto_spot.get()),
                    "use_bait": bool(self.v_use_bait.get()),
                    "bait_spot": self.v_bait_spot.get().strip(),
                    "variety": min(num(self.v_variety, "Variety", 0), 100) / 100,
                    "backlog_limit": num(self.v_backlog, "Fishing, pile", 0),
                },
                "farming": {"enabled": bool(self.v_farm.get()), "check_minutes": num(self.v_farm_every, "Farming", 1)},
                "firemaking": {**self.cfg.get("firemaking", {"min_logs": 10}),
                               "keep": num(self.v_fire_keep, "Firemaking, keep", 0)},
                "bank": {"block_free": num(self.v_block_free, "Bank, free slots", 0)},
                "shop": {**self.cfg.get("shop", {}), "buy_bank": bool(self.v_buy_bank.get()),
                         "buy_upgrades": bool(self.v_buy_upgrades.get()),
                         "keep_gold": num(self.v_keep_gold, "Buying, gold to keep", 0)},
                "ranching": self.cfg.get("ranching", {"enabled": True, "warn_below": 60}),
                "gear": {**self.cfg.get("gear", {"enabled": True, "every_minutes": 120}), "equip": bool(self.v_gear.get())},
                "sell": {**self.cfg.get("sell", {}), "enabled": bool(self.v_sell.get()),
                         "keep_logs": num(self.v_keep_logs, "Selling, logs", 0),
                         "keep_ores": num(self.v_keep_ores, "Selling, ores", 0),
                         "keep_bars": num(self.v_keep_bars, "Selling, bars", 0),
                         "keep_food": num(self.v_keep_food, "Selling, food", 0),
                         "max_gap": num(self.v_sell_gap, "Selling, shortfall", 0),
                         "duplicates": [n.strip() for n in self.v_dupes.get().split(",") if n.strip()]},
                "armour": {**self.cfg.get("armour", {}), "enabled": bool(self.v_armour.get())},
                "combat": {"area": self.v_area.get().strip(), "monster": self.v_monster.get().strip(),
                           "stance": self.v_stance.get() or "keep",
                           "mode": "fixed" if self.v_mode.get() == "Fixed monster" else "slayer",
                           "min_food": num(self.v_fight_food, "Combat, food", 1),
                           "eat_below": min(num(self.v_fight_eat, "Combat, HP", 10), 95)},
                "open_items": {"names": [n.strip() for n in self.v_open_names.get().split(",") if n.strip()],
                               "every_minutes": num(self.v_open_every, "Open", 5)},
                "cooking": {**self.cfg.get("cooking", {"categories": ["Basic Food"]}),
                            "min_raw": num(self.v_min_raw, "Cooking, raw", 1)},
                "thieving": {**self.cfg.get("thieving", {}),  # herb_seeds, stun_seconds ... have no field
                             "min_food": num(self.v_min_food, "Thieving, food", 1),
                             "eat_below": min(num(self.v_eat_below, "Thieving, HP", 10), 95),
                             "min_success": min(num(self.v_min_success, "Thieving, success chance", 30), 100),
                             "stall_share": min(num(self.v_stall_share, "Thieving, time on stalls", 0), 100) / 100,
                             "stall_minutes": num(self.v_stall_minutes, "Thieving, minutes per stall", 5),
                             "stall_min_success": min(num(self.v_stall_success, "Thieving, stall chance", 10), 100)},
                "rotation": rotation,
                "smelting": {"check_minutes": num(self.v_smelt_every, "Check smelting", 1), "rules": rules},
            }
        except ValueError as e:
            messagebox.showerror("Not saved", str(e), parent=self.root)
            return
        save_config(cfg)
        self.cfg = cfg
        if bool(self.v_autostart.get()) != autostart.enabled():
            try:
                autostart.set_enabled(bool(self.v_autostart.get()))
            except Exception as e:  # noqa: BLE001 - settings are saved; only the shortcut failed
                messagebox.showerror("Autostart", f"Could not change the Startup shortcut: {e}", parent=self.root)
        if self.bot and self.running:
            self.bot.update_config(cfg)
        self.saved_label.configure(text="Saved" + (" and applied" if self.running else ""))
        self.saved_note_until = time.time() + 4

    # --- bot control -----------------------------------------------------------------

    @property
    def running(self) -> bool:
        return self.thread is not None and self.thread.is_alive()

    def start(self) -> None:
        if self.running:
            return
        self.ctl.stop.clear()
        self.ctl.paused.clear()
        self.bot = Bot(Game(GameWindow(), dry_run=self.dry_run.get()), self.cfg, self.ctl)
        if self.updated_from:
            self.bot.event("game", f"Melvor Bot updated to {VERSION} (was {self.updated_from})")
            self.updated_from = ""
        self.thread = threading.Thread(target=self._run_bot, args=(self.bot,), daemon=True)
        self.thread.start()

    def _pick_theme(self) -> None:
        """Keep the chosen colours; the window is built with them at its next start."""
        name = next((k for k, v in THEME_NAMES.items() if v == self.v_theme.get()), "game")
        self.cfg = {**self.cfg, "gui": {**self.cfg.get("gui", {}), "theme": name}}
        try:
            save_config(self.cfg)
        except OSError as e:
            log.warning("could not save the colours: %s", e)
        self.theme_note.configure(text="Saved. The window uses these colours from its next start.")

    def update_button(self) -> None:
        """Install the downloaded version now, or look for one now."""
        ready = self.updater.ready
        if ready and not self.pending_update:
            log.info("update: installing %s (asked for)", ready[0])
            self.pending_update = (ready[0], ready[1], self.running)
            if self.running:
                self.stop()
        else:
            self.updater.request_check()

    def _show_update_button(self) -> None:
        ready = self.updater.ready
        if not self.updater.enabled_here():
            text, ok = "Check for updates", False  # only the installed exe updates itself
        elif self.pending_update:
            text, ok = "Installing ...", False
        elif ready:
            text, ok = f"Install {ready[0]} now", True
        else:
            text, ok = "Check for updates", self.updater.status != "checking for updates"
        self.btn_update.configure(text=text)
        set_enabled(self.btn_update, ok)

    def _update_safe_now(self) -> bool:
        """A moment the bot can be stopped for an update: no fight or Thieving (HP), nobody playing."""
        if not self.running or not self.bot:
            return True
        if self.ctl.paused.is_set():
            return True  # paused: the bot touches nothing, and its last status ("Combat") may be old
        st = self.bot.status
        if st and st.skill == "Thieving":
            # A rotation can thieve for hours ("until the food is gone") and the update waited all that time.
            # Thieving is no fight: a restart of ~10 s is safe while HP is well up. Not 60%: the bot eats below
            # 60% (thieving.eat_below), so HP hovered around 50-60% and v0.3.90 waited for hours.
            hp = getattr(self.bot, "last_hp_frac", None)
            return hp is not None and hp >= 0.45 and self.bot.state not in ("yielding", "starting")
        return not (st and st.skill == "Combat") and self.bot.state not in ("yielding", "starting")

    def _tend_update(self) -> None:
        """Called from poll: install a downloaded update once it is safe, then hand over and exit."""
        if self.pending_update:
            if self.running:
                return  # the bot is still finishing its tick
            version, exe, restart = self.pending_update
            try:
                update.apply(exe, restart)
            except OSError as e:
                log.warning("update to %s failed: %s", version, e)
                self.pending_update = None
                self.updater.ready = None
                if restart:
                    self.start()
                return
            log.info("update: handing over to %s", version)
            self.root.destroy()
            os._exit(0)
        ready = self.updater.ready
        if ready and self.v_self_update.get() and self._update_safe_now():
            log.info("update: installing %s", ready[0])
            # A paused bot comes back stopped: starting it again would undo the user's pause.
            self.pending_update = (ready[0], ready[1], self.running and not self.ctl.paused.is_set())
            self.stop()

    def _run_bot(self, bot: Bot) -> None:
        log.info("bot started%s", " (DRY-RUN)" if bot.g.dry_run else "")
        try:
            bot.run()
        except Exception:
            log.exception("bot crashed")
        log.info("bot stopped")

    def pause(self) -> None:
        self.ctl.toggle_pause()

    def skip(self) -> None:
        """End the current activity's turn and go to the next one in the rotation."""
        if self.running:
            log.info("next activity requested")
            self.ctl.skip.set()

    def choose_crops(self) -> None:
        """Farm visit with the real mouse now, for plots that wait for seeds (the user's consent)."""
        if self.running:
            log.info("choose crops requested")
            self.ctl.choose_crops.set()

    def stop(self) -> None:
        if self.running:
            log.info("stop requested")
            self.ctl.stop.set()

    def on_close(self) -> None:
        self.ctl.stop.set()
        self.root.destroy()

    def open_log(self) -> None:
        path = ROOT / "logs" / "bot.log"
        if path.exists():
            os.startfile(path)

    def clear_log(self) -> None:
        self.log_text.configure(state="normal")
        self.log_text.delete("1.0", "end")
        self.log_text.configure(state="disabled")

    # --- refresh loop ----------------------------------------------------------------

    def current_state(self) -> str:
        if not self.running:
            return "stopped"
        if self.ctl.stop.is_set():
            return "stopping"
        if self.ctl.paused.is_set():
            return "paused"
        return self.bot.state if self.bot else "stopped"

    def poll(self) -> None:
        """Refresh the window every 250 ms, and note how late the refresh came: lateness is what the user
        feels as lag (a slow render, or the bot thread holding the interpreter)."""
        t0 = time.perf_counter()
        late = t0 - getattr(self, "_poll_due", t0)
        try:
            self._poll_once()
        finally:
            spent = time.perf_counter() - t0
            worst = getattr(self, "_lag", (0.0, 0.0))
            self._lag = (max(worst[0], late), max(worst[1], spent))
            if t0 - getattr(self, "_lag_at", t0 - 600) >= 600:
                if self._lag[0] > 0.3 or self._lag[1] > 0.1:
                    log.info("window: refresh up to %.0f ms late, slowest refresh %.0f ms (last 10 min)",
                             1000 * self._lag[0], 1000 * self._lag[1])
                self._lag, self._lag_at = (0.0, 0.0), t0
            self._poll_due = time.perf_counter() + 0.25
            self.root.after(250, self.poll)

    def _poll_once(self) -> None:
        self._drain_log()
        state = self.current_state()
        colour, label = STATES.get(state, (GREY, state))
        self.light.itemconfigure(self.light_dot, fill=colour)
        self.state_label.configure(text=label)
        self.root.title(f"Melvor Bot {VERSION} ({label})")
        self.detail_label.configure(text=self._detail(state))
        self.update_note.configure(text=f"Version {VERSION}. " + (self.updater.status or "Looking for updates soon."))
        self._show_update_button()
        self._tend_update()

        running = self.running
        set_enabled(self.btn_start, not running)
        set_enabled(self.btn_pause, running and state != "stopping")
        set_enabled(self.btn_stop, running and state != "stopping")
        set_enabled(self.chk_dry, not running)
        set_enabled(self.btn_skip, running and state not in ("stopping", "paused"))
        if time.time() - getattr(self, "_notes_at", 0.0) >= 5:
            self._notes_at = time.time()
            self._sync_rotation_notes()
        waiting = bool(running and self.bot and getattr(self.bot.g, "seedless_crops", None))
        if waiting != self.crops_shown:
            self.crops_shown = waiting
            if waiting:
                self.btn_crops.pack(side="right", padx=(0, 8))
            else:
                self.btn_crops.pack_forget()
        set_enabled(self.btn_crops, waiting and state not in ("stopping", "paused")
                    and not self.ctl.choose_crops.is_set())
        self.btn_pause.configure(text="Resume" if self.ctl.paused.is_set() else "Pause")
        self._update_overview()
        if self.saved_note_until and time.time() > self.saved_note_until:
            self.saved_label.configure(text="")
            self.saved_note_until = 0.0

    def _detail(self, state: str) -> str:
        b = self.bot
        if state == "stopped":
            if b and b.status and b.status.skill == "Thieving":
                return "Warning: Thieving keeps running and the bot is not watching your HP. Start the bot or stop Thieving in the game."
            return "Press Start." if not b else "Stopped. Press Start to continue."
        if state == "paused":
            return "Click what you want in the game. Resume with the button or Ctrl+Alt+P."
        if state == "yielding":
            return (f"The bot stands back while you use the game. It carries on "
                    f"{self.cfg.get('yield_seconds', 20)} s after your last click or key in it, or "
                    f"{self.cfg.get('yield_after_leaving', 3)} s after you switch to another window.")
        if state == "waiting" and b:
            return PROBLEMS.get(b.problem_code, b.problem)
        if state == "error" and b:
            return f"Failed {b.errors} times in a row: {b.problem}. See the Technical log."
        if b and b.smelting:
            return "Smelting bars, then back to the rotation."
        if b:
            act = b.current
            step = f"Rotation step {b.idx + 1}: {act['skill']}" + (f" ({b.target_name})" if b.target_name else "")
            if b.task:
                return f"{step}. Now {b.task}…" + (" (dry run)" if b.g.dry_run else "")
            return step + (" (dry run)" if b.g.dry_run else "")
        return ""

    def _update_overview(self) -> None:
        b = self.bot
        st = b.status if b else None
        running = self.running
        state = self.current_state()

        # Headline: what the character does right now, as the game reports it.
        if not b:
            now = "Not started yet"
        elif b.smelting:
            now = "Smelting bars"
        elif st and st.skill:
            now = st.skill + (f": {self._known_name(b, st.skill, st.detail)}" if st.detail else "") + (
                f" (level {st.level})" if st.level else "")
        else:
            now = "Nothing (the bot starts the next activity shortly)" if running else "Nothing"
        self.now_label.configure(text=now)

        # Progress of the current activity and what comes after it.
        left = b.seconds_to_switch() if b and running else None
        if b and running and left is not None and b.duration:
            self.progress.configure(value=int(1000 * (1 - left / b.duration)))
            nxt = b.rotation[(b.idx + 1) % len(b.rotation)]
            target = nxt.get("target", "")
            then = nxt["skill"] + (f" ({target})" if target else "")
            game = st.skill if st else None
            if left <= 0:
                text = f"{b.current['skill']}'s turn is over: switching to {then}"
            elif game and game != b.current["skill"] and not b.smelting:
                text = f"Starting {b.current['skill']} (the game still shows {game}); then {then}"
            else:
                text = f"{fmt_secs(left)} left, then {then}"
            self.next_label.configure(text=text)
        elif b and running and b.current.get("until"):
            # An "until" step: how far the bank is, as a bar and as numbers.
            item, goal = b.until_item(b.current), int(b.current["until"])
            have = b.known_count(item)
            self.progress.configure(value=int(1000 * min(1.0, (have or 0) / max(goal, 1))))
            nxt = b.rotation[(b.idx + 1) % len(b.rotation)]
            then = nxt["skill"] + (f" ({nxt['target']})" if nxt.get("target") else "")
            count = f"{have:,}" if have is not None else "?"
            self.next_label.configure(text=f"{count} of {goal:,} {item} in the bank, then {then}")
        else:
            self.progress.configure(value=0)
            self.next_label.configure(text=("Stays on this until it finishes, then the next in the rotation"
                                            if b and running else ""))

        if b:
            act = b.current
            target = b.target_name or act.get("target", "")
            self.info["activity"].configure(
                text=f"{b.idx + 1} of {len(b.rotation)}: {act['skill']}" + (f" ({target})" if target and act["skill"] != "Fishing" else ""))
            if b.smelting:
                self.info["smelt"].configure(text="running")
            else:
                wait = b.seconds_to_smelt_check() if running else None
                self.info["smelt"].configure(text="no rules" if wait is None and running else
                                             (f"check in {fmt_secs(wait)}" if wait is not None else "—"))
            wait = b.seconds_to_farm_check() if running else None
            # Per tab how many plots grow, the empty ones for want of seeds, and when the next one is ripe.
            tabs = getattr(b.g, "farm_tabs", {})
            seedless = getattr(b.g, "seedless_tabs", set())
            ready = getattr(b, "farm_ready_at", float("inf"))
            when = (f"Next ripe in {fmt_secs(ready - time.time())}" if ready != float("inf") and ready > time.time()
                    else (f"Next look in {fmt_secs(wait)}" if wait is not None else ""))
            rows = [[(t, TEXT), (f"{g}/{n}", TEXT),
                     ("no seeds" if t in seedless and g < n else ("empty" if g < n else "growing"),
                      RED if t in seedless and g < n else (AMBER if g < n else MUTED))]
                    for t, (g, n) in tabs.items() if n]
            self.info["farm"].set_rows(["Tab", "Plots", ""], rows, when)
        else:
            for key in ("activity", "smelt"):
                self.info[key].configure(text="—")
            self.info["farm"].set_rows([], [])
        if st and st.bank_used is not None and st.bank_max:
            free = st.bank_max - st.bank_used
            full = bool(b and b.bank_full())
            self.info["bank"].configure(
                text=f"{st.bank_used}/{st.bank_max} ({free} free)" + (". Full: known items only" if full else ""),
                foreground=RED if full or free <= self.cfg.get("bank_warn_free", 2) else TEXT)
        else:
            self.info["bank"].configure(text="—", foreground=TEXT)
        v = b.vitals if b else None
        self.info["health"].configure(text=f"{v.hp}/{v.hp_max}" if v and v.hp is not None else "—")
        if v and v.food_heal:
            count = v.food_count if v.food_count is not None else "?"
            self.info["equipped"].configure(text=f"{count} pieces, +{v.food_heal} HP each",
                                            foreground=RED if v.food_count == 0 else TEXT)
        else:
            self.info["equipped"].configure(text="—", foreground=TEXT)
        if b and b.food:
            # Only what is there, best healing first; a name OCR read twice ("Glowfin", "Glovffin") once.
            seen = []
            for n, (cnt, h) in sorted(b.food.items(), key=lambda kv: -kv[1][1]):
                if cnt and not any(similar(n, o) >= 0.8 for o in seen):
                    seen.append(n)
            stock = [f"{n} {b.food[n][0]:,} (+{b.food[n][1]})" for n in seen]
            self.info["food"].configure(text=", ".join(stock) if stock else "none cooked")
        else:
            self.info["food"].configure(text="—")
        waiting = b.waiting_fish() if b else {}
        if b and (b.cooking_level or waiting):
            level = f"Cooking {b.cooking_level or '?'}" + (f", next recipe at {b.cooking_next}" if b.cooking_next else "")
            piles = ", ".join(f"{n} {c}" for n, c in sorted(waiting.items(), key=lambda kv: -kv[1]))
            rest = (f"Not cookable yet: {piles}" if piles else "Everything in stock is cookable" if b.fish_table
                    else "Fish per spot not read yet; that happens at the first fishing session")
            self.info["cooking"].configure(text=f"{level}. {rest}")
        else:
            self.info["cooking"].configure(text="—")
        if b and (b.fire_logs or b.fire_next):
            logs = ", ".join(f"{n} {c}" for n, c in b.fire_logs.items()) or "no logs"
            self.info["fire"].configure(text=f"To burn: {logs}" + (f". Next log at level {b.fire_next}" if b.fire_next else ""))
        else:
            self.info["fire"].configure(text="—")
        lands = getattr(b, "ranch_lands", []) if b else []
        warn = self.cfg.get("ranching", {}).get("warn_below", 60)
        rows = []
        for ld in lands:
            st = ld.get("stats", {})
            animals = f"{ld['animals'][0]}/{ld['animals'][1]}" if ld.get("animals") else "?"
            row = [(ld.get("name") or ld["land"], TEXT), (animals, TEXT)]
            for k in ("happiness", "food", "maintenance", "health"):
                v = st.get(k)
                row.append((f"{v}%" if v is not None else "?", RED if v is not None and v < warn else TEXT))
            rows.append(row)
        self.info["ranch"].set_rows(["Land", "Animals", "Happy", "Food", "Upkeep", "Health"], rows)
        if b and b.gear:
            def clean(item: str) -> str:  # "Hobforge Gloves (1) (S) Sell Item a 1,574 All but1 All 1": the name only
                return re.split(r"\s+\(\d+\)|\s+\(S\)|\s+Sell Item", item)[0].strip()
            self.info["gear"].configure(text="; ".join(f"{skill}: {', '.join(clean(i) for i in items)}"
                                                       for skill, items in b.gear.items()))
        else:
            self.info["gear"].configure(text="—")
        if b and b.slayer:
            self.info["slayer"].configure(text=f"{b.slayer[0]}, {b.slayer[1]} of {b.slayer[2]}")
        else:
            self.info["slayer"].configure(text="—")
        gold = b.gold_seen if b and b.gold_seen is not None else (b.gold if b else None)
        self.info["gold"].configure(text=f"{gold:,} GP" if gold is not None else "—")
        self._sync_facts()
        self._sync_action(getattr(b, "user_action", None) if b else self.saved_action)

        self._render_journal()
        self._render_recent()

        shop_rows = []
        for e in (b.shop if b else []):
            text, ready = b.upgrade_status(e)
            shop_rows.append((e.get("category", ""), e.get("name", ""), text, ready))
        shop_rows.sort(key=lambda r: (not r[3], r[0], r[1]))
        if shop_rows != getattr(self, "_shop_rows", None):
            self._shop_rows = shop_rows
            self.shop_tree.delete(*self.shop_tree.get_children())
            for cat, name, text, ready in shop_rows:
                self.shop_tree.insert("", "end", values=(cat, name, text), tags=("ready",) if ready else ())

        rules = {r["bar"]: r["min_ore"] for r in self.cfg.get("smelting", {}).get("rules", [])}
        counts = b.smelt_counts if b else {}
        rows = []
        for bar in sorted(set(rules) | set(counts)):
            have = counts.get(bar)
            ready = have is not None and bar in rules and have[0] >= rules[bar]
            rows.append((bar, f"{have[0]} (needs {have[1]})" if have else "—", rules.get(bar, "—"), ready))
        if rows != getattr(self, "_ore_rows", None):
            self._ore_rows = rows
            self.ore_tree.delete(*self.ore_tree.get_children())
            for bar, ore, rule, ready in rows:
                self.ore_tree.insert("", "end", values=(bar, ore, rule), tags=("ready",) if ready else ())

    def _drain_log(self) -> None:
        lines = []
        try:
            while True:
                lines.append(self.logq.get_nowait())
        except queue.Empty:
            pass
        if not lines:
            return
        self.log_text.configure(state="normal")
        for level, text in lines:
            tag = "err" if level >= logging.ERROR else "warn" if level >= logging.WARNING else ""
            self.log_text.insert("end", text + "\n", tag)
        excess = int(self.log_text.index("end-1c").split(".")[0]) - 1000
        if excess > 0:
            self.log_text.delete("1.0", f"{excess + 1}.0")
        self.log_text.see("end")
        self.log_text.configure(state="disabled")
        self.last_line.configure(text="Last step: " + re.sub(r"\s{2,}", " ", re.sub(r" (INFO|WARNING|ERROR)\s+", " ", lines[-1][1], count=1)))


def main() -> None:
    use_root()
    # An own app id: the taskbar then shows the bot's icon and groups it apart from other Python
    # programs, instead of the pythonw logo.
    try:
        ctypes.windll.shell32.SetCurrentProcessExplicitAppUserModelID("Melvor2Bot.Gui")
    except (AttributeError, OSError):
        pass
    argv = sys.argv[1:]
    if FROZEN:
        if install.handle_start(argv):  # offered or ran the install / uninstall: this copy is done
            return
        install.register_version()
        update.cleanup()
    try:
        apply_theme(load_config().get("gui", {}).get("theme", "game"))
    except Exception:  # noqa: BLE001 - a bad config never keeps the window from opening
        apply_theme("game")
    root = tk.Tk()
    app = App(root)
    if "--updated-from" in argv:
        i = argv.index("--updated-from")
        app.updated_from = argv[i + 1] if i + 1 < len(argv) else "?"
        log.info("updated to %s (was %s)", VERSION, app.updated_from)
    if "--start" in argv:  # start the bot right away (e.g. from a shortcut)
        root.after(800, app.start)
    root.mainloop()


if __name__ == "__main__":
    main()
