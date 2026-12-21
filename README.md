# kura

A two-pane terminal file manager written in Rust, made to be used beside coding agents: Vim-like keys, previews of images, videos, PDFs and Office documents, ssh hosts in a pane, and ways to hand files to an agent and see what it changed.

[日本語](README_ja.md) · **Docs:** <https://hanafsky.com/Kura/docs/> · **Learn the keys in a game:** [kura adventure](https://hanafsky.com/Kura/adventure/)

<p align="center">
  <img src="docs/assets/kura-preview.gif" width="720" alt="kura in a terminal: the left pane lists ~/photos, and as the cursor moves down with j, the right pane previews each image and then a video's thumbnail with its duration and codec">
</p>

## Features

- **Two panes, Vim-like keys:** `j` / `k` / `h` / `l`, counts (`4j`), search with romaji for Japanese names (migemo), marks by pattern, history, bookmarks, zoxide, find files by name under a folder — [Basic usage](https://hanafsky.com/Kura/docs/basics/), [Keys](https://hanafsky.com/Kura/docs/keys/)
- **One-key copy and move** to the other pane (`c` / `m`), running in the background, with undo (`u`), bulk rename in your editor (`E`) and drag and drop — [Keys](https://hanafsky.com/Kura/docs/keys/)
- **Previews:** highlighted source, rendered Markdown, images (Kitty / Sixel / iTerm2 graphics), videos, PDF and Office documents with page turning, full screen (`f`), and a red pen (`a`) to mark up an image for an agent — [Viewer and preview](https://hanafsky.com/Kura/docs/preview/)
- **Git:** status marks, "changed only" (`M`), diffs (`D`), worktrees (`W`)
- **ssh hosts in a pane** (`S`) over SFTP, with your own `ssh` and `~/.ssh/config` — [ssh hosts](https://hanafsky.com/Kura/docs/ssh/)
- **With coding agents:** `@path` references (`Y`), the files an agent changed (`A`), what you moved for the agent (`kura log`), plans you approve. In herdr, tmux and Rex, `Y` types into the agent's pane; in Herdr.app, Orca, T3 Code and anywhere else, kura works through `kura mcp`, `kura msg` and the clipboard — [Agent terminals](https://hanafsky.com/Kura/docs/agents/#supported-ades)
- **Safety:** an AI guard limits what requests from an AI may touch — [AI and safety](https://hanafsky.com/Kura/docs/ai-safety/)
- **Config file:** keys, startup state and external commands of your own; an AI can write it for you — [Configuration file](https://hanafsky.com/Kura/docs/config/)
- **English or Japanese screen**, chosen from your locale

## Installation

**Homebrew** (macOS, Linux):

```bash
brew install hanafsky/tap/kura
```

**Install script** (macOS, Linux, WSL2; no sudo, puts `kura` in `~/.local/bin`):

```bash
curl -fsSL https://hanafsky.com/Kura/install.sh | sh
```

**cargo binstall** (the `--git` is needed: the `kura` crate on crates.io is a different project):

```bash
cargo binstall --git https://github.com/hanafsky/Kura kura
```

Building with Cargo, downloading by hand, servers without internet or sudo, the macOS Gatekeeper note, and the optional tools for previews (ffmpeg, poppler, LibreOffice) are on the [Installation](https://hanafsky.com/Kura/docs/install/) page.

## First steps

```bash
kura                 # both panes in the current directory
kura ~/src ~/Downloads
```

| Key | Action |
| --- | --- |
| `j` / `k` | Move down / up (`4j`: four rows) |
| `h` / `l` | Parent directory, or switch to the other pane |
| `Enter` | Open a folder or an archive (zip, tar, …; read-only), view a file, preview an image / video / document |
| `P` | Preview the entry under the cursor in the other pane |
| `v` | Mark / unmark |
| `c` / `m` | Copy / move to the other pane's directory |
| `r` | Rename |
| `x` | Move to the trash (asks first) |
| `u` | Undo the last file operation |
| `/` | Search |
| `Y` | Send as `@path` to a coding agent's pane (herdr, tmux, Rex), or copy it elsewhere |
| `?` | List the keys of the current mode |
| `q` | Quit |

Every key is on the [Keys](https://hanafsky.com/Kura/docs/keys/) page. To `cd` into the last directory when you quit, see [cd on exit](https://hanafsky.com/Kura/docs/shell/#cd-on-exit).

## Documentation

| Page | What is in it |
| --- | --- |
| [Installation](https://hanafsky.com/Kura/docs/install/) | All the ways to install, supported platforms, optional tools |
| [Basic usage](https://hanafsky.com/Kura/docs/basics/) | Panes, moving, marking, copying, filters, sorting, colours, bookmarks |
| [Key reference](https://hanafsky.com/Kura/docs/keys/) | Every key, mode by mode; mouse and drag and drop |
| [Viewer and preview](https://hanafsky.com/Kura/docs/preview/) | Text, Markdown, images, videos, PDF and Office, the red pen |
| [Configuration file](https://hanafsky.com/Kura/docs/config/) | Every setting, key bindings, external commands |
| [Let an AI write it](https://hanafsky.com/Kura/docs/ai-config/) | `kura agent-guide`, `kura config check` |
| [Command line and shell](https://hanafsky.com/Kura/docs/shell/) | Arguments, cd on exit, file watching |
| [Environment variables](https://hanafsky.com/Kura/docs/environment/) | Every variable kura reads |
| [ssh hosts](https://hanafsky.com/Kura/docs/ssh/) | Browsing, previewing and copying over SFTP |
| [Agent terminals](https://hanafsky.com/Kura/docs/agents/) | Supported agent terminals (herdr, Herdr.app, tmux, Rex, Orca, T3 Code), `Y`, the herdr plugin, the Claude Code hook for `A` ([Files changed by the agent](https://hanafsky.com/Kura/docs/agents/#files-changed-by-the-agent)), `kura log`, `kura msg`, `kura mcp` |
| [Approving AI plans](https://hanafsky.com/Kura/docs/ai-plans/) | `kura msg plan` and the approval screen |
| [AI and safety](https://hanafsky.com/Kura/docs/ai-safety/) | What an AI may touch through kura |
| [WSL](https://hanafsky.com/Kura/docs/wsl/) | Using kura on Windows |
| [Troubleshooting](https://hanafsky.com/Kura/docs/troubleshooting/) | Common problems and the status-line messages |

The pages are built from [`site/content/docs/`](site/content/docs/) in this repository (`*.md` in English, `*.ja.md` in Japanese).

## Supported platforms

macOS (Apple Silicon, Intel) and Linux / WSL2 (x86_64, aarch64; static musl builds that run on any distribution). Native Windows is not supported: use kura inside WSL2. Image previews use the Kitty, Sixel or iTerm2 graphics protocol when the terminal has one, and half blocks elsewhere.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in kura by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
