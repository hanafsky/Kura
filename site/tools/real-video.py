#!/usr/bin/env python3
"""Put a screen recording of kura (a .mov from a real terminal) on the site.

Some features cannot be recorded in a pseudo-terminal by clips.py: images
and PDFs drawn by the terminal's graphics, the red pen, the mouse, herdr.
They are recorded on a real screen (see site/recording-real.md): images,
PDFs and the red pen by real-record.py, which calls this script, the
mouse and herdr by hand. This script turns a recording into what the docs
pages show:

    python3 site/tools/real-video.py red-pen ~/Desktop/red-pen.mov
    python3 site/tools/real-video.py mouse take2.mov --start 1.5 --end 24 --crop 1600:900:0:40

writes, in site/static/clips/real/:

    <name>.webm   VP9, no sound, at most --width pixels wide (1280)
    <name>.mp4    H.264, the same
    <name>.jpg    the poster: the frame at --poster seconds (1.0)
    <name>.json   size, length and titles; when this file is there the
                  `clip` component shows the video in place of the
                  terminal recording of the same name

Only ffmpeg and ffprobe are needed (Python's standard library otherwise).
Nothing is uploaded; commit the four files.
"""

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "site" / "static" / "clips" / "real"

# The videos the docs pages already name (content/docs/*.md), with their
# titles. A new one needs a title here and a `clip` in the page.
TITLES = {
    "image-preview": {"en": "Images and videos beside the list", "ja": "画像と動画のプレビュー"},
    "pdf-preview": {"en": "PDF pages in the preview", "ja": "PDF のページをプレビュー"},
    "red-pen": {"en": "Red pen: write on an image for an agent", "ja": "赤ペン：画像に書き込んでエージェントへ"},
    "mouse": {"en": "Mouse: click, wheel and drag the border", "ja": "マウス：クリック、ホイール、境目のドラッグ"},
    "herdr": {"en": "kura in herdr: send @path to an agent", "ja": "herdr の中の kura：エージェントに @path を送る"},
}


def run(cmd):
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"{cmd[0]} failed:\n{r.stderr[-2000:]}")
    return r.stdout


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("name", help=f"one of: {', '.join(TITLES)}")
    ap.add_argument("input", type=Path, help="the recording (.mov, .mp4, ...)")
    ap.add_argument("--start", type=float, default=0.0, help="cut this many seconds from the start")
    ap.add_argument("--end", type=float, help="end at this second of the recording")
    ap.add_argument("--crop", help="W:H:X:Y in the recording's pixels (ffmpeg crop), e.g. to leave out the title bar")
    ap.add_argument("--width", type=int, default=1280, help="at most this wide (default 1280)")
    ap.add_argument("--fps", type=int, default=30)
    ap.add_argument("--poster", type=float, default=1.0, help="second of the (cut) video for the poster")
    ap.add_argument("--ffmpeg", default=shutil.which("ffmpeg") or "ffmpeg")
    ap.add_argument("--ffprobe", default=shutil.which("ffprobe") or "ffprobe")
    a = ap.parse_args()
    if a.name not in TITLES:
        sys.exit(f"unknown name {a.name!r}; the docs pages use: {', '.join(TITLES)}")
    if not a.input.is_file():
        sys.exit(f"no such file: {a.input}")

    vf = []
    if a.crop:
        vf.append(f"crop={a.crop}")
    # Never wider than --width; even sizes for H.264.
    vf.append(f"scale='min({a.width},iw)':-2:flags=lanczos")
    vf.append(f"fps={a.fps}")
    vf.append("format=yuv420p")
    cut = ["-ss", f"{a.start}"] + (["-to", f"{a.end}"] if a.end else [])
    src = ["-i", str(a.input)]
    OUT.mkdir(parents=True, exist_ok=True)
    base = OUT / a.name
    common = [a.ffmpeg, "-v", "error", "-y", *cut, *src, "-an", "-vf", ",".join(vf)]
    print("writing MP4 ...", file=sys.stderr)
    run(common + ["-c:v", "libx264", "-preset", "slow", "-crf", "26", "-movflags", "+faststart",
                  f"{base}.mp4"])
    print("writing WebM ...", file=sys.stderr)
    run(common + ["-c:v", "libvpx-vp9", "-crf", "36", "-b:v", "0", "-row-mt", "1", f"{base}.webm"])
    run([a.ffmpeg, "-v", "error", "-y", "-ss", f"{a.poster}", "-i", f"{base}.mp4",
         "-frames:v", "1", "-q:v", "4", f"{base}.jpg"])
    probe = json.loads(run([a.ffprobe, "-v", "error", "-select_streams", "v:0", "-show_entries",
                            "stream=width,height:format=duration", "-of", "json", f"{base}.mp4"]))
    st = probe["streams"][0]
    meta = {
        "name": a.name, "title": TITLES[a.name],
        "width": st["width"], "height": st["height"],
        "duration": round(float(probe["format"]["duration"]), 1),
    }
    (base.with_suffix(".json")).write_text(json.dumps(meta, ensure_ascii=False, indent=1) + "\n")
    for ext in ["mp4", "webm", "jpg", "json"]:
        p = base.with_suffix("." + ext)
        print(f"wrote {p.relative_to(ROOT)} ({p.stat().st_size // 1024} KiB)", file=sys.stderr)


if __name__ == "__main__":
    main()
