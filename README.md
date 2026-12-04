# kura

A simple terminal-based two-pane file manager written in Rust using ratatui and crossterm.

**Docs:** <https://hanafsky.com/Kura/> — installation, every key, previews, agent terminals, WSL ([日本語](https://hanafsky.com/Kura/ja/)).

**Learn the keys in a game:** [kura adventure](https://hanafsky.com/Kura/adventure/) — tidy up a storehouse whose two shelves mirror each other, in your browser.

## Features

- Dual-pane directory listing
- Vim-like key bindings
- Image preview in the opposite pane (png, jpeg, gif, bmp, tiff, webp; heic/avif via ffmpeg), rendered with the Kitty / Sixel / iTerm2 graphics protocols when available
- Video preview: a thumbnail plus duration / codec / resolution info (requires `ffmpeg` and `ffprobe`)
- PDF and Office document (pptx, docx, xlsx, odp, …) preview with page turning (requires poppler or MuPDF, plus LibreOffice for Office documents; Quick Look on macOS shows the first page without them)
- Syntax highlighting in the text viewer and in the preview of the opposite pane (`P`), which shows images and videos in place too
- Copy or move to the other pane with one key (`c` / `m`, `F5` / `F6`), and open the same folder in both panes (`<` / `>`)
- External commands of your own (`[[commands]]` in the config file): run with a key or from the menu (`:`), with the files of both panes filled in, never through a shell
- ssh hosts in a pane (`S`): browse, preview, copy to and from the local disk, rename, delete and create folders over SFTP, using your own `ssh` and `~/.ssh/config`
- Rendered Markdown (headings, lists, quotes, tables, links, highlighted code blocks) in the text viewer and the preview (`P`); `m` (in the viewer) or `T` (for the preview) switches to the source

## Supported Platforms

| OS | Architecture | Release asset target |
| --- | --- | --- |
| macOS | Apple Silicon (arm64) | `aarch64-apple-darwin` |
| macOS | Intel (x86_64) | `x86_64-apple-darwin` |
| Linux / WSL2 | x86_64 | `x86_64-unknown-linux-musl` |
| Linux / WSL2 | aarch64 | `aarch64-unknown-linux-musl` |

The Linux binaries are statically linked against musl, so they run on any distribution, whatever its glibc, and under WSL2.

Native Windows is **not supported**. On Windows, use kura inside WSL2.

## Installation

### Homebrew (macOS, Linux)

```bash
brew install hanafsky/tap/kura
```

On Linux this needs [Homebrew on Linux](https://docs.brew.sh/Homebrew-on-Linux). `brew upgrade kura` updates it.

### Install script (no sudo)

```bash
curl -fsSL https://hanafsky.com/Kura/install.sh | sh
# or: wget -qO- https://hanafsky.com/Kura/install.sh | sh
```

[install.sh](install.sh) (POSIX `sh`) picks the archive for your OS and CPU, checks its SHA-256 and puts `kura` in `~/.local/bin`, without sudo. `KURA_VERSION=v1.5.0` pins a release, `KURA_INSTALL_DIR=DIR` picks the folder, `KURA_DOWNLOAD_URL` points at a mirror. curl and wget use your `https_proxy` / `http_proxy` (lowercase).

### A server without internet

On a PC with internet, download the archive for the server, its checksum and the script; copy them over; install from the file:

```bash
# on a PC with internet
curl -LO https://github.com/hanafsky/Kura/releases/latest/download/kura-x86_64-unknown-linux-musl.tar.gz
curl -LO https://github.com/hanafsky/Kura/releases/latest/download/kura-x86_64-unknown-linux-musl.tar.gz.sha256
curl -LO https://hanafsky.com/Kura/install.sh
scp install.sh kura-x86_64-unknown-linux-musl.tar.gz* server:

# on the server
sh install.sh --file kura-x86_64-unknown-linux-musl.tar.gz
```

The Linux builds are static, so they run on old distributions whatever their glibc. For servers without sudo, behind a proxy or without internet, see [On a company server](https://hanafsky.com/Kura/docs/install/#company-servers).

### cargo binstall

```bash
cargo binstall --git https://github.com/hanafsky/Kura kura
```

Fetches the release's prebuilt binary. The `--git` is needed: the `kura` crate on crates.io is a different project.

### Build from source with Cargo

With a Rust toolchain installed (e.g. via [rustup](https://rustup.rs/)):

```bash
cargo install --git https://github.com/hanafsky/Kura
```

This installs `kura` into `~/.cargo/bin`.

### Prebuilt binaries by hand (GitHub Releases)

Binaries are published on the [Releases page](https://github.com/hanafsky/Kura/releases). Each release has a `kura-<target>.tar.gz` archive and a matching `kura-<target>.tar.gz.sha256` checksum for every target in the table above.

Download with `curl`, verify the checksum, and extract:

```bash
# Pick your target from the table above
TARGET=aarch64-apple-darwin

curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz"
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz.sha256"

# Verify the checksum (should print "kura-<target>.tar.gz: OK")
shasum -a 256 -c "kura-${TARGET}.tar.gz.sha256"    # macOS
# sha256sum -c "kura-${TARGET}.tar.gz.sha256"      # Linux / WSL2

# Extract; the archive contains a kura-<target>/ directory
tar -xzf "kura-${TARGET}.tar.gz"

# Put the binary somewhere on your PATH
mkdir -p ~/.local/bin
mv "kura-${TARGET}/kura" ~/.local/bin/
```

Make sure `~/.local/bin` (or whichever directory you chose) is on your `PATH`.

#### macOS: binaries downloaded with a browser

Files downloaded with `curl` are not quarantined, so the steps above need nothing extra. If you downloaded the archive with a web browser instead, macOS Gatekeeper may refuse to run `kura` because it is unsigned. A dialog titled **“kura” Not Opened** says that Apple could not verify “kura” is free of malware, with the buttons **Move to Trash** and **Done**. Press **Done** (not Move to Trash), then remove the quarantine attribute from the extracted binary and run it again:

```bash
xattr -d com.apple.quarantine ~/.local/bin/kura
```

(If it prints `No such xattr`, the attribute was not set and you can ignore it.)

If `xattr` is not allowed (e.g. on a managed Mac), open System Settings → Privacy & Security and press **Open Anyway** next to “kura” was blocked, then run it again.

### ffmpeg (optional)

Video previews and HEIC/AVIF images need `ffmpeg` and `ffprobe` (both ship with the `ffmpeg` package):

```bash
# macOS (Homebrew)
brew install ffmpeg

# Debian / Ubuntu / WSL2
sudo apt install ffmpeg
```

### PDF and Office documents (optional)

PDF previews need `pdftoppm` and `pdfinfo` (poppler) or `mutool` (MuPDF). Office documents are converted to PDF with LibreOffice (`soffice`, looked up on `PATH` and at `/Applications/LibreOffice.app/Contents/MacOS/soffice`). On macOS without them, Quick Look (`qlmanage`) shows a thumbnail of the first page.

```bash
# macOS (Homebrew)
brew install poppler
brew install --cask libreoffice

# Debian / Ubuntu / WSL2
sudo apt install poppler-utils libreoffice
```

On WSL, install the Linux packages inside WSL (a Windows LibreOffice is not used), then check: `pdftoppm -v` and `soffice --version` print their versions, `Enter` on a PDF in kura shows its first page and `]` the next one, and `Enter` on a pptx shows "Converting…" and then the first page.

## Key Bindings

- `j` / `k` (or `↓` / `↑`): Move down / up within the current pane (or scroll down / up in text viewer mode). Supports numeric prefixes (e.g., `4j` or `4` then `↓` moves down 4 lines, `3k` moves up 3 lines). In text viewer mode, relative line numbers are shown beside each line to indicate how many lines to skip with a numeric prefix.
- `gg` (or `Home`): Go to the top of the file list or text viewer (equivalent to `0` prefix then `j`).
- `G` (or `End`): Go to the bottom of the file list or text viewer (equivalent to a large prefix then `j`). In the text viewer the last line stays on the bottom row when the terminal is resized, until you scroll up again.
- `PageDown` / `PageUp`: Move the file list cursor down / up one screen.
- `PageDown` / `PageUp`, `Ctrl-f` / `Ctrl-b`: Scroll the text viewer down / up one screen. `Ctrl-d` / `Ctrl-u` scroll half a screen. A numeric prefix scrolls that many (half) screens (e.g. `3` then `PageDown`). Like `j`, scrolling stops at the last line, and reaching it keeps the last line at the bottom on resize like `G`.
- `V`: Enter visual multi-selection mode (like Vim's Visual Line mode). Use `j`/`k` (or `↓`/`↑`) to select a range of entries; press `Esc` or `V` again to exit visual mode, leaving marked entries.

- **Left pane:**
  - `h` (or `←`): Go to the parent directory
  - `l` (or `→`): Switch to the right pane

- **Right pane:**
  - `h` (or `←`): Switch to the left pane
  - `l` (or `→`): Go to the parent directory

- `Enter`: Enter the selected directory, open the text viewer for a text file, or show an image / video / PDF / Office document preview in the opposite pane. Press `Enter`, `Esc` or `q` to return to the file manager.
  The text viewer highlights source code; the language is detected from the file name / extension or the first line (shebang such as `#!/usr/bin/env python3`) and shown at the bottom left of the frame. Only the first 2000 lines are highlighted (the rest is shown plain) so large files open without a pause. Files that are not valid UTF-8 cannot be opened in the viewer, and text containing NUL bytes is shown without highlighting.
  In the preview, `j` / `k` or `↓` / `↑` (with a count, e.g. `3j`) show the next / previous image or video in the list, and `gg` / `G` or `Home` / `End` the first / last one, skipping folders and other files; the cursor moves along, and the status line tells you when there is no more. Images load in the background ("Loading…" meanwhile), so keys never wait for a large image or a video thumbnail; the previous and next ones are loaded ahead, and up to 5 previews (about 128 MB) are kept until the preview is closed.
  PDF and Office documents (see [PDF and Office documents (optional)](#pdf-and-office-documents-optional)) are converted in the background ("Converting…" meanwhile; stopped after 60 seconds) and step along with images and videos. `]` / `[` or `PageDown` / `PageUp` (with a count, e.g. `3]`) show the next / previous page; the title shows the page, e.g. `3/12`. Converted pages are kept in a temporary directory per file path and modification time, so opening a file again does not convert it again; it is removed when kura exits. Office documents are converted only when shown, never ahead; LibreOffice runs with its own profile in that directory. Without the commands, `Enter` says what to install.
  `f` in the preview shows it over the whole screen (the file lists are hidden; the header, key hints and status line stay), and `f` again puts it back in the pane. `j` / `k`, `]` / `[`, the red pen `a` and the mouse wheel work the same. The next preview opens the way the last one was left; `[preview] fullscreen = true` starts kura with full-screen previews. Inside herdr, kura's pane is zoomed too while the preview covers the screen, and unzoomed afterwards unless it was zoomed before (`[preview] herdr_zoom = false` turns this off). In Herdr.app, zoom the pane yourself with `Cmd-Shift-Enter`.
- `m` in the text viewer, `T` in the file list for the preview (`P`): Switch a Markdown file (`.md`, `.markdown`) between the rendered view and its highlighted source. (In the file list this used to be `m`, which now moves to the other pane.) Markdown opens rendered; the frame's bottom left shows which view is on. In the preview the choice is kept as the cursor moves to other files, and the status line shows `No Markdown shown` when there is nothing to switch.
  The rendered view keeps the `#` marks of headings (levels 1–3 are coloured), shows list items with `•` / `◦` / `▪` or their number and indents nested lists, prefixes quotes with `│`, draws tables with box lines and columns aligned by display width (a table wider than the pane wraps), shows links as underlined text followed by the URL (images as `[image: alt]`), and highlights fenced code blocks by their language. Long lines wrap between words (Japanese between characters, without starting a row with `、` / `。`) and keep the list indent or quote bar.
- `P`: Toggle a preview of the entry under the cursor in the opposite pane. It follows the cursor as you move (`j` / `k`, search, …) while all file-list keys keep working; press `P` again to close it. Text files are shown with syntax highlighting (only the first 256 KiB is read); directories and binary files show a short note instead. Images and videos are shown in place too (a video shows its thumbnail and info). They load in the background like the `Enter` preview ("Loading…" meanwhile), so moving the cursor quickly never blocks keys; the images / videos before and after the cursor are loaded ahead, and up to 5 previews (about 128 MB, shared with the `Enter` preview) are kept until `P` is closed. `Enter` on an image switches to the `Enter` preview, which steps through images and videos only with `j` / `k`; closing it returns to the `P` preview. While the preview is open, `D` only shows `Close the preview first` in the status line, since the other pane's cursor is hidden.
- `a` in the preview (`Enter`): Red pen. Mark up the image or the page of a PDF / Office document: `h` / `j` / `k` / `l` move a red frame, `H` / `J` / `K` / `L` size it, `o` switches box / ellipse, `Enter` puts it down with a number (①②③…) and asks for a short note, `u` / `U` take marks back, and with the mouse on a left drag draws a line. `s` (or `Enter` with no frame out) saves `<name>.annotated.png` (`<name>.p3.annotated.png` for a page) next to the file — or in `.kura/annotations/` of the start folder when that folder cannot be written or the file is on an ssh host — and sends `Look at @<path> and fix the parts marked in red. ① …` to the agent like `Y` (copied outside herdr). The original is never written; `Esc` leaves, asking first when something was drawn.
- `o`: Open the selected entry with the default application (`open` on macOS), e.g. play a video in QuickTime. Works in the file list and in preview.
  On WSL the path is converted with `wslpath -w` and opened by `explorer.exe`. Set `KURA_OPENER` to use another program; it is split on whitespace and run as `<program> <args...> <path>` (e.g. `KURA_OPENER="code -r"` → `code -r <path>`).
- `e`: Open the selected file or directory in your editor (`$VISUAL`, else `$EDITOR`, else `vi`). The value is split on whitespace like `KURA_OPENER` (e.g. `EDITOR="code -w"`). kura leaves the screen while the editor runs and comes back, refreshed, when it exits. Office documents (`pptx`, `ppt`, `pptm`, `docx`, `doc`, `docm`, `xlsx`, `xls`, `xlsm`, `odp`, `odt`, `ods`, `key`, `pages`, `numbers`) and PDFs, which an editor cannot edit, are opened with the default application instead, like `o` (the status line says `Opened with the default app`).
- `v`: Toggle selection of the current entry in file manager mode. Selected entries are marked with a `*` symbol. Marks and the cursor follow the files themselves, so they stay put when the list is refreshed or re-sorted (e.g. after paste, delete, rename or sorting).
- `+` / `-`: Mark / unmark the files whose name matches a pattern typed at the bottom (folders only with a trailing `/`, as in `2024-*/`; with `;` each pattern decides for itself): `*` any characters, `?` one character, `[abc]` one of them (`[a-z]`, `[!a]`), several separated by `;` (`*.jpg;*.png`). `*` alone matches every file, `*;*/` everything. Case is ignored on macOS and Windows, not on Linux or ssh hosts. `*`: Invert the marks of every entry, folders too.
- `=`: Compare the folders of the two panes and mark what differs in both: by name (what is only on one side), modified time (also the newer file), size, or contents (read; local folders only, `Esc` stops it). The status line counts it (`Left only 3, right only 2, newer 4`); then `c` / `m` copy or move the marked entries across. Only the listed entries of the folder itself are compared, not subfolders.
- `{` / `}`: Make the active pane narrower / wider; `_` makes both equally wide again. With the mouse on, its border can be dragged too (see [Mouse](#mouse)). The widths are kept while kura runs, also when the terminal is resized; `[startup] pane_ratio` sets the start.
- `y`: Copy the current entry or all marked entries to the clipboard.
- `p`: Paste copied entries into the current directory.
- `c` / `F5`: Copy the current entry or all marked entries to the directory open in the other pane, without asking. `m` / `F6`: Move them there. Only when a name is already taken does the dialog of `p` ask (overwrite / skip / keep both). Within one filesystem a move is a rename; across filesystems, and between the local disk and an ssh host (or two hosts), the entries are copied and each source is removed only once it was copied completely (a folder only if everything in it was copied). The status line shows the result (`Moved 3 item(s) to ~/proj/docs`, or the first failure with `(moved 2, failed 1)`); both panes are re-read and the marks cleared. When both panes show the same directory, kura only says `Source and destination are the same`, and copying or moving a folder into itself is refused. While the preview (`P`) covers the other pane, `c` / `m` / `F5` / `F6` only say `Close the preview first`, like `D`. Moves to or from an ssh host show `Moving 1/2 …` as their progress. Copies and moves run in the background: kura keeps working, the status line shows the progress (`Copying 2/5 IMG_0123.jpg  Esc: cancel`), another copy started meanwhile waits its turn, and `Esc` in the file list stops the running one (see the [docs](https://hanafsky.com/Kura/docs/keys/#copy-in-progress)).
- `<`: Open the other pane's directory in the current pane. `>`: Open the current pane's directory in the other pane. Either way the focus stays where it is, and the pane that moves puts its cursor on the entry under the other pane's cursor (the first entry if it is not listed there). A directory on an ssh host is opened on the same connection. The move goes into that pane's history, so `Ctrl-o` goes back. When both panes already show the same directory the status line says `Already in the same directory`; while the preview (`P`) covers the other pane, `<` / `>` only say `Close the preview first`, like `c` / `m`.
- `Y`: Copy the current entry or all marked entries to the system clipboard as `@path` references for coding agents such as Claude Code (e.g. `@src/main.rs @"docs/my notes.md"`). Paths are relative to the directory kura was started in (paths outside it stay absolute), separated by spaces; a path containing spaces is quoted as `@"..."`.
  The text is sent with the OSC 52 escape sequence (so it works through tmux, herdr, or ssh). Because kura cannot tell whether the terminal accepted OSC 52, it is also written with `pbcopy` (macOS), `wl-copy` / `xclip` (Linux), or `clip.exe` (WSL), unless kura runs over ssh (`SSH_CONNECTION` / `SSH_TTY` / `SSH_CLIENT` set), where only OSC 52 is used. Inside tmux, enable `set -g set-clipboard on` in `~/.tmux.conf`. `KURA_CLIPBOARD` accepts `auto` (default, as above), `osc52` (OSC 52 only), or `native` (native tools only); set `KURA_AT_PATH=absolute` to always copy absolute paths.
  Inside [herdr](https://herdr.dev) (`HERDR_ENV=1` with `HERDR_SOCKET_PATH`), `Y` instead types the references into an agent pane through herdr's socket, followed by a space and without pressing Enter. Targets are the agents in kura's workspace other than kura's own pane; with several, a dialog asks which one (`j`/`k`, `Enter`: send, `Esc` / `q`: cancel). Paths are relative to that agent's working directory. Without an agent pane, `Y` copies to the clipboard as above. In Herdr.app (herdr-core, `hc`) `Y` uses the clipboard.
  With a single agent `Y` sends right away. Set `KURA_SEND_CONFIRM=always` to get the dialog for a single agent too, so a path is never typed into an agent's input by one key press (useful when some paths must not reach an outside LLM). Other values, or leaving it unset, keep the default.
- `M`: Toggle showing only entries with git changes (and directories containing them) in the current pane.
- `.`: Toggle showing hidden entries (names starting with `.`) in the current pane (shown by default). While they are hidden the pane title shows `[no hidden]`.
- `i`: Toggle hiding entries ignored by git (`.gitignore` etc.) in the current pane (only inside a git repository). While active the pane title shows `[no ignored]`. It uses the git status (`--ignored`) read when the directory was loaded, so toggling does not run git. Inside an ignored directory (such as `target/`) nothing is hidden, since everything there is ignored. `.git` is not an ignored entry, so `i` does not hide it (`.` does).
- `|`: Show only the entries whose name matches a pattern (written as for `+`), and every folder, in the current pane. The pane title shows `[mask: *.jpg]`; an empty pattern shows everything again. The mask stays when the pane moves to another folder.
  `.`, `i`, `M` and `|` can be combined. Marks on entries hidden by a filter are cleared, so hidden entries are never acted on.
- `L`: Toggle the size and modified-time columns on the right of the current pane (off by default). Sizes are short (`4.2K`, `13M`; directories show `-`) and times are `11-30 09:56` this year, `2025-03-14` before. When the pane is narrow the name comes first: the time is left out, then the size. On an ssh host the values are those read with the listing.
- `D`: Show the diff between the files under the cursors of the left and right panes (`git diff --no-index`), e.g. the same file in the main checkout and in an agent's worktree. Removed lines are red, added lines green and hunk headers (`@@`) cyan. It scrolls like the text viewer (`j` / `k`, `↓` / `↑`, numeric prefixes, `gg` / `G`, `Home` / `End`, `PageDown` / `PageUp`, `Ctrl-f` / `Ctrl-b` / `Ctrl-d` / `Ctrl-u`); `Enter`, `q` or `Esc` returns to the file list. If only the active pane's cursor is on a file inside a git repository (e.g. the other pane's cursor is on a directory), or both panes point to the same file inside a repository (e.g. right after starting kura), that file's changes against `HEAD` (`git diff HEAD`) are shown instead. When there is nothing to diff (the active cursor is on a directory, both panes point to the same file outside a repository, no differences), the reason is shown in the status line.
- `/`: Enter search mode. Type a query to jump to matching entries (case-insensitive substring). The whole list is searched from the cursor, wrapping around at the end; press Enter or Esc to exit search. Romaji also finds Japanese names (migemo): `kaigi` finds `かいぎ.txt` and `カイギ.md`, and `会議資料.pptx` too when [cmigemo](https://github.com/koron/cmigemo) is installed; see `[search] migemo` below.
- `n` / `N`: Jump to the next / previous match of the last search (wrapping around).
- `R`: Reload both panes from disk (cursor and marks stay on the same files). Useful with `KURA_WATCH=off` or when a change was missed.
- `A`: List the files the coding agent (Claude Code) changed in the current pane, newest first (see [Files changed by the agent](#files-changed-by-the-agent)). In the list, `j` / `k` or `↓` / `↑` (with numeric prefixes), `gg` / `G` or `Home` / `End`, and `PageDown` / `PageUp` move, `Enter` goes to the file in its directory (closing the list), `e` opens it in your editor (Office documents and PDFs with the default application, like `e` in the file list), `Y` copies it as an `@path` like `Y` in the file list, `R` re-reads the log, `Tab` switches to what you did (see [What you did, for AI](#what-you-did-for-ai-kura-log)), and `A`, `q` or `Esc` returns to the file list.
- `W`: List the git worktrees of the current pane's repository (`git worktree list --porcelain`) in the current pane. Each row shows the branch (or `(detached …)`), the path and, inside Herdr or Herdr.app (`hc`), the agents whose working directory is in that worktree; `*` marks the worktree the pane is in. In Herdr.app, `hc ls` reports the directory an agent was started in, so an agent that changed directory after starting is shown under that start directory's worktree (or not at all). In the list, `j` / `k` or `↓` / `↑` (with numeric prefixes), `gg` / `G` move, `Enter` opens the worktree in the current pane (closing the list), `R` reads the list again, and `W`, `q` or `Esc` returns to the file list. Outside a git repository the status line says so.
- `Ctrl-r`: Read the config file again (see [Configuration file](#configuration-file)).
- `Ctrl-o` / `Ctrl-i` (or `Tab`): Go back / forward through the directories the current pane showed, like a web browser (`Ctrl-i` and `Tab` are the same key in a terminal). Each pane has its own history of up to 100 directories, local or on an ssh host, kept until kura exits. Moving somewhere new after going back drops the directories ahead. Local directories that no longer exist are skipped. A count goes that many steps (e.g. `3` then `Ctrl-o`); at either end the status line says `No older directory` / `No newer directory`.
- `H`: List the current pane's directory history, newest first, in the current pane; `*` marks where the pane is. Directories on an ssh host show as `host:/path`, the home as `~`; local directories that no longer exist are dimmed and marked `(gone)`. In the list, `j` / `k` or `↓` / `↑` (with numeric prefixes), `gg` / `G` or `Home` / `End` move, `Enter` goes there (like pressing `Ctrl-o` / `Ctrl-i` that many times, so the directories ahead are kept; a host that is no longer connected is connected again), and `H`, `q` or `Esc` returns to the file list. A directory that cannot be opened is reported in the status line.
- `b`: Bookmark the current pane's directory, or remove its bookmark if it has one; the status line says `Bookmarked ~/foo` / `Removed bookmark ~/foo`. Directories on an ssh host can be bookmarked too (see [Bookmarks](#bookmarks)).
- `B`: List the bookmarks in the current pane, in the order they were added; `*` marks the directory the pane is in. They show like the `H` list (`host:/path`, the home as `~`, missing local directories dimmed and marked `(gone)`). In the list, `j` / `k` or `↓` / `↑` (with numeric prefixes), `gg` / `G` or `Home` / `End` move, `Enter` goes there (a host that is no longer connected is connected again), `d` removes the highlighted bookmark, and `B`, `q` or `Esc` returns to the file list. A directory that cannot be opened is reported in the status line.
- `z`: List the directories [zoxide](https://github.com/ajeetdsouza/zoxide) knows (`zoxide query --list --score`), best first, in the current pane; `*` marks where the pane is and local directories that no longer exist are dimmed and marked `(gone)`, like the `H` list. Typing narrows the list down: every word (split at spaces) must be in the path, ignoring case (romaji finds Japanese names too, as in `/`), and `Backspace` takes a character back. Since letters are typed, `↓` / `↑` or `Ctrl-n` / `Ctrl-p` move (and `Home` / `End`), `Enter` goes there, and `Esc` returns to the file list. Without zoxide the status line says `zoxide not found`. To hand the directories you move to to `zoxide add`, set `[general] zoxide_add = true` or `KURA_ZOXIDE_ADD=true` (off by default; local directories only, and only moves you make, not those asked for by `kura msg`).
- `S`: List the ssh hosts of `~/.ssh/config` in the current pane and open the chosen one there over SFTP; the first row, `Local`, brings the pane back to the local disk (see [ssh hosts](#ssh-hosts)). In the list, `j` / `k` or `↓` / `↑`, `gg` / `G` or `Home` / `End` move, `Enter` opens, and `S`, `q` or `Esc` returns to the file list.
- `:`: List the [external commands](#external-commands) of the config file in the current pane; `j` / `k` move, `Enter` runs the highlighted one, and `:`, `q` or `Esc` returns to the file list.
- `r`: Rename the selected file; an inline prompt appears at the bottom.
- `E`: Rename many entries at once: the names of the marked entries (or of every listed one) open in `$VISUAL` / `$EDITOR`, one per line. Edit them, save and quit; kura lists the changes and renames on `y`. Swaps and cycles work, nothing is replaced, and a changed line count, an empty line, a `/`, a duplicate or a name taken by another entry renames nothing. Works on ssh hosts too.
- `F`: Create a folder in the current directory; type its name at the bottom and press `Enter` (`Esc` cancels).
- `u`: Undo the last file operation of kura (`c`, `m`, `p`, `r`, `E`, `F`, `x` and plans from an AI), newest first: it says what it would undo and waits for `y`. Moves and renames go back; copies and new folders go to the Trash (unless they changed since); entries moved to the Trash come back on Linux and Windows (on macOS use Finder's Put Back). Kept while kura runs, the last 100.
- `s`: Open a sort popup to choose ordering (modified/created/size/alphabetical/extension). Modified and created dates are oldest first, size is largest first. Extension order sorts by the part after the last `.` (case-insensitive), by name within the same extension; files without an extension (including names like `.gitignore`) come first. The row `Reverse order: on/off` (or `r` in the popup) reverses the order, and the last row, `Directories first: on/off`, toggles listing directories before files (on by default); directories and files are each reversed. The order and the reverse setting are kept per pane, also when moving to another directory. The right end of the pane title shows the current order and its direction, e.g. `mtime ↓` (newest first): `↑` is ascending (A to Z, old to new, small to large), `↓` descending.
- `x`: Move the selected entry or all marked entries to the OS trash, after confirmation (`y` confirms; `n` / `Esc` / `Enter` / `q` cancel). If the trash is not available (e.g. on WSL or some Linux setups), an error is shown in the status line and nothing is deleted.
  On an ssh host, which has no trash, `x` asks for permanent deletion like `X` (the dialog says `no Trash on <host>`).
  kura cannot list or restore items in the trash. On macOS, open the Trash in Finder and drag the item back (or use "Put Back" where it is shown).
- `X`: Permanently delete the selected entry or all marked entries from disk, after a "Confirm Permanent Deletion" dialog. This cannot be undone.
- `?`: List the keys of the current mode, with the changes of the [config file](#configuration-file): keys, action name and what it does (`j` / `k` move, `?` / `q` / `Esc` go back).
- `q`: Quit the application (in the file list, also while the `P` preview is shown). In the text viewer and the `Enter` preview, `q` returns to the file list instead.

### Mouse

The mouse is off by default, so that a drag selects text in the terminal as before. `[general] mouse = true` or `KURA_MOUSE=on` turns it on (`{` / `}` / `_` change the widths either way):

- Click a file list to make that pane the active one and put the cursor on the row; double-click acts as `Enter`. In the lists (`A`, `W`, `S`, `H`, `B`, `z`, `:`, `=`, the sort menu, the agent choice of `Y`, the steps of a plan) a click chooses the row and a double click acts as `Enter`, except on the plan approval screen and the agent choice, where it only chooses.
- The wheel moves the cursor of the file list under it (1 row, the active pane stays; `[general] wheel_rows` changes it), the other lists, and scrolls the text viewer and the diff. In the `Enter` preview it shows the next / previous file, or page of a PDF / Office document; over the `P` preview, the next / previous entry. There, wheel events that follow each other within 150 ms are one step, so one flick of a trackpad does not skip many files.
- Drag the border between the panes to change their widths (each keeps at least 12 columns).
- Drag an entry (or the marked entries) onto the other pane and let go to copy or move it there (see [Drag and drop](#drag-and-drop)); a short move stays a click.
- Nothing happens while typing a name or in a dialog that asks a question.

While kura takes the mouse, a drag goes to kura instead of selecting text. Hold `Shift` while dragging to select text anyway (most terminals: kitty, WezTerm, Alacritty, Ghostty, GNOME Terminal, Windows Terminal); on macOS iTerm2 uses `Option` and Terminal.app `Fn`. `KURA_MOUSE=off` turns it off again for one run.

### Drag and drop

Drop files from Finder or another app on kura's window: the terminal pastes their paths, and kura asks whether to copy (`c` / `Enter`, the default) or move (`m`) them into the active pane's folder, or not (`Esc`); `h` / `l` (or `←` / `→`, or a click on a pane) send them to the other pane instead, which lights up, since kura cannot tell where in its window they were dropped. It works as `c` / `m`: name collisions ask, `u` takes it back, `kura log` records it, and an ssh host gets them uploaded. Pasted text is a drop only when every path in it exists; while a name is typed, a paste goes into the prompt as text. Ghostty, iTerm2, Terminal.app, kitty, WezTerm and most other terminals paste dropped files' paths, and herdr passes them on (checked with 0.9.5). Checked in Herdr.app: dropping files and folders from Finder, and dragging between the panes. Dragging from kura to other apps is not possible yet.
Over `herdr --remote` only a single image file is carried to the host, and herdr has a known issue with image drops: see [Drag and drop](https://hanafsky.com/Kura/docs/keys/#drop) in the docs.

## Color Map

- **Blue**: Directories
- **Red**: Hidden items (files or directories starting with `.`)
- **Green**: Executable files
- Others: Default color
- **Gray background, bold**: Changed in the last 10 seconds (by kura or any other program, e.g. a coding agent)
- **Underlined**: Changed since kura started

Inside a git repository, a status symbol is shown before each name: `M` modified, `A` added, `D` deleted (deleted files have no row; their directory gets `+`), `R` renamed, `U` conflicted, `?` untracked, `!` ignored, `+` directory containing changes. The current branch is shown in the status line. The status is read again whenever the listing is reloaded (moving, paste, delete, rename, or a change detected by file watching).

## Usage

```bash
cargo run
```

Video previews and HEIC/AVIF images need `ffmpeg` (see [ffmpeg (optional)](#ffmpeg-optional)); PDF and Office documents need poppler and LibreOffice (see [PDF and Office documents (optional)](#pdf-and-office-documents-optional)).

The graphics protocol is detected automatically and shown in the preview footer. To force one, set `KURA_IMAGE_PROTOCOL` to `kitty`, `sixel`, `iterm2`, or `halfblocks`. If the terminal does not tell the cell size in pixels, kura uses half blocks and says so in the footer; resizing the pane fixes it, or set `KURA_CELL_SIZE` (e.g. `12x32`). This happens in panes opened by the herdr plugin (herdr 0.9.5 gives them no pixel size until their first resize). Plugin panes inherit the environment of the herdr server, so export `KURA_CELL_SIZE` in your shell profile and restart the server (`herdr server stop`, then `herdr`). A popup cannot be resized on its own: resize the terminal window, or use `KURA_CELL_SIZE`. Windows Terminal draws Sixel images on a fixed 10x20 virtual cell, so they look coarser there than in Kitty-protocol terminals.

### Configuration file

kura reads `$XDG_CONFIG_HOME/kura/config.toml` (`~/.config/kura/config.toml`), or the file named by `KURA_CONFIG`, at startup; without one it runs with the defaults. `Ctrl-r` in the file list (`reload_config`) reads it again: a file with a mistake is not used, and a change of `[ai]` or `opener` or an added or changed external command is shown first and used only on `y`. A mistake never stops kura: the item keeps its default and the status line shows the first mistake with its line (`config.toml:12: keys.filer.c: unknown action "copy_everything" (+2 more)`). The full reference is on the [Configuration file](https://hanafsky.com/Kura/docs/config/) page.

```toml
[general]
opener = "code -r"
watch = "poll"
input_source = "off"

[preview]
image_protocol = "kitty"

[agent]
send_confirm = "always"

[startup]
sort = "mtime"
reverse = true
hidden = false
columns = true

[keys.filer]
"Q" = "quit"
"q" = "none"
"ctrl-n" = "move_down"
"F2" = "rename_start"

[keys.viewer]
"space" = "page_down"
```

| Setting | Values | Variable |
| --- | --- | --- |
| `[general] opener` | a command, e.g. `"code -r"` | `KURA_OPENER` |
| `[general] watch` | `"native"` (default) · `"poll"` · `"off"` | `KURA_WATCH` |
| `[general] input_source` | macOS input source ID (default `"com.apple.keylayout.ABC"`), or `"off"` to not switch | — |
| `[general] lang` | language of the screen: `"auto"` (default; Japanese when `LC_ALL` / `LC_MESSAGES` / `LANG` starts with `ja`) · `"en"` · `"ja"` | `KURA_LANG` |
| `[general] mouse` | `false` (default: a drag selects text in the terminal) · `true`: click, wheel and drag in kura (the variable takes `on` / `off`) | `KURA_MOUSE` |
| `[general] wheel_rows` | rows one turn of the wheel moves in a list, the text viewer and the diff, `1` to `20` (default `1`) | — |
| `[general] zoxide_add` | `false` (default) · `true`: hand the directories you move to to `zoxide add` (the variable takes `true` / `false`) | `KURA_ZOXIDE_ADD` |
| `[search] migemo` | `"auto"` (default; kana, and kanji with cmigemo) · `"kana"` · `"off"`: find Japanese names by romaji in `/` | `KURA_MIGEMO` |
| `[search] migemo_dict` | cmigemo's dictionary (default: looked for where Homebrew and Linux packages put it) | `KURA_MIGEMO_DICT` |
| `[preview] image_protocol` | `"auto"` (default) · `"kitty"` · `"sixel"` · `"iterm2"` · `"halfblocks"` | `KURA_IMAGE_PROTOCOL` |
| `[preview] cell_size` | `"12x32"` (pixels) | `KURA_CELL_SIZE` |
| `[preview] remote_max_size` | largest file fetched from an ssh host for a preview: `"64MiB"` (default), `"200MB"` or a number of bytes (above 0) | — |
| `[preview] fullscreen` | `false` (default) · `true`: open the image / video / document preview over the whole screen (`f` switches it) | — |
| `[preview] herdr_zoom` | `true` (default) · `false`: inside herdr, do not zoom kura's pane with the full-screen preview | — |
| `[agent] clipboard` | `"auto"` (default) · `"osc52"` · `"native"` | `KURA_CLIPBOARD` |
| `[agent] at_path` | `"relative"` (default) · `"absolute"` | `KURA_AT_PATH` |
| `[agent] send_confirm` | `"auto"` (default) · `"always"` | `KURA_SEND_CONFIRM` |
| `[agent] log` | a path (`~/` is the home); the hook must write the same file | `KURA_AGENT_LOG` |
| `[agent] on_done` | when an agent in herdr / Herdr.app finishes: `"notify"` (default) · `"open_changes"` (also open the `A` list) · `"off"` | — |
| `[ai] allow` / `deny` | lists of folders / patterns (`"host:/path"` for ssh); see [AI and safety](#ai-and-safety) | — |
| `[ai] claude_settings` | `true` (default) · `false`: also deny Claude Code's `Read(...)` deny rules | — |
| `[log] human_changes` | `true` (default) · `false`: log what you do to files for AI (`kura log`); see [What you did, for AI](#what-you-did-for-ai-kura-log) | — |
| `[log] private` | a list of places never written in that log (written like `[ai] deny`) | — |
| `[log] keep_days` / `keep_lines` | how long the log keeps lines: `7` days / `10000` lines (defaults) | — |
| `[startup] sort` | `"name"` · `"ext"` · `"size"` · `"mtime"` · `"ctime"` (unset: name, byte order) | — |
| `[startup] reverse` / `dirs_first` / `hidden` / `columns` | `true` / `false` (defaults `false` / `true` / `true` / `false`) | — |
| `[startup] pane_ratio` | width of the left pane in percent, `10` to `90` (default `50`) | — |

An environment variable that is set (and not empty) wins over the file.

`[keys.<mode>]` binds a key to an action, or removes its binding with `"none"`; other keys keep their defaults. Keys are written `"a"`, `"A"`, `"<"`, `"ctrl-o"`, `"F5"`, `"enter"`, `"esc"`, `"tab"`, `"space"`, `"pagedown"`, … (`Ctrl-i` arrives as `"tab"`). A key in the file wins over its default in that mode, also over `q`, `G`, the `g` of `gg` and the digits of a count; a count still applies (`3J` with `"J" = "move_down"`). Each mode is separate, only the actions below can be bound in each, and the keys of dialogs, typing and the key help cannot be changed. `?` lists the keys in effect.

| Mode (`[keys.<mode>]`) | Actions |
| --- | --- |
| `filer` (file list) | `quit` `move_down` `move_up` `page_down` `page_up` `go_top` `go_bottom` `move_left` `move_right` `open` `open_external` `open_editor` `toggle_mark` `mark_pattern` `unmark_pattern` `invert_marks` `mask` `compare_dirs` `visual_start` `yank` `paste` `copy_to_other` `move_to_other` `sync_from_other` `sync_to_other` `copy_at_paths` `delete` `delete_permanent` `rename_start` `bulk_rename` `search_start` `search_next` `search_prev` `sort_menu` `toggle_git_filter` `toggle_hidden` `toggle_ignored` `toggle_columns` `diff` `toggle_text_preview` `toggle_markdown` `refresh` `toggle_agent_changes` `toggle_worktrees` `toggle_hosts` `history_back` `history_forward` `toggle_history` `toggle_bookmark` `toggle_bookmarks` `zoxide` `make_dir_start` `undo` `command_menu` `reload_config` `narrow_pane` `widen_pane` `equal_panes` `cancel_task` `help` |
| `visual` (`V`) | `quit` `move_down` `move_up` `back` `help` |
| `viewer` (text viewer) | `quit` `move_down` `move_up` `page_down` `page_up` `half_page_down` `half_page_up` `go_top` `go_bottom` `toggle_markdown` `back` `help` |
| `diff` (`D`) | `quit` `move_down` `move_up` `page_down` `page_up` `half_page_down` `half_page_up` `go_top` `go_bottom` `back` `help` |
| `preview` (`Enter` on media) | `quit` `move_down` `move_up` `page_down` `page_up` `go_top` `go_bottom` `open_external` `annotate` `toggle_fullscreen` `narrow_pane` `widen_pane` `equal_panes` `back` `help` |
| `changes` (`A`) | `quit` `move_down` `move_up` `page_down` `page_up` `go_top` `go_bottom` `open` `open_editor` `copy_at_paths` `refresh` `toggle_agent_changes` `toggle_my_changes` `back` `help` |
| `my_changes` (`Tab` in `A`) | `quit` `move_down` `move_up` `page_down` `page_up` `go_top` `go_bottom` `open` `refresh` `toggle_agent_changes` `toggle_my_changes` `toggle_private` `back` `help` |
| `worktrees` (`W`) | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `refresh` `toggle_worktrees` `back` `help` |
| `hosts` (`S`) | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `toggle_hosts` `back` `help` |
| `history` (`H`) | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `toggle_history` `back` `help` |
| `bookmarks` (`B`) | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `toggle_bookmarks` `remove_bookmark` `back` `help` |
| `commands` (`:`) | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `command_menu` `back` `help` |
| `sort` (`s`) | `quit` `move_down` `move_up` `sort_confirm` `sort_reverse` `back` `help` |
| `compare` (`=`) | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `compare_dirs` `compare_names` `compare_times` `compare_sizes` `compare_contents` `back` `help` |

#### External commands

`[[commands]]` adds a command of your own, run with its `key` in the file list or from the menu (`:`). `run` is never handed to a shell: a string is split into words at blanks (`'...'` and `"..."` keep blanks), a list is taken as the words, and each placeholder is filled into its word, so names with spaces or quotes stay one argument. Placeholders: `{file}` (entry under the cursor), `{files}` (marked entries or the one under the cursor, one argument each), `{dir}`, `{other_dir}`, `{other_file}` (the other pane's folder and entry), `{name}`, `{stem}`, `{ext}`; `{{` / `}}` are braces. The same paths are in `KURA_FILE`, `KURA_FILES` (one per line), `KURA_DIR`, `KURA_OTHER_DIR` and `KURA_OTHER_FILE`; for a shell, write `run = ["sh", "-c", "..."]` and read them there. `mode = "terminal"` (default) hands the screen to the command and comes back when it ends, waiting for Enter only if it failed (`wait = "on_error"`; `"always"` / `"never"`); `"background"` runs it without input and shows how it ended in the status line (quitting while one runs asks first). It runs in the current pane's folder, both panes are read again afterwards, and a pane on an ssh host refuses it (`remote = "refuse"`). Only a command with `ai = true` (and `mode = "background"`) can be run by an AI, with `kura msg run <name>`; it gets only the paths its `run` uses, checked by the AI guard. See the [Configuration file](https://hanafsky.com/Kura/docs/config/#external-commands) page.

```toml
[[commands]]
name = "Zip the selection"
run = "zip -r archive.zip {files}"
key = "Z"
mode = "background"

[[commands]]
name = "Shrink the image into the other pane"
run = "magick {file} -resize 50% {other_dir}/{stem}-small.{ext}"
mode = "background"
```

#### Let an AI write it

Ask your coding agent in plain words ("select jpg files, press z and get half-size copies") and let it write the file. `kura agent-guide` prints a guide for AI agents (every setting, action and placeholder, the `[ai]` rules, examples); `kura agent-guide --install claude` installs it as a Claude Code skill (`~/.claude/skills/kura-config/SKILL.md`; `--project` for `./.claude/skills`, an existing different file is kept unless `--force`). `kura config check [FILE]` prints every mistake as `FILE:LINE: ITEM: REASON` and exits with 1 when there is one (`--json` for scripts); `kura config schema` prints a JSON Schema and `kura config path` the file kura reads. To open a directory named `config`, write `kura ./config`. See [Let an AI write it](https://hanafsky.com/Kura/docs/ai-config/).

### Command-line arguments

```
kura [OPTIONS] [LEFT] [RIGHT]
```

- `LEFT` / `RIGHT`: Directories for the left / right pane. With one path, it is used for the left pane; omitted panes start in the current directory.
- `--last-dir-path <FILE>`: On exit, write the active pane's directory to `FILE` (see below).
- `--private`: Private mode: log nothing of what you do (see [What you did, for AI](#what-you-did-for-ai-kura-log)); `KURA_LOG=off` does the same.
- `-h`, `--help` / `-V`, `--version`

### cd on exit

A program cannot change its parent shell's directory, so use a wrapper function: it runs kura with `--last-dir-path` and then `cd`s into the directory that was active when you quit.

```bash
# ~/.bashrc or ~/.zshrc
k() {
    local tmp dir
    tmp="$(mktemp)" || return
    command kura --last-dir-path "$tmp" "$@"
    dir="$(cat -- "$tmp")"
    rm -f -- "$tmp"
    if [ -n "$dir" ] && [ -d "$dir" ] && [ "$dir" != "$PWD" ]; then
        cd -- "$dir" || return
    fi
}
```

```fish
# ~/.config/fish/functions/k.fish
function k
    set -l tmp (mktemp); or return
    command kura --last-dir-path $tmp $argv
    set -l dir (cat -- $tmp)
    rm -f -- $tmp
    if test -n "$dir"; and test -d "$dir"; and test "$dir" != "$PWD"
        cd $dir
    end
end
```

### File watching

The directories shown in the two panes are watched, and the listing updates by itself when files change (cursor and marks stay on the same files). Set `KURA_WATCH` to choose how:

- unset: OS file events
- `poll`: re-scan every second, for filesystems without events (e.g. WSL2 `/mnt/c`, network drives)
- `off`: no watching (press `R` to reload)

### Files changed by the agent

`A` lists the files a Claude Code session edited. kura cannot see this by itself: a `PostToolUse` hook appends the absolute path of each file the agent edits (`Edit`, `Write`, `NotebookEdit`) to a log, one path per line, and kura reads that log. Add the hook to `~/.claude/settings.json` (all projects) or to a project's `.claude/settings.json`. It needs [`jq`](https://jqlang.org/) (`brew install jq`, `apt install jq`; on Windows `winget install jqlang.jq`) and a POSIX shell:

```json
{
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Edit|Write|NotebookEdit",
        "hooks": [
          {
            "type": "command",
            "command": "f=\"${KURA_AGENT_LOG:-${XDG_STATE_HOME:-$HOME/.local/state}/kura/agent-changes.log}\"; mkdir -p \"$(dirname \"$f\")\" && jq -r '.tool_input.file_path // .tool_input.notebook_path // empty' >> \"$f\""
          }
        ]
      }
    ]
  }
}
```

- The log is `$XDG_STATE_HOME/kura/agent-changes.log`, by default `~/.local/state/kura/agent-changes.log`. It is one file for all projects, kept outside the project so that it does not show up as an untracked file. Set `KURA_AGENT_LOG` to use another file; the hook and kura must see the same value. Every agent with the hook adds to the same log, so when an agent must be kept apart (for example one that runs on an in-house LLM only), give it and the kura you use with it their own `KURA_AGENT_LOG`; otherwise the paths it touched stay in the shared log for everyone else to read.
- kura lists only the files under the directory it was started in, newest first and each once. Only the last 1 MiB of the log is read; delete the file to start over.
- While the list is open, the log is watched (unless `KURA_WATCH=off`; press `R` then), so new edits show up by themselves. Files changed in the last 10 seconds and since kura started are highlighted like in the file list.
- Files that no longer exist stay in the list, dimmed and marked `(deleted)`; `Enter` on one goes to the directory it was in.
- Only edits made with the file tools are logged. Files changed by shell commands the agent runs (`mv`, `rm`, `sed -i`, formatters, …) are not.
- Inside herdr and Herdr.app, when an agent of kura's workspace (in Herdr.app: working in the start directory or below it) goes from `working` to `idle` / `done`, kura re-reads the panes and the list and says `<agent> finished its work (A: see the changes)`. `[agent] on_done = "open_changes"` also opens the list (only from the file list), `"off"` turns this off. See the [docs](https://hanafsky.com/Kura/docs/agents/#when-an-agent-finishes).

### What you did, for AI (`kura log`)

The other way round from `A`: kura logs what **you** do to files, so that an agent learns that a file it works on was moved or renamed instead of carrying on with the old path. Agents read it with `kura log`; add to your project's `CLAUDE.md`:

```markdown
Before you start, and when a path you use is gone, run `kura log --since 10m --under .`:
it lists the files the user moved, renamed, copied or deleted in kura.
```

- `kura log [--since 10m|2h|3d|2026-11-30T12:00:00Z] [--under DIR] [--json]` prints the changes oldest first: time (local time; UTC with `--json`), operation, old path -> new path, and which kura did it (`herdr w1 t2 p3`, `hc …` or the pid). `--under` keeps the changes whose old or new path lies in `DIR` (`.` for here, `host:/path` for an ssh host), so other projects stay out; `--json` prints one JSON object per line. To open a directory named `log`, write `kura ./log`.
- In kura, `Tab` in the `A` list shows the same changes under the start folder, newest first (`Enter` goes to the file, `p` switches private mode, `Tab` goes back).
- Logged: copies and moves (`c`, `m`, `p`), renames (`r`, `E`), new folders (`F`), the Trash (`x`), deleting for good (`X`), undo (`u`, with the group it took back) and the plans from AI you approved. One line per file, with the time, a number per kura, the result (`ok`, `failed`, `undone`), a group for the files one key moved, and who asked (`user`, or `agent` for `kura msg`). Only paths: no contents and nothing of what the status line said. Paths are real paths (links resolved), `host:/path` on an ssh host.
- Not logged: private places, never, not even hashed. They are the places of `[ai] deny`, the `Read(...)` rules of Claude Code's `permissions.deny` (yours, and those of the project each path is in, found by walking up from it), `[log] private`, and `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.config/gh` and other places of keys. An operation inside them is not logged; one out of them logs only where the file went (`from` is `<private>`), one into them only where it came from (`to` is `<private>`); deleting a private file is not logged. A settings file kura cannot read makes its project private.
- **Private mode**: started with `kura --private` or `KURA_LOG=off`, or in a private folder, kura logs nothing and the status line shows `🔒 private`. `p` in the list turns it off for that kura only (or on again); the private places stay out even then.
- One log for every kura: `$XDG_STATE_HOME/kura/human-changes.log` (by default `~/.local/state/kura/human-changes.log`, folder `0700`, file `0600`), JSON Lines. Each write takes a lock, so the lines of several kura never mix. Lines older than `[log] keep_days` (7) or beyond `[log] keep_lines` (10000) are dropped. `[log] human_changes = false` turns the log off. Undo stays inside the kura that did the operation, as before.

### ssh hosts

`S` lists the `Host` names of `~/.ssh/config` (following `Include`, without wildcard patterns). Choosing one runs `ssh -s <host> sftp` with your own `ssh`, so `ProxyJump`, keys, the agent and `ControlMaster` work as usual. kura leaves the screen while `ssh` connects, so you can type a password or accept the host key, and comes back once SFTP is ready; failures (unknown host, authentication, no SFTP subsystem) are shown in the status line. The pane title shows `<host>:<path>`; both panes on the same host share one connection. Directories on a host go into the pane's history too: `Ctrl-o` / `Ctrl-i` and the `H` list return to them, connecting again if the connection was closed. `b` bookmarks a directory on a host as `host:/path`, and choosing it in the `B` list connects the same way.

On a host you can move around, view and preview text, rename (`r`, `E`), create folders (`F`), delete (`x` / `X`, always permanent) and copy with `y` / `p` (or copy and move with `c` / `m`) to and from a local pane; `c` / `m` also work between two hosts. Copies run in the background and show `Copying 3/10 big.iso 12.3/80.0 MiB  Esc: cancel` in the status line; `Esc` in the file list stops, removing the file being copied and keeping those already done. Deleting shows `Deleting 120/3400 index.js  Esc: cancel`; `Esc` stops, and what was removed stays removed. Images, videos, PDFs and Office documents (up to 64 MiB, `[preview] remote_max_size`) are fetched into a temporary directory in the background and previewed with `Enter` / `P` like local ones; the copies are removed when kura exits. git status, diff, the editor and file watching are local only for now. See the [docs](https://hanafsky.com/Kura/docs/ssh/) for details.

### Bookmarks

Bookmarks (`b`, `B`) are kept in `$XDG_STATE_HOME/kura/bookmarks`, by default `~/.local/state/kura/bookmarks`: a text file with one directory per line, in the order they were added, which you can edit by hand. A line that is an absolute path (`/home/me/src`, or `C:\src` on Windows) is a local directory, and so is `~` or `~/...`, which stands for your home directory (`b` writes directories under the home this way and others as absolute paths; `~/src` and the same directory written as an absolute path are one bookmark); otherwise a line of the form `host:/path` (a `Host` of `~/.ssh/config`, a `:`, then an absolute path) is a directory on that ssh host. Other lines, such as blank lines or notes, are ignored and kept. kura reads the file each time you press `b` or `B`, so bookmarks added by another kura show up, and writes it to a temporary file that is then renamed over it, so a kura reading it at the same time never sees half a file.

### Controlling kura from outside (`kura msg`)

A running kura accepts commands from other programs (coding agents, scripts, your editor):

```sh
kura msg reveal src/main.rs        # show the file in the active pane, cursor on it
kura msg cd ~/project              # move the active pane to the directory
kura msg do move_down --count 3    # carry out an action (only those an AI may use)
kura msg run "Zip it"              # run a [[commands]] entry that has ai = true
kura msg state                     # what the panes show, as JSON
kura msg plan plan.json            # propose file operations for you to approve
kura msg list                      # the running kura, as JSON
```

Relative paths are resolved against the sender's working directory. The message goes to:

1. the socket given with `--socket <PATH>`, else
2. the kura in the herdr pane `--pane <PANE_ID>` or the Herdr.app terminal `--terminal <TERMINAL_ID>`, else
3. `$KURA_SOCKET` — kura sets it for the programs it starts (the editor opened with `e`, …), so they reach their own kura, else
4. inside herdr, the kura in the sender's herdr workspace and no other; inside Herdr.app, none (name it) — when it is not clear, nothing is sent and `kura msg` exits with 2, listing the kura, else
5. outside both, the most recently started kura that is still running.

`kura msg do` accepts only actions that do not delete, rename, move or overwrite files (cursor, panes, folders, marks, preview, sorting, what is shown, and `copy_to_other`); `kura msg run` only commands marked `ai = true` (background ones, given only the paths they use); `kura msg state` hides panes and entries the AI guard keeps from AI. These print one line of JSON (`{"ok":true,...}` or `{"ok":false,"error":"...","reason":"..."}`) and exit with 0 (done), 1 (refused or failed) or 2 (no kura reached). See [Agent terminals](https://hanafsky.com/Kura/docs/agents/#kura-msg) for the list of actions and the answers.

Each kura listens on `$XDG_RUNTIME_DIR/kura/kura-<pid>.sock` (or `<temp dir>/kura-<uid>/kura-<pid>.sock` when `XDG_RUNTIME_DIR` is unset); the socket is removed on exit. Views (text viewer, preview, sort menu, agent changes list) are closed first; while a prompt or dialog is open (search, rename, delete confirmation) the command is refused. kura answers after carrying out the command: when it failed or was refused, `kura msg` prints the reason and exits with a non-zero status. A command that kura cannot take within 3 seconds (e.g. while the editor started with `e` is open) is dropped and reported as timed out. The protocol is one JSON object per line (`{"cmd":"reveal","path":"/abs/path"}`), answered with `{"ok":true}` or `{"ok":false,"error":"..."}`. To open a directory named `msg`, write `kura ./msg`.

`kura msg` counts as a request from an AI and is checked by the AI guard (see [AI and safety](#ai-and-safety)).

### Approving plans from an AI (`kura msg plan`)

Instead of letting an agent move, rename, copy or trash your files itself, have it send kura a **plan** (JSON: `move`, `copy`, `rename`, `mkdir`, `trash`; never a permanent delete). kura opens an approval screen: the steps on one side, what the folder of the step under the cursor will hold afterwards (`+` new, `-` gone, `~` replaced) on the other. Steps the AI guard refuses are red and cannot be chosen; steps with a missing source, a missing folder or a taken destination are yellow and left out unless you take them (`Space`). `y` / `Enter` runs the chosen steps, `n` / `Esc` rejects the plan, and the agent gets the result of each step. `u` undoes the whole plan. See [Approving AI plans](https://hanafsky.com/Kura/docs/ai-plans/); `kura agent-guide` tells agents how to write plans.

### AI and safety

kura runs with your rights, outside any agent sandbox. So that an AI cannot use kura (`kura msg`) to carry files it may not read to where it can, kura's **AI guard** limits what requests from an AI may touch. **kura is not a sandbox for your agent:** the agent still needs its own limits (Claude Code's permission rules, its sandbox).

- An AI may only touch the folder kura was started in, its git worktrees and the folders of `[ai] allow`. ssh hosts only when `[ai] allow` names them as `host:/path`.
- Inside them, places matching `[ai] deny` or the `Read(...)` rules of Claude Code's `permissions.deny` (`~/.claude/settings.json`, `.claude/settings.json` and `.claude/settings.local.json` of the start folder) are refused.
- Paths are checked as given and as their real target (links and `..` resolved).
- A refused request does nothing; `kura msg` prints the reason and exits non-zero. The reason never names the place.
- Every request from an AI, allowed or refused, is logged to `$XDG_STATE_HOME/kura/ai-actions.log`.
- For your keys: `Y` with a denied path asks which agent to send to, and `c` / `m` / `p` from a denied place into an allowed folder warn first (`y` goes on).

See [AI and safety](https://hanafsky.com/Kura/docs/ai-safety/) for the rules.

## Herdr plugin

kura can be opened as a pane of [Herdr](https://herdr.dev/) (the TUI terminal workspace manager for coding agents), next to your agents, in the directory of the focused pane.

Install the `kura` binary first ([Installation](#installation)). The plugin does not build kura; it runs `kura` from the `PATH` of the Herdr server (make sure the folder kura is in is on it: `~/.local/bin` for the install script, `~/.cargo/bin` for Cargo; Homebrew's is usually there already). On macOS, run `kura --version` once in a terminal first: if the binary was downloaded with a browser, Gatekeeper blocks it, and from a plugin pane that only shows up as a pane that closes at once (see the macOS note under Installation). Then install the plugin (Herdr 0.9.5 or later):

```bash
herdr plugin install hanafsky/Kura
```

It provides two actions:

| Action | Opens kura |
| --- | --- |
| `kura.open` | in a split to the right of the focused pane |
| `kura.open-popup` | in a popup (90% of the terminal) over the layout |

Bind them in `~/.config/herdr/config.toml`, for example to `prefix+u`. Herdr already uses many prefix keys by default (`prefix+h`/`j`/`k`/`l` move between panes, for instance), and other plugins suggest keys of their own (herdr-file-viewer suggests `prefix+f`). `u` is free in herdr's defaults, but check the `[[keys.command]]` entries already in your config first and pick free keys:

```toml
[[keys.command]]
key = "prefix+u"
type = "plugin_action"
command = "kura.open"
description = "open kura"

[[keys.command]]
key = "prefix+shift+u"
type = "plugin_action"
command = "kura.open-popup"
description = "open kura (popup)"
```

You can also run them from the shell with `herdr plugin action invoke kura.open`. Quitting kura (`q`) closes its pane.

Notes on the popup:

- A popup receives every key, including `Esc` and the Herdr prefix, so you cannot switch panes while it is open. `Esc` does not close it; quit kura with `q`.
- A popup has no pane ID (no `HERDR_PANE_ID`) and is not part of the layout. Use the split when you want kura to stay open beside your agents.
- It does not open while another Herdr popup or modal (Settings, Copy mode) is open.

### Open kura in new worktrees (opt-in)

The plugin can also open kura whenever Herdr creates a worktree (`herdr worktree create` or the `worktree.create` socket method): it splits kura to the right of the new worktree's pane, in that worktree, without moving the focus, also when the worktree's workspace is not the focused one. This is off by default, because event hooks run for everyone who installed the plugin. To turn it on, create an empty file named `open-on-worktree-created` in the plugin's config directory:

```bash
touch "$(herdr plugin config-dir kura)/open-on-worktree-created"
```

Delete the file to turn it off again. No restart is needed.

If nothing opens, check `herdr plugin log list --plugin kura`. To try a local checkout, use `herdr plugin link /path/to/Kura` instead of `install`.
