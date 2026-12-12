#!/usr/bin/env python3
"""Capture real kura screens as SVG for the site.

kura runs in a pseudo-terminal, the screen is read back with pyte (a VT100
emulator) and every cell is written to an SVG. Nothing is drawn by hand:
what you see on the site is what kura printed.

Setup (once; nothing is installed globally):

    cargo build --release --locked
    python3 -m venv .tools/venv
    .tools/venv/bin/pip install pyte==0.8.2 wcwidth==0.9.6

Run from the repository root:

    .tools/venv/bin/python -I site/tools/capture.py [--kura target/release/kura]

The SVGs are written to site/static/screens/. The demo project is created in
a new temporary directory (removed again at the end), which is also kura's
HOME and XDG_RUNTIME_DIR, so kura shows it as ~/storehouse. kura gets a
minimal environment (no HERDR_* / HC_* / REX_* / KURA_* / TMUX / SSH_* from the
calling shell, and a PATH without hc or herdr), so the capture never talks
to a real herdr, Herdr.app or another kura. Its config file there (in
XDG_CONFIG_HOME, also in the temporary directory) turns off the free space
of the disk, which differs from machine to machine.

site/tools/record.py uses the same pieces to record the demo player.
"""

import argparse
import contextlib
import errno
import fcntl
import html
import os
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

import pyte

COLS, ROWS = 100, 28
OLD = time.mktime((2026, 11, 1, 9, 0, 0, 0, 0, -1))

# Terminal palette (dark: kura's syntax theme is a dark one).
PALETTE = {
    "default_fg": "#e6e1d6",
    "default_bg": "#16140f",
    "black": "#16140f",
    "red": "#e0675b",
    "green": "#9cc57a",
    "brown": "#e3b85e",  # pyte calls ANSI yellow "brown"
    "yellow": "#e3b85e",
    "blue": "#7fa7d9",
    "magenta": "#c99ad6",
    "cyan": "#78c3bd",
    "white": "#d9d4c8",
    "brightblack": "#6e685c",
    "brightred": "#f08a7e",
    "brightgreen": "#b6dc93",
    "brightbrown": "#f0cd7f",
    "brightyellow": "#f0cd7f",
    "brightblue": "#a2c2ea",
    "brightmagenta": "#ddb6e8",
    "brightcyan": "#9ad8d2",
    "brightwhite": "#fbf8f1",
}

# pyte turns the 16 ANSI colors into xterm's values; map them back to their
# names so that PALETTE (a terminal theme) applies.
XTERM = {
    "000000": "black", "cd0000": "red", "00cd00": "green", "cdcd00": "brown",
    "0000ee": "blue", "cd00cd": "magenta", "00cdcd": "cyan", "e5e5e5": "white",
    "7f7f7f": "brightblack", "ff0000": "brightred", "00ff00": "brightgreen",
    "ffff00": "brightbrown", "5c5cff": "brightblue", "ff00ff": "brightmagenta",
    "00ffff": "brightcyan", "ffffff": "brightwhite",
}


def ansi_name(c):
    """pyte's color `c` as an ANSI color name where it is one."""
    return XTERM.get(c.lower(), c) if isinstance(c, str) else c


ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "site" / "static" / "screens"

README = """# storehouse

A small demo project, used to show **kura** on the site.

## Layout

- `src/` — the code
- `notes/` — plans that are not committed yet
- `assets/` — images

## Build

```sh
cargo build --release
```

| key | does |
| --- | --- |
| `P` | preview beside |
| `D` | diff the panes |

> 蔵 — a storehouse for your files.
"""

MAIN_RS = """//! storehouse: keep things, find them again.

use std::collections::BTreeMap;

mod shelf;

fn main() {
    let mut store = BTreeMap::new();
    for item in ["rice", "sake", "scrolls"] {
        *store.entry(item).or_default() += 1;
    }
    for (name, count) in &store {
        println!("{name:>8}: {count}");
    }
    shelf::report(store.len());
}
"""

SHELF_RS_OLD = """/// Print how many kinds of things are kept.
pub fn report(kinds: usize) {
    println!("{kinds} kinds kept");
}
"""

SHELF_RS_NEW = """/// Print how many kinds of things are kept.
pub fn report(kinds: usize) {
    if kinds == 0 {
        println!("the storehouse is empty");
        return;
    }
    println!("{kinds} kinds kept");
}
"""


def git(cwd, *args):
    subprocess.run(
        ["git", "-c", "user.name=kura", "-c", "user.email=kura@example.invalid",
         "-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false", *args],
        cwd=cwd, check=True, stdout=subprocess.DEVNULL, env=base_env(Path(cwd)),
    )


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def make_project(home):
    p = home / "storehouse"
    write(p / "README.md", README)
    write(p / "Cargo.toml", '[package]\nname = "storehouse"\nversion = "0.1.0"\nedition = "2021"\n')
    write(p / ".gitignore", "/target\n")
    write(p / "src" / "main.rs", MAIN_RS)
    write(p / "src" / "shelf.rs", SHELF_RS_OLD)
    write(p / "LICENSE", "MIT\n")
    git(p, "init", "-q")
    git(p, "add", "-A")
    git(p, "commit", "-q", "-m", "first")
    write(p / "src" / "shelf.rs", SHELF_RS_NEW)
    write(p / "notes" / "plan.md", "# Plan\n\n- add a second shelf\n")
    write(p / "target" / "release" / "storehouse", "")
    write(p / "assets" / "namako.txt", "+ + + +\n")
    for f in sorted(p.rglob("*"), reverse=True):
        if ".git" not in f.relative_to(p).parts:
            os.utime(f, (OLD, OLD), follow_symlinks=False)
    # .git too: the file list shows its date (kura's own git calls take no
    # optional locks, so they leave it as it is).
    os.utime(p / ".git", (OLD, OLD))
    os.utime(p, (OLD, OLD))
    return p


def base_env(home):
    """A minimal environment: nothing that points at a real herdr, Herdr.app,
    tmux, Rex, ssh session or another kura."""
    return {
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        "HOME": str(home),
        "XDG_RUNTIME_DIR": str(home / "run"),
        "XDG_STATE_HOME": str(home / "state"),
        "XDG_CONFIG_HOME": str(home / "config"),
        "TERM": "xterm-256color",
        "LANG": "en_US.UTF-8",
        "LC_ALL": "en_US.UTF-8",
        "TZ": "UTC",
        "KURA_WATCH": "off",
        "KURA_IMAGE_PROTOCOL": "halfblocks",
        "KURA_CLIPBOARD": "osc52",
        "EDITOR": "true",
    }


class Term:
    def __init__(self, kura, cwd, env, args=()):
        self.screen = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.screen)
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            os.execve(kura, [kura, *args], env)
        self.pid, self.fd = pid, fd
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        os.kill(pid, signal.SIGWINCH)

    def pump(self, seconds):
        """Read output for `seconds`, answering the startup queries."""
        end = time.time() + seconds
        while time.time() < end:
            r, _, _ = select.select([self.fd], [], [], 0.05)
            if not r:
                continue
            try:
                data = os.read(self.fd, 65536)
            except OSError as e:
                if e.errno == errno.EIO:
                    return
                raise
            # Device status (sent last by kura) and cursor position. The
            # Kitty graphics query (_Gi=31) is left unanswered: kura waits
            # 150 ms for it and goes on.
            if b"\x1b[5n" in data:
                os.write(self.fd, b"\x1b[0n")
            if b"\x1b[6n" in data:
                os.write(self.fd, b"\x1b[1;1R")
            # pyte does not know APC strings; drop them so they do not
            # show up as text.
            self.stream.feed(re.sub(rb"\x1b_.*?\x1b\\", b"", data, flags=re.S))

    def keys(self, *seq, wait=0.4):
        for k in seq:
            os.write(self.fd, k.encode())
            self.pump(wait)

    def close(self):
        try:
            os.write(self.fd, b"q")
            self.pump(0.5)
        except OSError:
            pass  # kura has already quit
        finally:
            if not end_child(self.pid, self.fd):
                print(f"kura (pid {self.pid}) did not end", file=sys.stderr)


def end_child(pid, fd, wait=0.0):
    """Close the pty `fd` and end the process group of `pid` (made by
    pty.fork, so its own group); whether it ended. Never waits for ever.

    The master is closed first: a process whose output is left unread
    would otherwise wait on exit for the pty to drain it. Waits `wait`
    seconds for it to end by itself, then sends SIGTERM, then SIGKILL."""
    with contextlib.suppress(OSError):
        os.close(fd)
    for sig, limit in ((None, wait), (signal.SIGTERM, 2.0), (signal.SIGKILL, 2.0)):
        if sig is not None:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(pid, sig)
        end = time.monotonic() + limit
        while True:
            try:
                if os.waitpid(pid, os.WNOHANG)[0]:
                    return True
            except ChildProcessError:
                return True
            if time.monotonic() >= end:
                break
            time.sleep(0.02)
    return False


def assert_clean(text, home):
    """Stop if a screen shows a path from the machine that made it."""
    for bad in ["/private/", "/tmp/", "/var/folders/", str(home), str(Path.home()) + "/"]:
        if bad in text:
            raise SystemExit(f"a screen shows {bad!r}:\n{text}")


def color(c, default):
    c = ansi_name(c)
    if c == "default":
        return PALETTE[default]
    if c in PALETTE:
        return PALETTE[c]
    if len(c) == 6 and all(ch in "0123456789abcdefABCDEF" for ch in c):
        return "#" + c.lower()
    return PALETTE[default]


def to_svg(screen, title):
    cw, ch = 9.6, 20  # cell size in SVG units (16px monospace)
    w, h = COLS * cw, ROWS * ch
    rects, texts = [], []
    run = []  # [color, first column, columns] of the background being drawn

    def flush():
        if run:
            bg, x0, n = run
            rects.append(f'<rect x="{x0*cw:.1f}" y="{y*ch}" width="{n*cw:.1f}" height="{ch}" fill="{bg}"/>')
            run.clear()

    for y in range(ROWS):
        row = screen.buffer[y]
        x = 0
        while x < COLS:
            c = row[x]
            fg = color(c.fg, "default_fg")
            bg = color(c.bg, "default_bg")
            if c.reverse:
                fg, bg = bg, fg
            wide = x + 1 < COLS and row[x + 1].data == ""
            span = 2 if wide else 1
            if bg != PALETTE["default_bg"]:
                # One rect per run of the same color: cell-sized rects
                # leave hairline seams when the SVG is scaled.
                if run and run[0] == bg and run[1] + run[2] == x:
                    run[2] += span
                else:
                    flush()
                    run[:] = [bg, x, span]
            else:
                flush()
            if c.data and c.data != " ":
                attrs = f'x="{x*cw:.1f}" y="{y*ch+15}" fill="{fg}"'
                if c.bold:
                    attrs += ' font-weight="700"'
                if c.italics:
                    attrs += ' font-style="italic"'
                if c.underscore:
                    attrs += ' text-decoration="underline"'
                if wide:
                    attrs += f' textLength="{2*cw:.1f}" lengthAdjust="spacingAndGlyphs"'
                texts.append(f"<text {attrs}>{html.escape(c.data)}</text>")
            x += span
        flush()
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:.0f} {h}" '
        f'class="kura-screen" role="img" aria-label="{html.escape(title)}">\n'
        f"<title>{html.escape(title)}</title>\n"
        f'<rect width="{w:.0f}" height="{h}" fill="{PALETTE["default_bg"]}"/>\n'
        + "\n".join(rects)
        + '\n<g font-family="ui-monospace, SFMono-Regular, Menlo, Consolas, \'DejaVu Sans Mono\', monospace" '
        'font-size="16" xml:space="preserve">\n'
        + "\n".join(texts)
        + "\n</g>\n</svg>\n"
    )


SHOTS = [
    # (file, title, kura arguments, keys typed after start)
    ("filer-markdown.svg",
     "kura: the file list on the left, README.md rendered in the right pane (P)",
     [], ["G", "P"]),
    ("preview-code.svg",
     "kura: src/ on the left, main.rs highlighted in the preview pane (P)",
     ["src"], ["P"]),
    ("diff.svg",
     "kura: the changes of src/shelf.rs against HEAD (D)",
     ["src"], ["j", "D"]),
]

# kura's config file in the demo HOME. The free space of the disk differs
# from machine to machine (and tells about it), so it is not shown.
SITE_CONFIG = "[general]\nfree_space = false\n"


@contextlib.contextmanager
def demo_home():
    """A new temporary directory to be kura's HOME; removed at the end."""
    root = Path(tempfile.mkdtemp(prefix="kura-site-")).resolve()
    try:
        (root / "run").mkdir(mode=0o700)
        write(root / "config" / "kura" / "config.toml", SITE_CONFIG)
        yield root
    finally:
        shutil.rmtree(root, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--kura", default=str(ROOT / "target" / "release" / "kura"))
    ap.add_argument("--dump", action="store_true", help="also print the screens as text")
    args = ap.parse_args()
    kura = str(Path(args.kura).resolve())
    OUT.mkdir(parents=True, exist_ok=True)
    with demo_home() as home:
        project = make_project(home)
        for name, title, kargs, seq in SHOTS:
            t = Term(kura, project, base_env(home), kargs)
            try:
                t.pump(2.0)
                t.keys(*seq)
                t.pump(1.0)
                if args.dump:
                    print(f"--- {name}")
                    print("\n".join(t.screen.display))
                assert_clean("\n".join(t.screen.display), home)
                (OUT / name).write_text(to_svg(t.screen, title))
            finally:
                t.close()
            print(f"wrote {OUT / name}")


if __name__ == "__main__":
    main()
