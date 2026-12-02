+++
title = "kura"
template = "index.html"

[extra]
eyebrow = "Two-pane terminal file manager · beside your coding agents"
h1_a = "Your agents write."
h1_b_pre = "You hold the "
h1_pen = "red pen"
h1_pen_ring = true
h1_b_post = "."
tagline = "Two panes for the files your agents touch."
lede = "kura (蔵, a storehouse) sits in the pane next to Claude Code and its kind. See what they changed, circle what is wrong on an image or a PDF page and hand it back, check a plan before it runs — and undo it afterwards."
hero_binaries = "Prebuilt binaries"
stage_note = "Recorded on a real screen: the red pen. Every screen on this page is kura itself."
chip_pen = "red pen"
chip_path = "@path to the agent"
chip_changes = "what the agent changed"
chip_undo = "undo a plan"

agents_label = "Beside your agents"
agents_title = "It lives in the pane next to them."
agents_caption = "kura in herdr, recorded on a real screen: Y types @path into the agent's prompt."
agents_md = """
- **`Y`** sends the selected files to the agent as `@path` references. Inside [herdr](https://herdr.dev) or Herdr.app it types them straight into the agent's pane; anywhere else it copies them.
- **`A`** lists the files the agent edited, newest first (from a Claude Code hook).
- **`W`** lists the git worktrees of the repository and which agents work in each, and opens one.
- **`kura msg reveal <file>`** lets an agent, or your editor, point a running kura at a file.

More in [Agent terminals](@/docs/agents.md).
"""
tracks = "**Shinobi leave footprints.** A name that changed in the last 10 seconds is highlighted, so you see each edit land — and `D` diffs the same file in your checkout and in the agent's worktree."

guard_label = "Guard and undo"
guard_title = "They propose. You approve. You can take it back."
guard_md = """
- **Plans.** Instead of moving your files itself, an agent sends kura a plan (`kura msg plan`). kura shows each step and what the folder will hold afterwards; `y` runs the steps you kept, and `u` undoes the whole plan.
- **AI guard.** What an agent asks kura to do stays inside the folder you started kura in, its worktrees and the folders you allow. `[ai] deny` and Claude Code's `Read(...)` deny rules are refused, symlinks included.
- **Nothing is deleted for good.** A plan can move to the trash; it cannot delete.

kura is not a sandbox for the agent itself — read [AI and safety](@/docs/ai-safety.md) and [Approving AI plans](@/docs/ai-plans.md).
"""

demo_label = "A file manager first"
demo_title = "See it work"
demo_lede = "This is kura itself, not a mock-up: it ran in a pseudo-terminal and every screen was read back cell by cell (site/tools/record.py). The keys under the screen are the ones that were typed."
features_label = "What it does"
features_title = "Two panes, Vim-like keys, a preview for most files"
install_label_num = "Install"
install_title = "One binary. macOS, Linux, WSL2."
install_label = "With Cargo"
install_cargo_note = "Builds from source with a Rust toolchain. Native Windows is not supported; use WSL2. Details in [Installation](@/docs/install.md)."
install_plugin_label = "As a herdr pane"
install_plugin_note = "Install kura first, then the plugin (herdr 0.9.5 or later): it opens kura beside your agents. See [Agent terminals](@/docs/agents.md)."
install_bin_label = "Prebuilt binaries"
docs_title = "Read the docs"
docs_lede = "Getting started, every key, the preview, agent terminals, WSL2 and what to do when something looks wrong."
docs_cta = "Read the docs"
adventure_lede = "New to Vim-like keys? Learn them in a game: tidy up a storehouse whose two shelves mirror each other. A shinobi is watching."
adventure_cta = "Play kura adventure"
install_md = '''
Prebuilt binaries for macOS (Apple Silicon, Intel) and Linux / WSL2 (x86_64, aarch64) are on [GitHub Releases](https://github.com/hanafsky/Kura/releases), each with a SHA-256 checksum:

```sh
TARGET=aarch64-apple-darwin   # or x86_64-apple-darwin,
                              # x86_64-unknown-linux-musl, aarch64-unknown-linux-musl
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz"
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz.sha256"
shasum -a 256 -c "kura-${TARGET}.tar.gz.sha256"   # Linux: sha256sum -c
tar -xzf "kura-${TARGET}.tar.gz"
mv "kura-${TARGET}/kura" ~/.local/bin/
```
'''
+++



{% <feature id="readme" name="README.md"> %}
The left pane lists a git repository — `?` untracked, `+` has changes, `!` ignored — and the right pane is a second directory, or a preview of the entry under the cursor.

- **Two panes.** `h` / `l` move between them and up to the parent directory, `c` / `m` (or `F5` / `F6`) copy or move to the other one, `y` / `p` copy and paste.
- **Vim-like keys.** `j` / `k` with counts (`4j`), `gg` / `G`, `/` search, `V` range selection.
- **Single binary.** Rust, ratatui and crossterm. macOS, Linux and WSL2.
{% </feature> %}

{% <feature id="preview" name="preview.rs"> %}
`P` keeps a preview of the entry under the cursor in the other pane and follows the cursor.

- **Code** with syntax highlighting, the language detected from the name or the shebang.
- **Markdown** rendered — headings, lists, tables, code blocks; `T` (`m` in the viewer) shows the source.
- **Images** through the Kitty, Sixel or iTerm2 graphics protocols (half blocks elsewhere).
- **Video** as a thumbnail with duration, codec and resolution (needs `ffmpeg`).
- **PDF and Office documents** page by page (needs poppler, and LibreOffice for Office files).

More in [Viewer and preview](@/docs/preview.md).
{% </feature> %}

{% <feature id="diff" name="diff/"> %}
`D` diffs the files under the two cursors — the same file in the main checkout and in an agent's worktree, say. With one file in a git repository it shows that file's changes against `HEAD`.

Names carry their git status, and anything that changed in the last 10 seconds — by kura or by an agent — is highlighted, so you see the edits land.
{% </feature> %}

{% <feature id="keys" name="keys.toml"> %}
| key | does |
| --- | --- |
| `j` `k` `gg` `G` | move (with counts: `4j`) |
| `h` `l` | parent directory / other pane |
| `Ctrl-o` `Tab` `H` | back / forward / folder history |
| `b` `B` | bookmark this folder / list bookmarks |
| `<` `>` | open the other pane's folder here / this folder there |
| `Enter` | open: directory, text viewer, image preview |
| `P` | preview beside the list |
| `v` `V` | mark / mark a range |
| `c` `m` | copy / move to the other pane (`F5` `F6`) |
| `y` `p` | copy / paste |
| `x` `X` | to the trash / delete for good |
| `/` `n` `N` | search |
| `D` | diff the two panes |
| `Y` `A` `W` | `@path` to an agent, agent changes, worktrees |
| `q` | quit |

All of them: [Key reference](@/docs/keys.md).
{% </feature> %}
