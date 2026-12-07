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
- The docs search: `templates/search-index.html` writes the index of the docs as JSON, one per language
  (`content/search-index.md` and `.ja.md`, at `/search-index/` and `/ja/search-index/`; left out of the sitemap by
  `templates/sitemap.xml`). `static/doc-search.mjs` fetches it the first time the box in the docs' left pane is used and
  matches by substring on NFKC, lower-cased text (Japanese needs no word splitting); `tests/doc-search.test.mjs` tests it.
- `static/screens/` — real kura screens (used by the docs).
- `static/demo/kura-demo.json` — real kura sessions for the landing page's player.

Both come from kura itself, run in a pseudo-terminal with a temporary `HOME`
(so the demo project shows as `~/storehouse`) and a minimal environment that
never reaches a real herdr, Herdr.app or another kura. Regenerate them after UI changes:

```sh
cargo build --release --locked
python3 -m venv .tools/venv && .tools/venv/bin/pip install pyte==0.8.2 wcwidth==0.9.6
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

**The look.** A kura (storehouse) at night: a warm black ground, plaster-white text and one
accent, the vermilion of the red pen (the tokens at the top of `static/style.css`). Night is
the default; `prefers-color-scheme: light` gets the same storehouse by day. Headings in
Japanese use the system's mincho. A small shinobi (the `shinobi` component, drawn in
`templates/components.html`) looks over a frame on the landing page, kura adventure and the
404 page; it is decoration only.

The landing page (`templates/index.html`, `static/lp.css`, `static/lp.js`, `static/player.js`, `static/clip.js`):

- **The hero.** The headline, the install command and kura in the storehouse's doorway: a
  video recorded on a real screen (the `reel` component). Only its poster comes with the
  page (`preload="none"`); `lp.js` puts one play button over it. When the page loads, the
  wooden bar slides out and the two doors open, once, by CSS alone (`transform` and
  `opacity`), and one word of the headline is circled in vermilion. With
  `prefers-reduced-motion: reduce` the doors are not drawn and nothing moves.
- **The acts.** Beside your agents (the herdr video), guard and undo (the `ai-plan` clip,
  played by `clip.js`), then the player.
- **The player.** `player.js` plays the recorded steps, shows the typed keys as
  keycaps with what they did (English / Japanese from the JSON), plays while on
  screen and never by itself with reduced motion. Keys: Space / `k` play and
  pause, ← / → step, 1–6 chapter. The chapter and key lists are written into the
  page at build time from the same JSON, so they read without JavaScript.
- **The texts** are the `extra` keys of `content/_index.md` and `_index.ja.md`; both must
  have the same keys. `tests/landing.test.mjs` checks that, and that videos wait to be
  played, that every animation is inside `prefers-reduced-motion: no-preference`, that
  nothing is loaded from another site, that only real ways to install are shown, and the
  contrast of both themes.

No analytics, CDNs or web fonts: the site loads only its own files.
