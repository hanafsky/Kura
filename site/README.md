# kura site

The source of <https://hanafsky.github.io/Kura/>, built with [Zola](https://www.getzola.org/) 0.23 (Tera 2).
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
- `static/screens/` — real kura screens. Regenerate them after UI changes:

  ```sh
  cargo build --release --locked
  python3 -m venv .tools/venv && .tools/venv/bin/pip install pyte==0.8.2
  .tools/venv/bin/python -I site/tools/capture.py
  ```

No analytics, CDNs or web fonts: the site loads only its own files.
