#!/usr/bin/env python3
"""Record short kura clips for the docs pages (and MP4 / WebM of them).

A clip is a script: keys typed into a real kura, with how long each
screen is held, plus hidden steps the script does itself (write the
config file, send a plan with `kura msg`). kura runs in a pseudo-terminal
of a fixed size, its output is read back with pyte, and after every step
the rows that changed are stored. Nothing is drawn by hand.

kura gets the minimal environment of capture.py with every XDG_* folder
and HOME in a new temporary directory, and XDG_RUNTIME_DIR in a short one
under /tmp (a socket path may not be longer than 104 bytes): the user's
~/.config/kura, bookmarks, history and real herdr / Herdr.app are never
touched. The sample folders are made by each clip's script, the same every
time. No clip shows an image (that would need the terminal's graphics), and
none sends anything to the Trash (the OS Trash is the user's, temporary
HOME or not): plans only move and rename, and nothing is copied that is
then undone.

Setup as in capture.py (pyte in a venv), then from the repository root:

    cargo build --release --locked
    .tools/venv/bin/python -I site/tools/clips.py            # every clip
    .tools/venv/bin/python -I site/tools/clips.py --only copy-move --dump
    .tools/venv/bin/python -I site/tools/clips.py --video    # also MP4 / WebM

Output, per clip, in site/static/clips/:

    <id>.json   the frames, played by static/clip.js (component `clip`)
    <id>.mp4    with --video: H.264, for sharing and downloading
    <id>.webm   with --video: VP9

--video draws every frame as an SVG (as capture.py does), has headless
Chrome turn them into PNG (one run per sheet of frames; its profile is a
temporary directory) and ffmpeg put them together with each frame's
duration. Give --chrome and --ffmpeg if they are not where expected.

--cast DIR also writes what kura printed, with the time it arrived, as
asciicast v2 files (for looking into a clip; not used by the site).

To add a clip: add an entry to CLIPS below (id, titles, a setup function
that makes its folders, kura's arguments and the steps), run the script
with --only <id> --dump until it shows what you want, then put
`{{ <clip name="<id>" lang="en" /> }}` (and lang="ja" in the .ja.md) where
it belongs in site/content/docs/.

Timing is not taken from the clock: every step has its fixed duration, so
running the script again gives the same files where kura's screen is the
same.
"""

import argparse
import concurrent.futures
import contextlib
import html
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import capture  # noqa: E402
from wcwidth import wcwidth  # noqa: E402 (installed with pyte)
from capture import COLS, ROWS, OLD, Term, git, make_project, write  # noqa: E402

OUT = capture.ROOT / "site" / "static" / "clips"

ESC = "\x1b"
ENTER = "\r"
TAB = "\t"


def ctrl(c):
    return chr(ord(c) & 0x1F)


# ---------------------------------------------------------------- the steps

# A key step: bytes to send, the keycap shown, what it does (en / ja), and
# how long the screen after it is held (ms).
def k(send, cap, en, ja, hold=1300):
    return {"send": send, "key": cap, "en": en, "ja": ja, "ms": hold}


def typed(text, en, ja, last_hold=1300):
    """Letters typed into a prompt: one step each, the label on the last."""
    out = []
    for i, ch in enumerate(text):
        last = i == len(text) - 1
        out.append(k(ch, ch, en if last else "", ja if last else "", last_hold if last else 260))
    return out


def do(fn, en, ja, hold=1500):
    """A step the script does itself (no key is typed): fn(ctx)."""
    return {"do": fn, "key": None, "en": en, "ja": ja, "ms": hold}


# ---------------------------------------------------------------- samples

def touch_old(root, when=OLD):
    for f in sorted(root.rglob("*"), reverse=True):
        if ".git" not in f.relative_to(root).parts:
            os.utime(f, (when, when), follow_symlinks=False)
    os.utime(root, (when, when))


def storehouse(home):
    """The demo project of capture.py (~/storehouse)."""
    return make_project(home)


def desk(home):
    """~/desk: photos to sort, a backup folder, notes."""
    d = home / "desk"
    names = [
        "2024-05-03.jpg", "2024-05-18.jpg", "2024-05-21.png", "2024-06-02.jpg",
        "2024-06-09.png", "2024-06-30.jpg", "IMG_0001.jpg", "IMG_0002.jpg", "scan.pdf",
    ]
    for n in names:
        write(d / "photos" / n, "")
    (d / "photos" / "raw").mkdir()
    write(d / "photos" / "raw" / "2024-05-03.cr3", "")
    (d / "backup").mkdir()
    write(d / "notes" / "todo.md", "# To do\n\n- sort the photos\n")
    touch_old(d)
    return d


def meetings(home):
    """~/meetings: names in kana and romaji, for migemo."""
    d = home / "meetings"
    for n in ["agenda.md", "かいぎ.txt", "カイギ.md", "kaigi-room.txt", "しりょう.txt", "report.txt"]:
        write(d / n, "")
    touch_old(d)
    return d


def twins(home):
    """~/twins/left and ~/twins/right: two copies of a folder, drifted apart."""
    t = home / "twins"
    same = {"README.md": "# notes\n", "plan.md": "# plan\n", "todo.md": "- a\n"}
    for side in ["left", "right"]:
        for n, text in same.items():
            write(t / side / n, text)
    write(t / "left" / "draft.md", "only here\n")
    write(t / "right" / "ideas.md", "only there\n")
    write(t / "left" / "budget.csv", "a,1\n")
    write(t / "right" / "budget.csv", "a,1\nb,2\n")
    write(t / "right" / "todo.md", "- b\n")  # same size, other contents
    touch_old(t)
    newer = OLD + 3600
    os.utime(t / "left" / "plan.md", (newer, newer))
    return t


def plan_desk(home):
    """~/desk for the plan: the month folders exist already, so the plan
    only moves and renames (undoing it takes nothing to the Trash)."""
    d = desk(home)
    for m in ["2024-05", "2024-06"]:
        (d / "photos" / m).mkdir()
    write(d / "photos" / "notes.txt", "")
    touch_old(d)
    return d


# ---------------------------------------------------------------- hidden steps

def write_config(text):
    """Settings of [general], added to capture.SITE_CONFIG."""
    def fn(ctx):
        write(ctx.home / "config" / "kura" / "config.toml", capture.SITE_CONFIG + text)
    return fn


PLAN = {
    "version": 1,
    "title": "Sort the photos by month",
    "steps": [
        {"op": "move", "from": "photos/2024-05-03.jpg", "to": "photos/2024-05/"},
        {"op": "move", "from": "photos/2024-05-18.jpg", "to": "photos/2024-05/"},
        {"op": "move", "from": "photos/2024-05-21.png", "to": "photos/2024-05/"},
        {"op": "move", "from": "photos/2024-06-02.jpg", "to": "photos/2024-06/"},
        {"op": "move", "from": "photos/2024-06-09.png", "to": "photos/2024-06/"},
        {"op": "move", "from": "photos/2024-06-30.jpg", "to": "photos/2024-06/"},
        {"op": "rename", "path": "photos/notes.txt", "to_name": "notes.md"},
    ],
}


def send_plan(ctx):
    """An agent sends the plan: `kura msg plan --no-wait` to this kura only."""
    plan = ctx.home / "plan.json"
    write(plan, json.dumps(PLAN))
    sock = ctx.env["XDG_RUNTIME_DIR"] + f"/kura/kura-{ctx.term.pid}.sock"
    r = subprocess.run(
        [ctx.kura, "msg", "--socket", sock, "plan", str(plan), "--no-wait"],
        cwd=ctx.home / "desk", env=ctx.env, capture_output=True, text=True, timeout=10,
    )
    if r.returncode != 0:
        raise SystemExit(f"kura msg plan failed: {r.stdout}{r.stderr}")


# ---------------------------------------------------------------- the clips

CLIPS = [
    {
        "id": "panes",
        "title": {"en": "Two panes", "ja": "2 画面"},
        "setup": storehouse, "cwd": "storehouse", "args": [],
        "steps": [
            k("j", "j", "Down", "下へ", 600),
            k("j", "j", "Down", "下へ", 600),
            k("j", "j", "Down: src/", "下へ：src/", 900),
            k(ENTER, "Enter", "Enter the folder", "フォルダに入る", 1500),
            k("j", "j", "Down", "下へ", 800),
            k("l", "l", "The right pane", "右のペインへ", 1300),
            k("j", "j", "Down", "下へ", 600),
            k("j", "j", "Down: notes/", "下へ：notes/", 900),
            k(ENTER, "Enter", "Enter the folder", "フォルダに入る", 1500),
            k("l", "l", "Right pane: the parent folder", "右のペインでは親フォルダへ", 1500),
            k("h", "h", "Back to the left pane", "左のペインに戻る", 1300),
            k("h", "h", "Left pane: the parent folder", "左のペインでは親フォルダへ", 1500),
            k("G", "G", "The bottom", "いちばん下へ", 1000),
            k("gg", "gg", "The top", "いちばん上へ", 1500),
        ],
    },
    {
        "id": "pane-width",
        "title": {"en": "Pane widths", "ja": "ペインの幅"},
        "setup": storehouse, "cwd": "storehouse", "args": [".", "src"],
        "steps": [
            k("}", "}", "This pane wider", "このペインを広く", 900),
            k("}", "}", "Wider", "もっと広く", 900),
            k("}", "}", "Wider", "もっと広く", 1300),
            k("{", "{", "Narrower", "狭く", 900),
            k("{", "{", "Narrower", "狭く", 900),
            k("{", "{", "Narrower", "狭く", 900),
            k("{", "{", "Narrower", "狭く", 1300),
            k("_", "_", "Both equally wide again", "両方を同じ幅に戻す", 1800),
        ],
    },
    {
        "id": "copy-move",
        "title": {"en": "Copy and move to the other pane", "ja": "反対のペインへコピー・移動"},
        "setup": desk, "cwd": "desk", "args": ["photos", "backup"],
        "steps": [
            k("j", "j", "Down", "下へ", 500),
            k("v", "v", "Mark", "マーク", 700),
            k("j", "j", "Down", "下へ", 400),
            k("v", "v", "Mark", "マーク", 700),
            k("j", "j", "Down", "下へ", 400),
            k("v", "v", "Mark", "マーク", 1000),
            k("c", "c", "Copy to the other pane", "反対のペインへコピー", 2400),
            k("j", "j", "Down", "下へ", 400),
            k("v", "v", "Mark", "マーク", 700),
            k("j", "j", "Down", "下へ", 400),
            k("v", "v", "Mark", "マーク", 1000),
            k("m", "m", "Move to the other pane", "反対のペインへ移動", 2400),
        ],
    },
    {
        "id": "sync-panes",
        "title": {"en": "Line up the panes", "ja": "ペインを合わせる"},
        "setup": storehouse, "cwd": "storehouse", "args": ["src", "notes"],
        "steps": [
            k(">", ">", "This folder in the other pane too", "このフォルダを反対のペインにも", 1800),
            k("l", "l", "The right pane", "右のペインへ", 900),
            k("l", "l", "Its parent folder", "親フォルダへ", 1300),
            k("k", "k", "Up: notes/", "上へ：notes/", 800),
            k(ENTER, "Enter", "Enter it", "入る", 1300),
            k("<", "<", "The other pane's folder here", "反対のペインのフォルダをここに", 1800),
            k(ctrl("o"), "Ctrl-o", "Back where this pane was", "このペインの前の場所へ", 1800),
        ],
    },
    {
        "id": "history",
        "title": {"en": "History and bookmarks", "ja": "履歴とお気に入り"},
        "setup": storehouse, "cwd": "storehouse", "args": [],
        "steps": [
            k("j", "j", "Down", "下へ", 400),
            k("j", "j", "Down", "下へ", 400),
            k("j", "j", "Down: src/", "下へ：src/", 600),
            k(ENTER, "Enter", "Into src/", "src/ に入る", 1100),
            k("b", "b", "Bookmark this folder", "このフォルダをお気に入りに", 1600),
            k("h", "h", "The parent folder", "親フォルダへ", 900),
            k("k", "k", "Up: notes/", "上へ：notes/", 600),
            k(ENTER, "Enter", "Into notes/", "notes/ に入る", 1100),
            k(ctrl("o"), "Ctrl-o", "Back", "戻る", 1200),
            k(ctrl("o"), "Ctrl-o", "Back again", "もう一度戻る", 1200),
            k(TAB, "Ctrl-i", "Forward", "進む", 1300),
            k("H", "H", "This pane's history", "このペインの履歴", 2000),
            k("gg", "gg", "The newest: notes/", "いちばん新しい notes/", 900),
            k(ENTER, "Enter", "Go there", "そこへ移動", 1300),
            k("B", "B", "The bookmarks", "お気に入りの一覧", 1800),
            k(ENTER, "Enter", "Go to src/", "src/ へ移動", 1800),
        ],
    },
    {
        "id": "search",
        "title": {"en": "Search, with romaji for Japanese names", "ja": "検索（ローマ字で日本語の名前も）"},
        "setup": meetings, "cwd": "meetings", "args": [],
        "env": {"KURA_MIGEMO": "kana"},
        "steps": [
            k("/", "/", "Search", "検索", 800),
            *typed("rep", "Jumps as you type", "入力するそばから一致へ"),
            k(ESC, "Esc", "Stay on the match", "一致の上で止める", 1100),
            k("/", "/", "Search again", "もう一度検索", 700),
            *typed("kaigi", "Romaji finds kana names", "ローマ字でかなの名前も見つかる", 1600),
            k(ESC, "Esc", "End the search", "検索を終える", 900),
            k("n", "n", "Next match", "次の一致", 1300),
            k("n", "n", "Next match", "次の一致", 1300),
            k("N", "N", "Previous match", "前の一致", 1600),
        ],
    },
    {
        "id": "mark-patterns",
        "title": {"en": "Mark by pattern, mask", "ja": "パターンでマーク、マスク"},
        "setup": desk, "cwd": "desk", "args": ["photos"],
        "steps": [
            k("+", "+", "Mark by pattern", "パターンでマーク", 900),
            *typed("*.jpg", "", ""),
            k(ENTER, "Enter", "The JPEG files are marked", "JPEG が付いた", 1600),
            k("-", "-", "Unmark by pattern", "パターンでマークを外す", 900),
            *typed("2024-06*", "", ""),
            k(ENTER, "Enter", "June unmarked", "6 月分を外した", 1600),
            k("*", "*", "Invert the marks", "マークを反転", 1800),
            k("*", "*", "Invert again", "もう一度反転", 1300),
            k("|", "|", "Mask: list only matching names", "マスク：一致する名前だけ表示", 900),
            *typed("*.png", "", ""),
            k(ENTER, "Enter", "Only PNG files (and folders)", "PNG（とフォルダ）だけ", 1800),
            k("|", "|", "Edit the mask", "マスクを編集", 800),
            k("\x7f" * 5, "Backspace", "Empty it", "空にする", 900),
            k(ENTER, "Enter", "Everything again", "すべて表示に戻る", 1600),
        ],
    },
    {
        "id": "compare",
        "title": {"en": "Compare two folders", "ja": "2 つのフォルダを比べる"},
        "setup": twins, "cwd": "twins", "args": ["left", "right"],
        "steps": [
            k("=", "=", "How to compare", "比べ方を選ぶ", 1800),
            k("t", "t", "By modified time", "更新日時で", 2400),
            k("=", "=", "Again", "もう一度", 1200),
            k("s", "s", "By size", "サイズで", 2400),
            k("=", "=", "Again", "もう一度", 1200),
            k("c", "c", "By contents", "中身で", 2600),
        ],
    },
    {
        "id": "preview",
        "title": {"en": "Text and Markdown preview", "ja": "テキストと Markdown のプレビュー"},
        "setup": storehouse, "cwd": "storehouse", "args": [],
        "steps": [
            k("G", "G", "README.md", "README.md", 800),
            k("P", "P", "Preview in the other pane", "反対のペインにプレビュー", 2200),
            k("T", "T", "Markdown source", "Markdown の元のテキスト", 1800),
            k("T", "T", "Rendered again", "整形表示に戻す", 1400),
            k("gg", "gg", "The top", "いちばん上へ", 600),
            k("j", "j", "Down", "下へ", 400),
            k("j", "j", "Down", "下へ", 400),
            k("j", "j", "Down: src/", "下へ：src/", 800),
            k(ENTER, "Enter", "The preview follows the cursor", "プレビューがカーソルに付いてくる", 2000),
            k("j", "j", "Highlighted code", "色付きのコード", 2000),
            k("P", "P", "Close the preview", "プレビューを閉じる", 1000),
            k(ENTER, "Enter", "The text viewer", "テキストビューア", 1800),
            k("q", "q", "Back to the list", "一覧に戻る", 1200),
        ],
    },
    {
        "id": "diff",
        "title": {"en": "Diff", "ja": "差分"},
        # The right pane on a directory: D then diffs the file on the left
        # against HEAD. (Two files would be diffed by their absolute paths,
        # which show the temporary directory.)
        "setup": storehouse, "cwd": "storehouse", "args": ["src", "."],
        "steps": [
            k("j", "j", "A changed file (M)", "変更されたファイル（M）", 1000),
            k("D", "D", "Its changes against HEAD", "HEAD との差分", 3200),
            k("q", "q", "Back to the list", "一覧に戻る", 1000),
            k("l", "l", "The other pane", "反対のペインへ", 800),
            k("M", "M", "Changed files only", "変更のあるものだけ", 1800),
            k("M", "M", "Everything again", "すべて表示に戻す", 1300),
        ],
    },
    {
        "id": "language",
        "title": {"en": "English and Japanese", "ja": "英語と日本語"},
        "setup": storehouse, "cwd": "storehouse", "args": [],
        "steps": [
            k("s", "s", "The sort menu, in English", "並べ替えメニュー（英語）", 1500),
            k(ESC, "Esc", "Close it", "閉じる", 700),
            do(write_config('lang = "ja"\n'),
               'config.toml: lang = "ja"', 'config.toml に lang = "ja"', 1300),
            k(ctrl("r"), "Ctrl-r", "Read the config again", "設定を読み直す", 1800),
            k("s", "s", "The same menu in Japanese", "同じメニューが日本語に", 1800),
            k(ESC, "Esc", "Close it", "閉じる", 700),
            k("?", "?", "The key help too", "キーの一覧も", 2200),
            k("q", "q", "Close it", "閉じる", 700),
            do(write_config('lang = "en"\n'),
               'config.toml: lang = "en"', 'config.toml に lang = "en"', 1100),
            k(ctrl("r"), "Ctrl-r", "English again", "英語に戻る", 1800),
        ],
    },
    {
        "id": "ai-plan",
        "title": {"en": "Approve an AI's plan, then undo it", "ja": "AI の計画を承認して、取り消す"},
        "setup": plan_desk, "cwd": "desk", "args": ["photos", "."],
        "steps": [
            do(send_plan, "An agent sends a plan (kura msg plan)",
               "エージェントが計画を送る（kura msg plan）", 2600),
            k("j", "j", "The next step", "次の手順", 900),
            k("j", "j", "Its folder as it will be", "そのフォルダの、実行後の姿", 1600),
            k("G", "G", "The last step", "最後の手順", 900),
            k(" ", "Space", "Leave it out", "外す", 1500),
            k("y", "y", "Run the chosen steps", "選んだ手順を実行", 2600),
            k(ENTER, "Enter", "Into 2024-05/", "2024-05/ に入る", 1300),
            k("h", "h", "Back", "戻る", 900),
            k("u", "u", "Undo the plan", "計画を取り消す", 1800),
            k("y", "y", "Yes", "はい", 2600),
        ],
    },
]


# ---------------------------------------------------------------- recording

def short_tmp():
    """A short folder for XDG_RUNTIME_DIR (socket paths are limited)."""
    for d in [os.environ.get("TMPDIR", ""), "/tmp"]:
        if d and len(d) < 40 and os.path.isdir(d):
            return d
    return "/tmp"


@contextlib.contextmanager
def clip_home():
    """A temporary HOME with every XDG folder in it, and a short runtime dir."""
    with capture.demo_home() as home:
        run = Path(tempfile.mkdtemp(prefix="kr.", dir=short_tmp()))
        try:
            os.chmod(run, 0o700)
            yield home, run
        finally:
            shutil.rmtree(run, ignore_errors=True)


def clip_env(home, run, extra):
    env = capture.base_env(home)
    env.update({
        "XDG_RUNTIME_DIR": str(run),
        "XDG_CONFIG_HOME": str(home / "config"),
        "XDG_DATA_HOME": str(home / "data"),
        "XDG_CACHE_HOME": str(home / "cache"),
        "XDG_STATE_HOME": str(home / "state"),
        "KURA_MIGEMO": "off",
        "KURA_MOUSE": "off",
    })
    env.update(extra)
    return env


class Rec(Term):
    """capture.Term that also keeps what kura printed, with its time."""

    def __init__(self, *a, **kw):
        self.t0 = time.time()
        self.cast = []
        super().__init__(*a, **kw)

    def pump(self, seconds):
        # Wrap os.read for the length of the pump to keep the raw output.
        real = os.read

        def read(fd, n):
            data = real(fd, n)
            if fd == self.fd and data:
                self.cast.append([round(time.time() - self.t0, 4), "o", data.decode("utf-8", "replace")])
            return data

        os.read = read
        try:
            super().pump(seconds)
        finally:
            os.read = real

    def settle(self, quiet=0.3, limit=3.0):
        """Read until kura has drawn nothing for `quiet` seconds."""
        end = time.time() + limit
        last = time.time()
        while time.time() < end and time.time() - last < quiet:
            r, _, _ = select.select([self.fd], [], [], 0.05)
            if r:
                self.pump(0.05)
                last = time.time()


class Styles:
    """Style table of one clip: [fg, bg, bold, italic, underline]."""

    def __init__(self):
        self.list, self.index = [], {}

    def get(self, c):
        fg, bg = capture.ansi_name(c.fg), capture.ansi_name(c.bg)
        if c.reverse:
            fg, bg = (bg if bg != "default" else "rdefault_bg"), (fg if fg != "default" else "rdefault_fg")
        key = (fg, bg, int(bool(c.bold)), int(bool(c.italics)), int(bool(c.underscore)))
        if key not in self.index:
            self.index[key] = len(self.list)
            self.list.append(list(key))
        return self.index[key]


def row_runs(screen, y, styles):
    """Row `y` as runs [style, text] or [style, text, 1] (double-width text)."""
    row = screen.buffer[y]
    runs = []
    x = 0
    while x < COLS:
        c = row[x]
        # pyte leaves the cell after a double-width character empty; an
        # empty cell can also be left over from one drawn over, so ask
        # the character itself.
        wide = bool(c.data) and wcwidth(c.data[0]) == 2 and x + 1 < COLS
        s = styles.get(c)
        ch = c.data or " "
        if runs and runs[-1][0] == s and (len(runs[-1]) == 3) == wide:
            runs[-1][1] += ch
        else:
            runs.append([s, ch, 1] if wide else [s, ch])
        x += 2 if wide else 1
    return runs


def snapshot(screen, styles):
    return [row_runs(screen, y, styles) for y in range(ROWS)]


def screen_text(frame):
    return "\n".join("".join(r[1] for r in row) for row in frame)


class Ctx:
    def __init__(self, kura, home, env, term):
        self.kura, self.home, self.env, self.term = kura, home, env, term


def record(kura, clip, dump=False):
    """Run one clip; returns (data for the JSON, the asciicast lines)."""
    with clip_home() as (home, run):
        clip["setup"](home)
        env = clip_env(home, run, clip.get("env", {}))
        styles = Styles()
        t = Rec(kura, home / clip["cwd"], env, clip["args"])
        try:
            t.pump(1.5)
            t.settle()
            start = snapshot(t.screen, styles)
            capture.assert_clean(screen_text(start), home)
            if dump:
                print(f"=== {clip['id']}\n" + screen_text(start))
            prev, steps, at = start, [], 1000  # the start screen is held 1 s
            for st in clip["steps"]:
                if "do" in st:
                    st["do"](Ctx(kura, home, env, t))
                    t.pump(0.3)
                elif st["send"] == ESC:
                    os.write(t.fd, ESC.encode())
                    t.pump(0.3)
                else:
                    # One write per key, so escape sequences arrive whole.
                    for part in [st["send"]] if st["send"].startswith(ESC) else list(st["send"]):
                        os.write(t.fd, part.encode())
                        t.pump(0.08)
                t.settle()
                cur = snapshot(t.screen, styles)
                capture.assert_clean(screen_text(cur), home)
                rows = {str(y): cur[y] for y in range(ROWS) if cur[y] != prev[y]}
                steps.append({"t": at, "ms": st["ms"], "key": st["key"], "en": st["en"], "ja": st["ja"], "rows": rows})
                at += st["ms"]
                prev = cur
                if dump:
                    print(f"--- {st['key']} ({st['en']})\n" + screen_text(cur))
            cast = t.cast
        finally:
            t.close()
    data = {
        "id": clip["id"], "title": clip["title"], "cols": COLS, "rows": ROWS,
        "duration": at + 1500,  # the last screen stays a little longer
        "script": script(clip["steps"]),
        "styles": styles.list, "start": start, "steps": steps,
    }
    return data, cast


def script(steps):
    """The steps as the page lists them (also without JavaScript): letters
    typed into a prompt are joined to the step that has the label."""
    out, keys = [], ""
    for st in steps:
        if st["key"] and not st["en"]:
            keys += st["key"]
            continue
        if keys:
            out.append({"key": keys, "en": "", "ja": ""})
            keys = ""
        if out and out[-1]["key"] and not out[-1]["en"] and st["key"] and len(st["key"]) == 1:
            # The last letter of a typed word: one entry for the word.
            out[-1] = {"key": out[-1]["key"] + st["key"], "en": st["en"], "ja": st["ja"]}
        else:
            out.append({"key": st["key"], "en": st["en"], "ja": st["ja"]})
    if keys:
        out.append({"key": keys, "en": "", "ja": ""})
    return out


# ---------------------------------------------------------------- video

def frames_of(data):
    """Every screen of a clip as (rows, keycap or None, ms), in order.

    The keycap of a step is shown for its first 1.6 s, as in the player."""
    rows = [list(r) for r in data["start"]]
    out = [(rows[:], None, data["steps"][0]["t"] if data["steps"] else data["duration"])]
    steps = data["steps"]
    for i, st in enumerate(steps):
        for y, r in st["rows"].items():
            rows[int(y)] = r
        end = steps[i + 1]["t"] if i + 1 < len(steps) else data["duration"]
        ms = end - st["t"]
        if st["key"] and ms > 1600:
            out.append((rows[:], st["key"], 1600))
            out.append((rows[:], None, ms - 1600))
        else:
            out.append((rows[:], st["key"], ms))
    return out


CW, CH = 9.6, 20


def frame_svg(data, rows, key):
    """One frame as an SVG of COLS x ROWS cells (as capture.to_svg)."""
    styles = data["styles"]
    pal = capture.PALETTE

    def col(c, which):
        if c in ("default", f"rdefault_{which}"):
            return pal["default_" + which]
        if c == "rdefault_fg":
            return pal["default_fg"]
        if c == "rdefault_bg":
            return pal["default_bg"]
        return capture.color(c, "default_" + which)

    rects, texts = [], []
    for y, runs in enumerate(rows):
        x = 0
        for run in runs:
            fg_name, bg_name, bold, italic, underline = styles[run[0]]
            fg, bg = col(fg_name, "fg"), col(bg_name, "bg")
            wide = len(run) == 3
            span = 2 if wide else 1
            n = len(run[1]) * span
            if bg != pal["default_bg"]:
                rects.append(f'<rect x="{x*CW:.1f}" y="{y*CH}" width="{n*CW:.1f}" height="{CH}" fill="{bg}"/>')
            for i, ch in enumerate(run[1]):
                if ch != " ":
                    cx = x + i * span
                    a = f'x="{cx*CW:.1f}" y="{y*CH+15}" fill="{fg}"'
                    if bold:
                        a += ' font-weight="700"'
                    if italic:
                        a += ' font-style="italic"'
                    if underline:
                        a += ' text-decoration="underline"'
                    if wide:
                        a += f' textLength="{2*CW:.1f}" lengthAdjust="spacingAndGlyphs"'
                    texts.append(f"<text {a}>{html.escape(ch)}</text>")
            x += n
    w, h = COLS * CW, ROWS * CH
    cap = ""
    if key:
        kw = max(36, 12 + 10.5 * len(key))
        kx, ky = w - kw - 14, h - 2 * CH - 46
        cap = (
            f'<g><rect x="{kx-8}" y="{ky-8}" width="{kw+16}" height="52" rx="8" fill="#000" fill-opacity="0.55"/>'
            f'<rect x="{kx}" y="{ky}" width="{kw}" height="36" rx="5" fill="#fbf8f1" stroke="#e3b85e" stroke-width="2"/>'
            f'<text x="{kx+kw/2:.1f}" y="{ky+24}" fill="#16140f" font-weight="700" font-size="18" '
            f'text-anchor="middle">{html.escape(key)}</text></g>'
        )
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0f}" height="{h}" viewBox="0 0 {w:.0f} {h}">'
        f'<rect width="{w:.0f}" height="{h}" fill="{pal["default_bg"]}"/>' + "".join(rects)
        + '<g font-family="ui-monospace, SFMono-Regular, Menlo, Consolas, \'DejaVu Sans Mono\', monospace" '
        'font-size="16" xml:space="preserve">' + "".join(texts) + cap + "</g></svg>"
    )


CHROME = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "google-chrome", "chromium", "chromium-browser",
]


def find_chrome(given):
    for c in [given] if given else CHROME:
        p = shutil.which(c) or (c if os.path.exists(c) else None)
        if p:
            return p
    raise SystemExit("headless Chrome not found: give --chrome")


SHEET_COLS, SHEET_ROWS = 4, 12  # frames per sheet: 3840 x 6720 px


def video(data, chrome, ffmpeg, tmp):
    """Write <id>.mp4 and <id>.webm from the clip's frames."""
    frames = frames_of(data)
    w, h = int(COLS * CW), ROWS * CH
    per = SHEET_COLS * SHEET_ROWS
    sheets = [frames[i:i + per] for i in range(0, len(frames), per)]
    pngs = []

    def shoot(i, sheet):
        page = tmp / f"sheet{i}.html"
        cells = "".join(f"<div>{frame_svg(data, rows, key)}</div>" for rows, key, _ in sheet)
        page.write_text(
            "<!doctype html><meta charset=utf-8><style>html,body{margin:0;background:#16140f}"
            f"body{{display:grid;grid-template-columns:repeat({SHEET_COLS},{w}px)}}"
            "div,svg{display:block}</style>" + cells)
        png = tmp / f"sheet{i}.png"
        subprocess.run(
            [chrome, "--headless", "--disable-gpu", "--hide-scrollbars", "--no-first-run",
             f"--user-data-dir={tmp / f'profile{i}'}", "--force-device-scale-factor=1",
             f"--window-size={w * SHEET_COLS},{h * SHEET_ROWS}", f"--screenshot={png}", page.as_uri()],
            check=True, capture_output=True, timeout=120)
        return png

    with concurrent.futures.ThreadPoolExecutor(4) as ex:
        pngs = list(ex.map(lambda a: shoot(*a), enumerate(sheets)))
    # Cut the sheets into frames, then join them with their durations.
    lst = []
    n = 0
    for i, (png, sheet) in enumerate(zip(pngs, sheets)):
        out = tmp / f"s{i}"
        out.mkdir()
        subprocess.run(
            [ffmpeg, "-v", "error", "-i", str(png), "-vf",
             f"untile={SHEET_COLS}x{SHEET_ROWS}", "-fps_mode", "passthrough", str(out / "%03d.png")],
            check=True)
        for j, (_, _, ms) in enumerate(sheet):
            lst.append(f"file '{out / f'{j + 1:03d}.png'}'\nduration {ms / 1000:.3f}\n")
            n += 1
    lst.append(lst[-1].split("\n")[0] + "\n")  # the last duration needs the file once more
    concat = tmp / "frames.txt"
    concat.write_text("".join(lst))
    base = OUT / data["id"]
    common = [ffmpeg, "-v", "error", "-y", "-f", "concat", "-safe", "0", "-i", str(concat)]
    subprocess.run(common + ["-fps_mode", "vfr", "-c:v", "libx264", "-tune", "stillimage", "-crf", "28",
                             "-pix_fmt", "yuv420p", "-movflags", "+faststart", f"{base}.mp4"], check=True)
    subprocess.run(common + ["-fps_mode", "vfr", "-c:v", "libvpx-vp9", "-crf", "42", "-b:v", "0",
                             "-pix_fmt", "yuv420p", f"{base}.webm"], check=True)
    return n


# ---------------------------------------------------------------- main

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--kura", default=str(capture.ROOT / "target" / "release" / "kura"))
    ap.add_argument("--only", action="append", help="record only this clip (may be repeated)")
    ap.add_argument("--dump", action="store_true", help="print the screens as text, write nothing")
    ap.add_argument("--video", action="store_true", help="also write MP4 and WebM")
    ap.add_argument("--video-only", action="store_true", help="MP4 / WebM from the JSON already there")
    ap.add_argument("--chrome", help="headless Chrome to draw the frames for --video")
    ap.add_argument("--ffmpeg", default=shutil.which("ffmpeg") or "ffmpeg")
    ap.add_argument("--cast", type=Path, help="also write asciicast files into this folder")
    args = ap.parse_args()
    kura = str(Path(args.kura).resolve())
    clips = [c for c in CLIPS if not args.only or c["id"] in args.only]
    if args.only and len(clips) != len(set(args.only)):
        raise SystemExit(f"no such clip; the clips are: {', '.join(c['id'] for c in CLIPS)}")
    chrome = find_chrome(args.chrome) if args.video or args.video_only else None
    OUT.mkdir(parents=True, exist_ok=True)
    for clip in clips:
        path = OUT / f"{clip['id']}.json"
        if args.video_only:
            data = json.loads(path.read_text())
        else:
            data, cast = record(kura, clip, args.dump)
            if args.dump:
                continue
            data["video"] = all((OUT / f"{clip['id']}.{e}").exists() for e in ["mp4", "webm"])
            path.write_text(json.dumps(data, ensure_ascii=False, separators=(",", ":")) + "\n")
            print(f"wrote {path} ({path.stat().st_size // 1024} KiB)", file=sys.stderr)
            if args.cast:
                args.cast.mkdir(parents=True, exist_ok=True)
                head = {"version": 2, "width": COLS, "height": ROWS}
                (args.cast / f"{clip['id']}.cast").write_text(
                    "\n".join(json.dumps(x, ensure_ascii=False) for x in [head, *cast]) + "\n")
        if args.video or args.video_only:
            with tempfile.TemporaryDirectory(prefix="kura-clip-") as tmp:
                n = video(data, chrome, args.ffmpeg, Path(tmp))
            sizes = ", ".join(f"{e} {(OUT / (clip['id'] + '.' + e)).stat().st_size // 1024} KiB" for e in ["mp4", "webm"])
            print(f"wrote {clip['id']}.mp4 / .webm ({n} frames; {sizes})", file=sys.stderr)
            if not data.get("video"):
                data["video"] = True
                path.write_text(json.dumps(data, ensure_ascii=False, separators=(",", ":")) + "\n")


if __name__ == "__main__":
    main()
