#!/usr/bin/env python3
"""Record the docs videos that need a real terminal, with one command.

Images, PDF pages and the red pen are drawn by the terminal's graphics
(Kitty graphics in Ghostty), which the pseudo-terminal of clips.py cannot
show. This script plays a script of keys into a real kura in a Ghostty
window of a fixed size and place, records that part of the screen with
`screencapture` and turns the recording into the site's files with
real-video.py:

    python3 site/tools/real-record.py image-preview
    python3 site/tools/real-record.py --all            # image-preview pdf-preview red-pen
    python3 site/tools/real-record.py red-pen --no-record   # rehearse: play it, record nothing
    python3 site/tools/real-record.py red-pen --dry-run     # no Ghostty: a pty here (see below)

How it works:

1. A temporary HOME (every XDG_* folder in it, XDG_RUNTIME_DIR in a short
   folder under /tmp) gets the sample folders: pictures drawn by this
   script, a PDF written by it, a short test video from ffmpeg.
2. A new Ghostty (/Applications/Ghostty.app, `open -na`) is started without
   the user's Ghostty config, 100 x 28 cells at a fixed place, no title
   bar, the palette of the other clips, clipboard writes denied (the red
   pen copies its request with OSC 52; it must not reach the user's
   clipboard). It runs this script with `--relay JOB`.
3. The relay starts kura in a pty of the same size (pixels included, so
   kura knows the cell size), passes kura's output to Ghostty and
   Ghostty's replies (to the Kitty graphics query and the like) back to
   kura. Keys typed in the Ghostty window are not passed on.
4. When kura has drawn its first screen, this script finds the window
   (CGWindowList through osascript, which needs no permission), starts
   `screencapture -v -V <seconds> -R <window>` and tells the relay to go.
   The relay types the keys of the script at fixed times, then ends kura;
   Ghostty closes.
5. real-video.py writes site/static/clips/real/<name>.{webm,mp4,jpg,json}.

Screen recording needs the permission for the app this command runs in
(System Settings > Privacy & Security > Screen & System Audio Recording).
While it records, do not touch the mouse or the keyboard: whatever covers
the window (a notification, another window) is recorded too. See
site/recording-real.md.

--dry-run runs the relay in a pty of this script instead of Ghostty and
answers kura's terminal queries as a Kitty-capable terminal would; with
pyte installed (the venv of capture.py) it prints the screen after each
key. Nothing is recorded and no window is opened; it is for trying a
script and for checking the relay.

Only Python's standard library is needed, plus ffmpeg / ffprobe (sample
video, conversion) and poppler's pdftoppm / pdfinfo (PDF pages), found on
PATH or in /opt/homebrew/bin.
"""

import argparse
import contextlib
import fcntl
import json
import math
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
import traceback
import tty
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GHOSTTY = "/Applications/Ghostty.app"
COLS, ROWS = 100, 28
OLD = time.mktime((2026, 11, 1, 9, 0, 0, 0, 0, -1))

ESC = "\x1b"
ENTER = "\r"

# The terminal palette of capture.py / clip.js, so the videos look like
# the terminal recordings next to them.
BG, FG = "#16140f", "#e6e1d6"
PALETTE = [
    "#16140f", "#e0675b", "#9cc57a", "#e3b85e", "#7fa7d9", "#c99ad6", "#78c3bd", "#d9d4c8",
    "#6e685c", "#f08a7e", "#b6dc93", "#f0cd7f", "#a2c2ea", "#ddb6e8", "#9ad8d2", "#fbf8f1",
]

# Where the window goes (points, from the top left of the visible area of
# the main display) and how much of its edge is left out of the recording
# (the rounded corners).
WINDOW_AT = (40, 40)
INSET = 6
FONT_SIZE = 15

# Seconds: recording runs this long before the relay is told to go (the
# start of the recording is cut off again), the start screen is held
# LEAD, the last one TAIL.
PRE, LEAD, TAIL = 2.0, 1.2, 2.0


# ---------------------------------------------------------------- the steps

def k(send, ms=1300, poster=False):
    """Type `send` (one key, or a few typed one by one), then wait `ms`.
    The poster of the video is the screen of the step with poster=True."""
    return {"send": send, "ms": ms, "poster": poster}


def typed(text, ms=110, last=1200):
    return [k(c, last if i == len(text) - 1 else ms) for i, c in enumerate(text)]


def keys(c, n, ms=170, last=600):
    """The same key `n` times, quickly: the frame of the red pen moving."""
    return [k(c, last if i == n - 1 else ms) for i in range(n)]


# ---------------------------------------------------------------- samples

def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(data, str):
        path.write_text(data)
    else:
        path.write_bytes(data)


def png(w, h, pixel):
    """A PNG of `w` x `h` with the colour pixel(x, y) -> (r, g, b)."""
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        for x in range(w):
            raw += bytes(pixel(x, y))
    def chunk(kind, data):
        c = kind + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b""))


def mix(a, b, t):
    t = max(0.0, min(1.0, t))
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))


def rgb(s):
    return tuple(int(s[i:i + 2], 16) for i in (1, 3, 5))


W, H = 800, 500


def hills(x, y):
    """Sun over two green hills: the red pen marks the sun and the near hill."""
    if (x - 600) ** 2 + (y - 150) ** 2 < 58 ** 2:
        return rgb("#f6c35b")
    if y > 360 + 40 * math.sin(x / 130 + 1):
        return mix(rgb("#4f7f52"), rgb("#2f5236"), (y - 360) / 140)
    if y > 290 + 30 * math.sin(x / 90):
        return mix(rgb("#86ad7a"), rgb("#5f8a5e"), (y - 260) / 120)
    return mix(rgb("#8fb9e3"), rgb("#f3dcb6"), y / 320)


def harbor(x, y):
    """Evening sea, the sun on the water, a sail."""
    if 380 <= x <= 420 and 300 - (x - 380) * 3 <= y <= 300 and y >= 180:
        return rgb("#f4efe4")
    if 300 <= y < 312 and 330 <= x <= 470:
        return rgb("#3a2d3f")
    if y >= 300:
        stripe = (y // 7) % 2 == 0 and abs(x - 400) < 30 + (y - 300) * 0.9
        base = mix(rgb("#3d4f7c"), rgb("#1c2440"), (y - 300) / 200)
        return mix(base, rgb("#f2b36b"), 0.55) if stripe else base
    if (x - 400) ** 2 + (y - 300) ** 2 < 70 ** 2:
        return rgb("#f7c873")
    return mix(rgb("#6a5a9a"), rgb("#f39a6b"), y / 300)


STARS = set()
_s = 7
for _ in range(140):
    _s = (_s * 1103515245 + 12345) % 2 ** 31
    STARS.add((_s % W, (_s // W) % 300))


def night(x, y):
    """A crescent moon, stars, mountains."""
    if y > 330 + 70 * abs(math.sin(x / 160)) - 40 * math.sin(x / 47) * 0.3:
        return mix(rgb("#141a2c"), rgb("#0a0d16"), (y - 330) / 170)
    d1 = (x - 560) ** 2 + (y - 120) ** 2
    d2 = (x - 585) ** 2 + (y - 105) ** 2
    if d1 < 50 ** 2 and d2 >= 46 ** 2:
        return rgb("#f1ead2")
    if (x, y) in STARS or (x - 1, y) in STARS or (x, y - 1) in STARS:
        return rgb("#e9e6f5")
    return mix(rgb("#0d1b3a"), rgb("#2e3d6b"), y / 330)


def dunes(x, y):
    """Sand dunes with light and shade."""
    top1 = 250 + 50 * math.sin(x / 110)
    top2 = 340 + 45 * math.sin(x / 75 + 2)
    if y > top2:
        lit = math.cos(x / 75 + 2) > 0
        return mix(rgb("#e2a65f") if lit else rgb("#b9773f"), rgb("#8c5528"), (y - top2) / 200)
    if y > top1:
        lit = math.cos(x / 110) > 0
        return mix(rgb("#efc58a") if lit else rgb("#cf9a5e"), rgb("#a86f3d"), (y - top1) / 200)
    return mix(rgb("#a7cbe6"), rgb("#f6e4c4"), y / 280)


def pdf_text(s):
    return s.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def guide_pdf():
    """guide.pdf: four landscape pages with shapes and text (base-14 fonts,
    so nothing is embedded). Pages as in document.rs's tiny_pdf, with
    content streams."""
    pw, ph = 800, 450

    def text(x, y, size, s, bold=False, color="#2b2a26"):
        r, g, b = (c / 255 for c in rgb(color))
        return f"BT {r:.3f} {g:.3f} {b:.3f} rg /{'F2' if bold else 'F1'} {size} Tf 1 0 0 1 {x} {y} Tm ({pdf_text(s)}) Tj ET\n"

    def box(x, y, w, h, color):
        r, g, b = (c / 255 for c in rgb(color))
        return f"{r:.3f} {g:.3f} {b:.3f} rg {x} {y} {w} {h} re f\n"

    def head(title, n):
        return (box(0, 0, pw, ph, "#fbf8f1") + box(0, ph - 70, pw, 70, "#9a3b2f")
                + text(40, ph - 47, 28, title, True, "#fbf8f1") + text(pw - 70, 24, 12, f"{n} / 4", False, "#6e685c"))

    pages = []
    pages.append(box(0, 0, pw, ph, "#9a3b2f") + box(40, 150, 6, 150, "#f0cd7f")
                 + text(70, 250, 44, "The storehouse guide", True, "#fbf8f1")
                 + text(70, 205, 20, "How the rooms are kept, and what goes where", False, "#f3dcb6")
                 + text(70, 160, 14, "Autumn stocktaking", False, "#f0cd7f"))
    rooms = [("North", 120, "#7fa7d9"), ("East", 40, "#9cc57a"), ("Cellar", 88, "#e3b85e"), ("Loft", 160, "#c99ad6")]
    body = head("Rooms", 2)
    for i, (name, n, color) in enumerate(rooms):
        y = 300 - i * 60
        body += text(50, y + 12, 18, name) + box(150, y, n * 3.4, 34, color) + text(160 + n * 3.4, y + 10, 16, str(n))
    pages.append(body)
    body = head("A day in the storehouse", 3) + box(80, 200, 640, 4, "#6e685c")
    for i, (t, what) in enumerate([("6:00", "open"), ("9:00", "count"), ("13:00", "move"), ("17:00", "close")]):
        x = 100 + i * 200
        body += box(x - 14, 188, 28, 28, "#e0675b") + text(x - 22, 240, 18, t, True) + text(x - 22, 150, 16, what)
    pages.append(body)
    body = head("Next steps", 4)
    for i, s in enumerate(["Count the loft again", "Move the tea to the cellar", "Write the new ledger",
                           "Ask the agent to check the plan"]):
        body += box(60, 300 - i * 55, 12, 12, "#9a3b2f") + text(90, 299 - i * 55, 22, s)
    pages.append(body)

    n = len(pages)
    objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [{}] /Count {} >>".format(" ".join(f"{5 + 2 * i} 0 R" for i in range(n)), n),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
    ]
    for i, content in enumerate(pages):
        objs.append(f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw} {ph}] "
                    f"/Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {6 + 2 * i} 0 R >>")
        data = content.encode()
        objs.append(f"<< /Length {len(data)} >>\nstream\n{content}endstream")
    out = b"%PDF-1.4\n"
    offsets = []
    for i, o in enumerate(objs):
        offsets.append(len(out))
        out += f"{i + 1} 0 obj\n{o}\nendobj\n".encode()
    xref = len(out)
    out += f"xref\n0 {len(objs) + 1}\n0000000000 65535 f \n".encode()
    for off in offsets:
        out += f"{off:010} 00000 n \n".encode()
    out += f"trailer\n<< /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    return out


def touch_old(root):
    for f in sorted(root.rglob("*"), reverse=True):
        os.utime(f, (OLD, OLD), follow_symlinks=False)
    os.utime(root, (OLD, OLD))


def photos(home, tools):
    d = home / "photos"
    for name, fn in [("dunes", dunes), ("harbor", harbor), ("hills", hills), ("night", night)]:
        write(d / f"{name}.png", png(W, H, fn))
    # A short test video (ffmpeg's own pattern, no fonts needed).
    subprocess.run([tools["ffmpeg"], "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=24",
                    "-t", "4", "-pix_fmt", "yuv420p", "-c:v", "libx264", str(d / "test-pattern.mp4")],
                   check=True)
    touch_old(d)
    return d


def documents(home, tools):
    d = home / "documents"
    write(d / "guide.pdf", guide_pdf())
    write(d / "ledger.txt", "rice     north   120\nsake     cellar   36\n")
    touch_old(d)
    return d


# ---------------------------------------------------------------- the videos

# name: the sample folder kura starts in (made by `setup`) and the keys.
VIDEOS = {
    "image-preview": {
        "setup": photos,
        "steps": [
            k(ENTER, 2600),  # dunes.png beside the list
            k("j", 2200),  # harbor.png
            k("j", 2200, poster=True),  # hills.png
            k("j", 2200),  # night.png
            k("j", 3200),  # test-pattern.mp4: thumbnail, length, codec
            k("k", 2000),  # back to night.png
            k("q", 1600),  # the list again
        ],
    },
    "pdf-preview": {
        "setup": documents,
        "steps": [
            k(ENTER, 2800),  # guide.pdf, page 1
            k("]", 2200, poster=True),  # page 2
            k("]", 2200),  # page 3
            k("]", 2200),  # page 4
            k("[", 1800),  # page 3 again
            k("q", 1600),
        ],
    },
    "red-pen": {
        "setup": photos,
        # On hills.png (800 x 500: a step is 25 x 15 pixels). The frame
        # starts in the middle, half as wide and high as the image.
        "steps": [
            k("j", 500), k("j", 900),  # hills.png
            k(ENTER, 2200),  # the preview
            k("a", 1800),  # the red pen: a frame in the middle
            *keys("H", 10),  # 150 wide
            *keys("K", 7),  # 145 high
            *keys("l", 13),  # onto the sun
            *keys("k", 3, last=900),
            k(ENTER, 1100),  # put it down: ①, then the note
            *typed("make the sun smaller"),
            k(ENTER, 1300),
            *keys("h", 17),  # the next frame, onto the near hill
            *keys("j", 20),
            *keys("L", 3),
            k("o", 1000),  # an ellipse
            k(ENTER, 1100),  # ②
            *typed("add a path here"),
            k(ENTER, 1500),
            k("s", 3200, poster=True),  # save and send: the request is copied (OSC 52, denied by this Ghostty)
            k("q", 1400),  # the list: hills.annotated.png next to hills.png
            k("k", 1000),
            k(ENTER, 3000),  # the marked-up image
        ],
    },
}


# ---------------------------------------------------------------- environment

def short_tmp():
    """A short folder for XDG_RUNTIME_DIR and the job (socket paths are limited)."""
    for d in [os.environ.get("TMPDIR", ""), "/tmp"]:
        if d and len(d) < 40 and os.path.isdir(d):
            return d
    return "/tmp"


def find_tool(name):
    p = shutil.which(name) or (f"/opt/homebrew/bin/{name}" if os.path.exists(f"/opt/homebrew/bin/{name}") else None)
    return p


def tools_needed():
    tools = {n: find_tool(n) for n in ["ffmpeg", "ffprobe", "pdftoppm", "pdfinfo"]}
    missing = [n for n, p in tools.items() if not p]
    if missing:
        sys.exit(f"not found: {', '.join(missing)} (ffmpeg, poppler)")
    return tools


@contextlib.contextmanager
def demo_home():
    home = Path(tempfile.mkdtemp(prefix="kura-real-")).resolve()
    run = Path(tempfile.mkdtemp(prefix="kr.", dir=short_tmp()))
    try:
        os.chmod(run, 0o700)
        yield home, run
    finally:
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(run, ignore_errors=True)


def kura_env(home, run, tools):
    """kura's environment: nothing of the user's (HOME, XDG_*, herdr, ssh)
    and on PATH only the system and links to the tools kura uses here."""
    bin_dir = home / ".bin"
    bin_dir.mkdir()
    for p in tools.values():
        os.symlink(p, bin_dir / Path(p).name)
    # As in capture.py: the free space of the disk differs from machine to
    # machine (and tells about it), so it is not shown.
    conf = home / "config" / "kura" / "config.toml"
    conf.parent.mkdir(parents=True, exist_ok=True)
    conf.write_text("[general]\nfree_space = false\n")
    return {
        "PATH": f"{bin_dir}:/usr/bin:/bin:/usr/sbin:/sbin",
        "HOME": str(home),
        "XDG_RUNTIME_DIR": str(run),
        "XDG_CONFIG_HOME": str(home / "config"),
        "XDG_DATA_HOME": str(home / "data"),
        "XDG_CACHE_HOME": str(home / "cache"),
        "XDG_STATE_HOME": str(home / "state"),
        "LANG": "en_US.UTF-8",
        "LC_ALL": "en_US.UTF-8",
        "TZ": "UTC",
        "KURA_LANG": "en",
        "KURA_MOUSE": "off",
        "KURA_MIGEMO": "off",
        # The red pen's request goes out as OSC 52 only (no pbcopy); the
        # Ghostty of this script does not let it reach the clipboard.
        "KURA_CLIPBOARD": "osc52",
        "EDITOR": "true",
    }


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


# What the relay takes from the terminal it runs in (Ghostty's own).
PASS_ENV = ["TERM", "TERMINFO", "TERM_PROGRAM", "TERM_PROGRAM_VERSION", "COLORTERM"]


# ---------------------------------------------------------------- the relay

def relay(job_path):
    """Runs in the Ghostty window (or the pty of --dry-run): kura in a pty,
    its output to this terminal, the terminal's replies back to kura, the
    keys of the job at their times. Talks to the recorder through files in
    the job's folder: ready.json, go, step, done, error."""
    job_dir = Path(job_path).parent
    job = json.loads(Path(job_path).read_text())
    saved = termios.tcgetattr(0) if os.isatty(0) else None
    pid = None
    try:
        if saved:
            tty.setraw(0)
        env = dict(job["env"])
        for name in PASS_ENV:
            if os.environ.get(name):
                env[name] = os.environ[name]
        env.setdefault("TERM", "xterm-256color")
        ws = fcntl.ioctl(0, termios.TIOCGWINSZ, b"\0" * 8)
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(job["cwd"])
            os.execve(job["kura"], [job["kura"], *job["args"]], env)
        fcntl.ioctl(fd, termios.TIOCSWINSZ, ws)
        os.kill(pid, signal.SIGWINCH)

        def resized(*_):
            fcntl.ioctl(fd, termios.TIOCSWINSZ, fcntl.ioctl(0, termios.TIOCGWINSZ, b"\0" * 8))
            os.kill(pid, signal.SIGWINCH)
        signal.signal(signal.SIGWINCH, resized)

        last_out = [time.monotonic()]

        def pump(until):
            while True:
                left = until - time.monotonic()
                if left <= 0:
                    return
                r, _, _ = select.select([0, fd], [], [], min(left, 0.05))
                if fd in r:
                    try:
                        data = os.read(fd, 65536)
                    except OSError:
                        data = b""
                    if not data:
                        raise SystemExit("kura ended before the script did")
                    last_out[0] = time.monotonic()
                    view = memoryview(data)
                    while view:
                        n = os.write(1, view)
                        view = view[n:]
                if 0 in r:
                    data = os.read(0, 4096)
                    # Only the terminal's replies (escape sequences): a key
                    # pressed in the window during the recording is dropped.
                    if data.startswith(b"\x1b") and len(data) > 1:
                        os.write(fd, data)

        # The first screen: kura asks the terminal, then draws. Wait until
        # it has drawn nothing for a while.
        start = time.monotonic()
        while time.monotonic() - start < 15:
            pump(time.monotonic() + 0.1)
            now = time.monotonic()
            if now - start > 2.0 and now - last_out[0] > 1.0:
                break
        rows, cols, xpix, ypix = struct.unpack("HHHH", ws)
        (job_dir / "ready.tmp").write_text(json.dumps({
            "relay": os.getpid(), "ghostty": ghostty_pid(), "cols": cols, "rows": rows,
            "xpixel": xpix, "ypixel": ypix,
        }))
        os.replace(job_dir / "ready.tmp", job_dir / "ready.json")
        give_up = time.monotonic() + 120
        while not (job_dir / "go").exists():
            if time.monotonic() > give_up:
                raise SystemExit("no go from the recorder")
            pump(time.monotonic() + 0.05)

        at = time.monotonic() + job["lead"]
        for i, st in enumerate(job["steps"]):
            pump(at)
            (job_dir / "step.tmp").write_text(str(i))
            os.replace(job_dir / "step.tmp", job_dir / "step")
            send = st["send"]
            parts = [send] if send.startswith("\x1b") else list(send)
            for part in parts:
                os.write(fd, part.encode())
                pump(time.monotonic() + 0.08)
            at += st["ms"] / 1000
        pump(at + job["tail"])
        (job_dir / "done").write_text("")
    except BaseException:
        (job_dir / "error").write_text(traceback.format_exc())
    finally:
        if pid:
            for sig in (signal.SIGTERM, signal.SIGKILL):
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, sig)
                time.sleep(0.4)
                with contextlib.suppress(ChildProcessError):
                    if os.waitpid(pid, os.WNOHANG)[0]:
                        break
        if saved:
            # Leave the screen as a shell would want it.
            os.write(1, b"\x1b[?1049l\x1b[?25h\x1b[0m")
            termios.tcsetattr(0, termios.TCSAFLUSH, saved)


def ghostty_pid():
    """The Ghostty process this relay runs under (its parents may be login
    and a shell), or None."""
    pid = os.getppid()
    for _ in range(8):
        out = subprocess.run(["ps", "-o", "ppid=,comm=", "-p", str(pid)], capture_output=True, text=True).stdout
        if not out.strip():
            return None
        ppid, comm = out.strip().split(None, 1)
        if "ghostty" in Path(comm).name.lower():
            return pid
        pid = int(ppid)
        if pid <= 1:
            return None
    return None


# ---------------------------------------------------------------- the recorder

WINDOW_JS = """
ObjC.import('CoreGraphics');
function run(argv) {
  var pid = parseInt(argv[0], 10);
  var list = ObjC.deepUnwrap(ObjC.castRefToObject(
    $.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, 0)));
  var out = [];
  for (var i = 0; i < list.length; i++) {
    var w = list[i];
    if (w.kCGWindowOwnerPID === pid && w.kCGWindowLayer === 0) out.push(w.kCGWindowBounds);
  }
  return JSON.stringify(out);
}
"""


def window_of(pid):
    """The bounds (points) of the window of process `pid`; no permission is
    needed for these."""
    for _ in range(50):
        out = subprocess.run(["osascript", "-l", "JavaScript", "-e", WINDOW_JS, str(pid)],
                             capture_output=True, text=True).stdout
        wins = json.loads(out or "[]")
        if len(wins) == 1:
            b = wins[0]
            return round(b["X"]), round(b["Y"]), round(b["Width"]), round(b["Height"])
        time.sleep(0.1)
    sys.exit(f"cannot find the one window of Ghostty (pid {pid})")


def ghostty_args(relay_cmd):
    args = [
        "--config-default-files=false",
        f"--font-size={FONT_SIZE}",
        f"--window-width={COLS}", f"--window-height={ROWS}",
        f"--window-position-x={WINDOW_AT[0]}", f"--window-position-y={WINDOW_AT[1]}",
        "--window-padding-x=16", "--window-padding-y=12", "--window-padding-balance=true",
        "--window-padding-color=background",
        "--macos-titlebar-style=hidden", "--macos-window-shadow=false",
        f"--background={BG}", f"--foreground={FG}", "--cursor-style-blink=false",
        "--clipboard-write=deny", "--clipboard-read=deny",
        "--confirm-close-surface=false", "--window-save-state=never",
        "--quit-after-last-window-closed=true", "--resize-overlay=never",
        "--mouse-hide-while-typing=true", "--title=kura video",
    ]
    args += [f"--palette={i}={c}" for i, c in enumerate(PALETTE)]
    return args + ["-e", *relay_cmd]


def wait_for(path, job_dir, seconds, what):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if (job_dir / "error").exists():
            sys.exit(f"the relay failed:\n{(job_dir / 'error').read_text()}")
        if path.exists():
            return
        time.sleep(0.05)
    sys.exit(f"timed out waiting for {what}")


def write_job(job_dir, kura, cwd, env, video):
    job = {"kura": kura, "cwd": str(cwd), "args": [], "env": env, "steps": video["steps"],
           "lead": LEAD, "tail": TAIL}
    path = job_dir / "job.json"
    path.write_text(json.dumps(job))
    return path


def length(video):
    return LEAD + sum(s["ms"] for s in video["steps"]) / 1000 + TAIL


def record(name, kura, tools, mode, keep):
    video = VIDEOS[name]
    with demo_home() as (home, run):
        cwd = video["setup"](home, tools)
        env = kura_env(home, run, tools)
        job_dir = Path(tempfile.mkdtemp(prefix="kv.", dir=short_tmp()))
        try:
            job = write_job(job_dir, kura, cwd, env, video)
            relay_cmd = [sys.executable, "-I", str(Path(__file__).resolve()), "--relay", str(job)]
            if mode == "dry-run":
                return dry_run(job_dir, relay_cmd, video, home)
            subprocess.run(["open", "-na", GHOSTTY, "--args", *ghostty_args(relay_cmd)], check=True)
            wait_for(job_dir / "ready.json", job_dir, 40, "kura in Ghostty")
            ready = json.loads((job_dir / "ready.json").read_text())
            if (ready["cols"], ready["rows"]) != (COLS, ROWS):
                print(f"note: the window has {ready['cols']} x {ready['rows']} cells, not {COLS} x {ROWS}",
                      file=sys.stderr)
            if not ready["ghostty"]:
                sys.exit("the relay does not run under Ghostty")
            x, y, w, h = window_of(ready["ghostty"])
            rect = f"{x + INSET},{y + INSET},{w - 2 * INSET},{h - 2 * INSET}"
            seconds = math.ceil(PRE + length(video) + 1.0)
            mov = job_dir / f"{name}.mov"
            cap = None
            if mode == "record":
                print(f"recording {name}: {seconds} s of {rect} -- do not touch the mouse or keyboard",
                      file=sys.stderr)
                cap = subprocess.Popen(["screencapture", "-x", "-v", "-V", str(seconds), "-R", rect, str(mov)])
                time.sleep(PRE)
            (job_dir / "go").write_text("")
            wait_for(job_dir / "done", job_dir, length(video) + 30, "the end of the script")
            if cap:
                try:
                    cap.wait(timeout=seconds + 30)
                except subprocess.TimeoutExpired:
                    cap.terminate()
                if cap.returncode != 0 or not mov.exists() or mov.stat().st_size == 0:
                    sys.exit("screencapture recorded nothing: is screen recording allowed for this terminal "
                             "app (System Settings > Privacy & Security > Screen & System Audio Recording)?")
                if keep:
                    keep.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(mov, keep / mov.name)
                # Seconds into the video once the first CUT s are cut off.
                cut = PRE - 0.5
                poster = PRE - cut + LEAD
                for st in video["steps"]:
                    if st["poster"]:
                        poster += st["ms"] / 2000
                        break
                    poster += st["ms"] / 1000
                subprocess.run([sys.executable, "-I", str(ROOT / "site" / "tools" / "real-video.py"), name, str(mov),
                                "--start", f"{cut:.1f}", "--poster", f"{poster:.1f}",
                                "--ffmpeg", tools["ffmpeg"], "--ffprobe", tools["ffprobe"]], check=True)
        finally:
            shutil.rmtree(job_dir, ignore_errors=True)


# ---------------------------------------------------------------- --dry-run

QUERIES = [
    # The Kitty graphics query of kura (id 31): yes.
    (re.compile(rb"\x1b_G[^\x1b]*i=31[^\x1b]*a=q[^\x1b]*\x1b\\"), b"\x1b_Gi=31;OK\x1b\\"),
    (re.compile(rb"\x1b\[16t"), b"\x1b[6;32;16t"),  # the cell size: 16 x 32 pixels
    (re.compile(rb"\x1b\[14t"), b"\x1b[4;896;1600t"),
    (re.compile(rb"\x1b\[c"), b"\x1b[?62;22c"),  # DA1: no Sixel
    (re.compile(rb"\x1b\[5n"), b"\x1b[0n"),
    (re.compile(rb"\x1b\[6n"), b"\x1b[1;1R"),
]


def dry_run(job_dir, relay_cmd, video, home):
    """The relay in a pty of ours, answering as a Kitty terminal of 16 x 32
    pixel cells; the screen before each step with pyte if there is one."""
    try:
        import pyte
        screen = pyte.Screen(COLS, ROWS)
        stream = pyte.ByteStream(screen)
    except ImportError:
        screen = stream = None
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(relay_cmd[0], relay_cmd)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, COLS * 16, ROWS * 32))
    buf, answered, kitty_images = b"", 0, 0
    shown, went, due = -1, False, None
    end = time.monotonic() + 60 + length(video)

    def show(title):
        if not screen:
            return
        text = "\n".join(screen.display)
        for bad in ["/private/", "/tmp/", "/var/folders/", str(home), str(Path.home()) + "/"]:
            if bad in text:
                sys.exit(f"a screen shows {bad!r}:\n{text}")
        print(f"--- {title}\n{text}")

    while time.monotonic() < end:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                data = os.read(fd, 65536)
            except OSError:
                data = b""
            if not data:
                break
            buf += data
            for pat, reply in QUERIES:
                for _ in pat.finditer(buf):
                    os.write(fd, reply)
                    answered += 1
                buf = pat.sub(b"", buf)
            # pyte knows no APC: take the Kitty graphics out (an unfinished
            # one waits for the next read), count the images sent.
            draw = b""
            while True:
                j = buf.find(b"\x1b_")
                if j < 0:
                    # An ESC at the end may start the next APC.
                    keep = 1 if buf.endswith(b"\x1b") else 0
                    draw, buf = draw + buf[:len(buf) - keep], buf[len(buf) - keep:]
                    break
                e = buf.find(b"\x1b\\", j + 2)
                if e < 0:
                    draw, buf = draw + buf[:j], buf[j:]
                    break
                body = buf[j + 2:e]
                if body.startswith(b"G") and re.search(rb"[G,]a=[Tt][,;]", body):
                    kitty_images += 1
                draw, buf = draw + buf[:j], buf[e + 2:]
            if stream:
                stream.feed(draw)
        if not went and (job_dir / "ready.json").exists():
            show("start")
            (job_dir / "go").write_text("")
            went = True
        # The screen after each key: halfway through its time.
        step = job_dir / "step"
        if step.exists():
            n = int(step.read_text())
            if n != shown:
                shown = n
                due = (n, time.monotonic() + min(video["steps"][n]["ms"] / 2000, 0.8))
        if due and time.monotonic() >= due[1]:
            show(f"after step {due[0]}: {video['steps'][due[0]]['send']!r}")
            due = None
        if (job_dir / "error").exists():
            sys.exit(f"the relay failed:\n{(job_dir / 'error').read_text()}")
    # The relay ends kura and itself when the script is done; give it a
    # moment, then end it (it never hangs this script).
    if not end_child(pid, fd, wait=5.0):
        print(f"the relay (pid {pid}) did not end", file=sys.stderr)
    show("end")
    if not (job_dir / "done").exists():
        sys.exit("the relay did not finish the script")
    print(f"ok: {len(video['steps'])} steps, {answered} terminal queries answered, "
          f"{kitty_images} Kitty images drawn", file=sys.stderr)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("names", nargs="*", help=f"one or more of: {', '.join(VIDEOS)}")
    ap.add_argument("--all", action="store_true", help="every video")
    ap.add_argument("--kura", default=str(ROOT / "target" / "release" / "kura"))
    ap.add_argument("--no-record", action="store_true", help="play it in Ghostty, record nothing")
    ap.add_argument("--dry-run", action="store_true", help="no Ghostty, no recording: a pty here")
    ap.add_argument("--keep", type=Path, help="also keep the .mov recordings in this folder")
    ap.add_argument("--relay", help=argparse.SUPPRESS)
    a = ap.parse_args()
    if a.relay:
        return relay(a.relay)
    names = list(VIDEOS) if a.all else a.names
    if not names or any(n not in VIDEOS for n in names):
        ap.error(f"name the videos: {', '.join(VIDEOS)} (or --all)")
    kura = str(Path(a.kura).resolve())
    if not os.access(kura, os.X_OK):
        sys.exit(f"no kura at {kura}: cargo build --release --locked")
    mode = "dry-run" if a.dry_run else "rehearse" if a.no_record else "record"
    if mode != "dry-run":
        if sys.platform != "darwin" or not Path(GHOSTTY).is_dir():
            sys.exit(f"needs macOS and {GHOSTTY}")
    tools = tools_needed()
    for name in names:
        record(name, kura, tools, mode, a.keep)


if __name__ == "__main__":
    main()
