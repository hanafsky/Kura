#!/usr/bin/env python3
"""Record real kura sessions for the demo player on the landing page.

Each chapter starts a fresh demo project and a fresh kura in a
pseudo-terminal (the same pieces as capture.py: minimal environment, a
temporary HOME that is removed again at the end, so the demo project
shows as ~/storehouse). The keys of the
chapter are typed one by one; after each key the screen is read back with
pyte once kura has stopped drawing, and the rows that changed are stored.
Nothing is drawn by hand.

Setup as in capture.py (once; nothing is installed globally):

    cargo build --release --locked
    python3 -m venv .tools/venv
    .tools/venv/bin/pip install pyte==0.8.2 wcwidth==0.9.6

then from the repository root:

    .tools/venv/bin/python -I site/tools/record.py [--kura target/release/kura] [--dump]

Output: site/static/demo/kura-demo.json (read by templates/index.html at
build time for the chapter and step lists, and by static/player.js).

Timing is not taken from the clock: every step has a fixed duration given
below, so running the script again gives the same file.
"""

import argparse
import json
import os
import select
import subprocess
import sys
import time
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import capture  # noqa: E402
from capture import COLS, ROWS, OLD, Term, base_env, demo_home, git, make_project, write  # noqa: E402

OUT = capture.ROOT / "site" / "static" / "demo" / "kura-demo.json"

ESC = "\x1b"
PGDN = "\x1b[6~"
PGUP = "\x1b[5~"
ENTER = "\r"

LEDGER_ITEMS = [
    ("rice", "north", 120), ("sake", "cellar", 36), ("scrolls", "loft", 14), ("miso", "cellar", 22),
    ("tea", "loft", 48), ("salt", "north", 60), ("indigo", "east", 9), ("lacquer", "east", 5),
    ("silk", "loft", 18), ("soy", "cellar", 30), ("charcoal", "north", 75), ("paper", "loft", 200),
]


def ledger_rs():
    lines = [
        "//! The ledger: what is kept where, and how much of it.",
        "",
        "use std::fmt;",
        "",
        "/// Where in the storehouse a thing is kept.",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub enum Room {",
        "    North,",
        "    East,",
        "    Cellar,",
        "    Loft,",
        "}",
        "",
        "/// One line of the ledger.",
        "#[derive(Debug, Clone)]",
        "pub struct Entry {",
        "    pub name: &'static str,",
        "    pub room: Room,",
        "    pub count: u32,",
        "}",
        "",
        "impl fmt::Display for Entry {",
        "    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {",
        '        write!(f, "{:<10} {:?} x{}", self.name, self.room, self.count)',
        "    }",
        "}",
        "",
        "/// The ledger as it was written at the last stocktaking.",
        "pub fn ledger() -> Vec<Entry> {",
        "    vec![",
    ]
    for name, room, count in LEDGER_ITEMS:
        lines.append(f'        Entry {{ name: "{name}", room: Room::{room.capitalize()}, count: {count} }},')
    lines += [
        "    ]",
        "}",
        "",
        "/// How many things are kept in `room`.",
        "pub fn in_room(ledger: &[Entry], room: Room) -> u32 {",
        "    ledger.iter().filter(|e| e.room == room).map(|e| e.count).sum()",
        "}",
        "",
        "/// The entries that are running low (fewer than `min`).",
        "pub fn low(ledger: &[Entry], min: u32) -> Vec<&Entry> {",
        "    let mut low: Vec<_> = ledger.iter().filter(|e| e.count < min).collect();",
        "    low.sort_by_key(|e| e.count);",
        "    low",
        "}",
        "",
        "#[cfg(test)]",
        "mod tests {",
        "    use super::*;",
        "",
        "    #[test]",
        "    fn counts_by_room() {",
        "        let l = ledger();",
        "        assert_eq!(in_room(&l, Room::Cellar), 88);",
        "        assert_eq!(in_room(&l, Room::East), 14);",
        "    }",
        "",
        "    #[test]",
        "    fn low_is_sorted() {",
        "        let l = ledger();",
        "        let names: Vec<_> = low(&l, 15).iter().map(|e| e.name).collect();",
        '        assert_eq!(names, ["lacquer", "indigo", "scrolls"]);',
        "    }",
        "}",
    ]
    return "\n".join(lines) + "\n"


def prepare(home):
    """The demo project of capture.py, plus what the chapters need."""
    p = make_project(home)
    write(p / "src" / "ledger.rs", ledger_rs())
    git(p, "add", "src/ledger.rs")
    git(p, "commit", "-q", "-m", "ledger")
    # An agent's worktree with its own change to shelf.rs.
    git(p, "worktree", "add", "-q", "-b", "empty-shelf", str(home / "wt" / "empty-shelf"))
    wt = home / "wt" / "empty-shelf"
    write(wt / "src" / "shelf.rs", capture.SHELF_RS_NEW.replace(
        'println!("the storehouse is empty");', 'eprintln!("nothing is kept yet");'))
    (home / "backup").mkdir()
    # The log a Claude Code hook writes (see docs/agents): absolute paths,
    # oldest first.
    log = home / "state" / "kura" / "agent-changes.log"
    write(log, "".join(f"{p / f}\n" for f in ["src/main.rs", "notes/plan.md", "src/shelf.rs"]))
    for f in [*p.rglob("*"), *wt.rglob("*"), home / "backup"]:
        if ".git" not in f.parts:
            os.utime(f, (OLD, OLD), follow_symlinks=False)
    # The lists show .git too (the folder, and the worktree's file).
    for f in [p / ".git", wt / ".git"]:
        os.utime(f, (OLD, OLD), follow_symlinks=False)
    return p


class Rec(Term):
    def settle(self, quiet=0.25, limit=2.5):
        """Read until kura has drawn nothing for `quiet` seconds."""
        end = time.time() + limit
        last = time.time()
        while time.time() < end and time.time() - last < quiet:
            r, _, _ = select.select([self.fd], [], [], 0.05)
            if r:
                self.pump(0.05)
                last = time.time()


# Style table shared by all frames: (fg, bg, bold, italic, underline).
# Colors are pyte's names ("default", "red", "brightblue", ...) or hex.
class Styles:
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
        wide = x + 1 < COLS and row[x + 1].data == ""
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


# A step: (bytes to send, keycap, English, Japanese, ms the frame is held).
# A keycap of None hides the key (e.g. letters typed into a prompt are shown
# together with the prompt's key).
def k(send, cap, en, ja, hold=1300):
    return (send, cap, en, ja, hold)


def typed(text, en, ja):
    """Letters typed into a prompt: one step each, the label on the last."""
    out = []
    for i, ch in enumerate(text):
        last = i == len(text) - 1
        out.append(k(ch, ch, en if last else "", ja if last else "", 1100 if last else 380))
    return out


CHAPTERS = [
    {
        "id": "move",
        "title": {"en": "Move and preview", "ja": "移動とプレビュー"},
        "args": [],
        "steps": [
            k("G", "G", "Go to the bottom", "いちばん下へ"),
            k("P", "P", "Preview beside the list", "隣のペインにプレビュー", 2000),
            k("T", "T", "Markdown source", "Markdown の元のテキスト", 1600),
            k("T", "T", "Rendered again", "整形表示に戻す"),
            k("gg", "gg", "Back to the top", "いちばん上へ"),
            k("j", "j", "Down", "下へ", 600),
            k("j", "j", "Down", "下へ", 600),
            k("j", "j", "Down: src/", "下へ：src/", 900),
            k(ENTER, "Enter", "Enter the directory", "フォルダに入る", 1800),
            k("j", "j", "The preview follows", "プレビューが付いてくる", 1600),
            k("j", "j", "…a changed file", "…変更されたファイル", 1800),
            k("h", "h", "Parent directory", "親フォルダへ", 1600),
        ],
    },
    {
        "id": "copy",
        "title": {"en": "Select and copy", "ja": "選んでコピー"},
        "args": ["src", "../backup"],
        "steps": [
            k("V", "V", "Range selection", "範囲選択", 1100),
            k("j", "j", "Extend it", "範囲を広げる", 900),
            k("j", "j", "Extend it", "範囲を広げる", 1100),
            k(ESC, "Esc", "Keep the marks", "マークを残して戻る", 1100),
            k("y", "y", "Copy", "コピー", 1300),
            k("l", "l", "The other pane", "反対側のペインへ", 1300),
            k("p", "p", "Paste", "貼り付け", 2400),
        ],
    },
    {
        "id": "search",
        "title": {"en": "Search", "ja": "検索"},
        "args": [],
        "steps": [
            k("/", "/", "Search", "検索", 900),
            k("s", "s", "Matches as you type", "入力するそばから一致へ", 1300),
            k(ESC, "Esc", "Stay on the match", "一致の上で止める", 1100),
            k("n", "n", "Next match", "次の一致", 1200),
            k("n", "n", "Next match", "次の一致", 1200),
            k("N", "N", "Previous match", "前の一致", 1400),
            k("/", "/", "Search again", "もう一度検索", 800),
            *typed("me", "Matches as you type", "入力するそばから一致へ"),
            k(ENTER, "Enter", "Open the match", "一致を開く", 2200),
        ],
    },
    {
        "id": "diff",
        "title": {"en": "Diff", "ja": "差分"},
        # The right pane on a directory: D then diffs the file on the left
        # against HEAD. (Two files would be diffed by their absolute paths,
        # which show the temporary directory.)
        "args": ["src", "."],
        "steps": [
            k("j", "j", "Down", "下へ", 500),
            k("j", "j", "A changed file (M)", "変更されたファイル（M）", 1000),
            k("D", "D", "Its changes against HEAD", "HEAD との差分", 3400),
            k("q", "q", "Back to the list", "一覧に戻る", 1000),
            k("l", "l", "The other pane", "反対側のペインへ", 900),
            k("M", "M", "Changed files only", "変更のあるものだけ", 1800),
            k("M", "M", "Everything again", "すべて表示に戻す", 1300),
        ],
    },
    {
        "id": "viewer",
        "title": {"en": "Viewer", "ja": "ビューア"},
        "args": ["src"],
        "steps": [
            k(ENTER, "Enter", "Open in the viewer", "ビューアで開く", 1600),
            k(PGDN, "PageDown", "One screen down", "1 画面下へ", 1300),
            k(PGDN, "PageDown", "One screen down", "1 画面下へ", 1300),
            k("G", "G", "The end", "最後へ", 1300),
            k(PGUP, "PageUp", "One screen up", "1 画面上へ", 1300),
            k("gg", "gg", "The top", "先頭へ", 1300),
            k(ENTER, "Enter", "Back to the list", "一覧に戻る", 1300),
        ],
    },
    {
        "id": "agents",
        "title": {"en": "Agents", "ja": "エージェント"},
        "args": [],
        "steps": [
            k("A", "A", "Files the agent changed", "エージェントが変えたファイル", 2200),
            k("j", "j", "Down", "下へ", 800),
            k(ENTER, "Enter", "Go to the file", "そのファイルへ移動", 1500),
            k("Y", "Y", "Copy as @path", "@path としてコピー", 2000),
            k("W", "W", "Git worktrees", "git の worktree", 2000),
            k("j", "j", "The agent's worktree", "エージェントの worktree", 900),
            k(ENTER, "Enter", "Open it", "開く", 2000),
        ],
    },
]


def check_clean(frame, home):
    """No frame may show a path from the machine that made it."""
    capture.assert_clean("\n".join("".join(r[1] for r in row) for row in frame), home)


def record_chapter(kura, home, ch, styles, dump):
    project = home / "storehouse"
    t = Rec(kura, project, base_env(home), ch["args"])
    try:
        t.pump(1.5)
        t.settle()
        frames = [snapshot(t.screen, styles)]
        check_clean(frames[0], home)
        steps = []
        prev = frames[0]
        if dump:
            print(f"=== {ch['id']}\n" + "\n".join(t.screen.display))
        for send, cap, en, ja, hold in ch["steps"]:
            if send == ESC:
                os.write(t.fd, send.encode())
                t.pump(0.3)
            else:
                # One write per key, so escape sequences arrive whole.
                for part in ([send] if send.startswith(ESC) else list(send)):
                    os.write(t.fd, part.encode())
                    t.pump(0.08)
            t.settle()
            cur = snapshot(t.screen, styles)
            check_clean(cur, home)
            rows = {str(y): cur[y] for y in range(ROWS) if cur[y] != prev[y]}
            steps.append({"key": cap, "en": en, "ja": ja, "ms": hold, "rows": rows})
            prev = cur
            if dump:
                print(f"--- {cap} ({en})\n" + "\n".join(t.screen.display))
        return {"id": ch["id"], "title": ch["title"], "start": frames[0], "steps": steps}
    finally:
        t.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--kura", default=str(capture.ROOT / "target" / "release" / "kura"))
    ap.add_argument("--only", help="record only this chapter (for trying; does not write)")
    ap.add_argument("--dump", action="store_true", help="print the screens as text")
    args = ap.parse_args()
    kura = str(Path(args.kura).resolve())
    styles = Styles()
    chapters = []
    for ch in CHAPTERS:
        if args.only and ch["id"] != args.only:
            continue
        # A fresh project for every chapter: what one chapter copies or
        # changes is not there in the next.
        with demo_home() as home:
            prepare(home)
            chapters.append(record_chapter(kura, home, ch, styles, args.dump))
        print(f"recorded {ch['id']}: {len(ch['steps'])} steps", file=sys.stderr)
    if args.only:
        return
    data = {"cols": COLS, "rows": ROWS, "styles": styles.list, "chapters": chapters}
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(data, ensure_ascii=False, separators=(",", ":")) + "\n")
    print(f"wrote {OUT} ({OUT.stat().st_size // 1024} KiB)", file=sys.stderr)


if __name__ == "__main__":
    main()
