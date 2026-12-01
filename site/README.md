# kura site

The source of <https://hanafsky.com/Kura/>, built with [Zola](https://www.getzola.org/) 0.23 (Tera 2).
`.github/workflows/pages.yml` builds and checks it on pull requests and deploys it from `main`.

```sh
cd site
zola serve          # http://127.0.0.1:1111
zola build && zola check
```

- `content/` — pages; `foo.md` is English (default, `/`), `foo.ja.md` Japanese (`/ja/`). Keep both in step.
  Content is templated by Tera: do not write `{{`, `{%` or `{#` in it.
- `content/docs/` — the docs, ordered by `weight`. The key reference follows `src/input.rs`.
- `templates/` — layouts; `components.html` holds `screen` and `panel`, used from the Markdown.
- `static/screens/` — real kura screens (used by the docs and the landing page's gate).
- `static/demo/kura-demo.json` — real kura sessions for the landing page's player.

Both come from kura itself, run in a pseudo-terminal with a temporary `HOME`
(so the demo project shows as `~/storehouse`) and a minimal environment that
never reaches a real herdr, Herdr.app or another kura. Regenerate them after UI changes:

```sh
cargo build --release --locked
python3 -m venv .tools/venv && .tools/venv/bin/pip install pyte==0.8.2
.tools/venv/bin/python -I site/tools/capture.py   # static/screens/*.svg
.tools/venv/bin/python -I site/tools/record.py    # static/demo/kura-demo.json
```

`record.py --only <chapter> --dump` prints the screens of one chapter as text
without writing anything; the chapters and their keys are the `CHAPTERS` list in
the script. Each step's duration is fixed there, so a new recording only differs
where kura's screen does.

**Clips in the docs.** `site/tools/clips.py` records short clips of kura from
scripts (the `CLIPS` list: keys, how long each screen stays, and steps the
script does itself such as writing the config file or sending a plan with
`kura msg`). kura runs as above, with every `XDG_*` folder in the temporary
`HOME`; the sample folders are made by the script, so a new recording only
differs where kura's screen does. It writes `static/clips/<id>.json`, and with
`--video` also `<id>.mp4` / `<id>.webm` (frames drawn as SVG, turned into PNG
by headless Chrome, joined by ffmpeg). Recordings are made by hand and
committed; CI does not record.

```sh
.tools/venv/bin/python -I site/tools/clips.py --only search --dump   # try one, write nothing
.tools/venv/bin/python -I site/tools/clips.py --video                # all, with MP4 / WebM
```

A page shows a clip with `{{ <clip name="search" lang="en" /> }}` (`lang="ja"`
in the `.ja.md`), a component in `templates/components.html`.
`static/clip.js` plays it: play / pause, seek, ← / → step by step, the key
just typed in the corner; it plays while on screen and never by itself with
`prefers-reduced-motion: reduce`. Without JavaScript the figure keeps the
list of keys and the MP4 / WebM links. What a pseudo-terminal cannot show
is recorded on a real screen and put in `static/clips/real/` by
`tools/real-video.py`; a page naming such a clip shows nothing until it is
there. Images, PDF pages and the red pen are recorded with one command,
`python3 site/tools/real-record.py --all` (a script of keys played into kura
in a Ghostty window; `--dry-run` tries a script without Ghostty); the mouse
and herdr by hand. See `recording-real.md` (Japanese). `tests/clips.test.mjs` checks the recordings and the
names the pages use.

The landing page (`templates/index.html`, `static/lp.css`, `static/lp.js`, `static/player.js`):

- **The gate.** Scrolling opens the doors of a kura and kura's screen comes forward.
  The keyframes in `lp.css` are driven by a CSS view timeline (`animation-timeline`)
  where the browser has one, else by `lp.js` setting the animations' `currentTime`
  from the scroll position (force that path with `?gate=js`). Only `transform` and
  `opacity` move. With `prefers-reduced-motion: reduce` or without JavaScript the
  doors are drawn open and nothing moves.
- **The player.** `player.js` plays the recorded steps, shows the typed keys as
  keycaps with what they did (English / Japanese from the JSON), plays while on
  screen and never by itself with reduced motion. Keys: Space / `k` play and
  pause, ← / → step, 1–6 chapter. The chapter and key lists are written into the
  page at build time from the same JSON, so they read without JavaScript.

No analytics, CDNs or web fonts: the site loads only its own files.
