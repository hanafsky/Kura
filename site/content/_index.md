+++
title = "kura"
template = "index.html"

[extra]
tagline = "Two panes for the files your agents touch."
lede = "kura (蔵, a storehouse) is a two-pane file manager for the terminal, with Vim-like keys. It previews code, Markdown, images and video beside the list, diffs the two panes, and works next to coding agents: it sends @path references to them, lists the files they changed and moves between their git worktrees."
install_label = "Install with Cargo"
install_alt = "Or take a prebuilt binary for macOS, Linux or WSL2 from [GitHub Releases](https://github.com/hanafsky/Kura/releases) — see [Installation](@/docs/install.md)."
docs_cta = "Read the docs"

[[extra.rows]]
id = "readme"
name = "README.md"
[[extra.rows]]
id = "preview"
name = "preview.rs"
mark = "M"
[[extra.rows]]
id = "diff"
name = "diff/"
mark = "+"
[[extra.rows]]
id = "agents"
name = "agents/"
mark = "+"
[[extra.rows]]
id = "keys"
name = "keys.toml"
[[extra.rows]]
id = "install"
name = "install.sh"
mark = "?"
+++

{% <panel id="readme" name="README.md" screen="filer-markdown"> %}
This is kura itself, run in a pseudo-terminal and written out cell by cell (the script is in the repository: `site/tools/capture.py`). The left pane lists a git repository — `?` untracked, `+` has changes, `!` ignored — and `P` renders the README in the right pane.

- **Two panes.** `h` / `l` move between them and up to the parent directory, `y` / `p` copy from one to the other.
- **Vim-like keys.** `j` / `k` with counts (`4j`), `gg` / `G`, `/` search, `V` range selection.
- **Single binary.** Rust, ratatui and crossterm. macOS, Linux and WSL2.
{% </panel> %}

{% <panel id="preview" name="preview.rs" screen="preview-code"> %}
`P` keeps a preview of the entry under the cursor in the other pane and follows the cursor.

- **Code** with syntax highlighting, the language detected from the name or the shebang.
- **Markdown** rendered — headings, lists, tables, code blocks; `m` shows the source.
- **Images** through the Kitty, Sixel or iTerm2 graphics protocols (half blocks elsewhere).
- **Video** as a thumbnail with duration, codec and resolution (needs `ffmpeg`).

More in [Viewer and preview](@/docs/preview.md).
{% </panel> %}

{% <panel id="diff" name="diff/" screen="diff"> %}
`D` diffs the files under the two cursors — the same file in the main checkout and in an agent's worktree, say. With one file in a git repository it shows that file's changes against `HEAD`.

Names carry their git status, and anything that changed in the last 10 seconds — by kura or by an agent — is highlighted, so you see the edits land.
{% </panel> %}

{% <panel id="agents" name="agents/"> %}
kura is made to sit beside a coding agent.

- **`Y`** copies the selected files as `@path` references (`@src/main.rs`). Inside [herdr](https://herdr.dev) it types them straight into the agent's pane instead.
- **`A`** lists the files the agent edited, newest first, from a Claude Code hook.
- **`W`** lists the git worktrees of the repository and which agents work in each, and opens one.
- **`kura msg reveal <file>`** lets an agent or your editor point a running kura at a file.
- **A herdr plugin** opens kura as a pane next to your agents, and can open it in every new worktree.

See [Agent terminals](@/docs/agents.md).
{% </panel> %}

{% <panel id="keys" name="keys.toml"> %}
| key | does |
| --- | --- |
| `j` `k` `gg` `G` | move (with counts: `4j`) |
| `h` `l` | parent directory / other pane |
| `Enter` | open: directory, text viewer, image preview |
| `P` | preview beside the list |
| `v` `V` | mark / mark a range |
| `y` `p` | copy / paste |
| `x` `X` | to the trash / delete for good |
| `/` `n` `N` | search |
| `D` | diff the two panes |
| `Y` `A` `W` | `@path` to an agent, agent changes, worktrees |
| `q` | quit |

All of them: [Key reference](@/docs/keys.md).
{% </panel> %}

{% <panel id="install" name="install.sh"> %}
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

Or build it: `cargo install --git https://github.com/hanafsky/Kura`. Native Windows is not supported; use WSL2. Details in [Installation](@/docs/install.md).
{% </panel> %}
