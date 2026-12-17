+++
title = "Key reference"
description = "Every key, mode by mode, as defined in src/input.rs."
weight = 3
+++

This list follows the key tables in [`src/input.rs`](https://github.com/hanafsky/Kura/blob/main/src/input.rs). Keys are case-sensitive: `y` and `Y` do different things. These are the defaults; the [config file](@/docs/config.md) can change them, and `?` lists the keys in effect.

## Keys that work almost everywhere

| Key | Action |
| --- | --- |
| `q` | Quit kura. Not while typing (search, rename, new folder, a pattern for `+` / `-` / `|`, a red pen note) or in a dialog (delete confirmation, paste conflict, send target, the `t` copy menu), and in the text and diff viewers, the full-screen preview (`Enter` on an image, video or document), the `A` / `W` / `S` / `H` / `B` lists, the `:` command menu, the `=` compare menu and the `?` key help it closes the view instead and returns to the file list. In the file list it quits, also while the `P` preview is shown. |
| `0`–`9` | Count prefix for the next key, e.g. `4j`, `3` `↓`, `3` `PageDown`. In the file list, the text and diff viewers, the preview and the `A` / `W` / `H` / `B` lists. |
| `gg` | Go to the top (file list, viewers, lists). |
| `?` | List the keys of the current mode, with the changes of the [config file](@/docs/config.md): keys, action name and what it does. `j` / `k`, `gg` / `G`, `Home` / `End`, `PageDown` / `PageUp` move; `?`, `q`, `Esc` or `Enter` go back. Not while typing or in a dialog. |
| `G` | Go to the bottom. In the text viewer the last line then stays on the bottom row when the terminal is resized, until you scroll up. |

## File list

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Move down / up |
| `h`, `←` | Left pane: parent directory (at the top of an archive: back to the folder it is in, the cursor on it) · right pane: switch to the left pane |
| `l`, `→` | Left pane: switch to the right pane · right pane: parent directory (out of an archive too) |
| `Home` / `End` | Top / bottom (like `gg` / `G`) |
| `PageDown` / `PageUp` | Move one screen down / up |
| `Enter` | Enter the directory or the archive (zip, tar, tar.gz, …: [as a read-only folder](@/docs/preview.md#inside-archives)), open a text file in the viewer, or preview an image / video / PDF / Office document in the other pane |
| `o` | Open with the default application (`KURA_OPENER` overrides it) |
| `e` | Open in your editor (`$VISUAL`, `$EDITOR`, `vi`); Office documents and PDFs with the default application |
| `w` | Play the video in the terminal with mpv; `q` in mpv comes back to kura (see [Playing a video](@/docs/preview.md#play)) |
| `v` | Mark / unmark the entry |
| `+` / `-` | Mark / unmark the files matching a pattern (`*.jpg`; `*` for all files; `2024-*/` for folders; see [Marking](@/docs/basics.md#marking)) |
| `*` | Invert the marks |
| `=` | Compare the two folders and mark what differs (see [Compare menu](#compare-menu)) |
| `{` / `}` | Make this pane narrower / wider (with the mouse on, also by dragging; see [Mouse](#mouse)) |
| `_` | Make both panes equally wide again |
| `V` | Start a range selection ([Visual](#visual-selection)) |
| `y` | Copy the selection to kura's clipboard |
| `p` | Paste (copy) into this directory |
| `c` / `F5` | Copy the selection to the other pane's directory (no confirmation; not while the preview `P` is open) |
| `m` / `F6` | Move the selection to the other pane's directory (no confirmation; not while the preview `P` is open) |
| `<` | Open the other pane's directory in this pane (the focus stays; see [Moving](@/docs/basics.md#moving)) |
| `>` | Open this pane's directory in the other pane (the focus stays) |
| `Y` | Copy the selection as `@path` references, or send them to an agent in herdr, tmux or Rex (see [Supported agent terminals](@/docs/agents.md#supported-ades)), or to Claude Code connected with [`/ide`](@/docs/agents.md#claude-ide) |
| `C` | Copy the selection to the system clipboard as files, to paste in Finder, Explorer, Slack or a mail (see [Copying files to other apps](@/docs/basics.md#copy-files)) |
| `t` | Copy the names, relative paths or full paths of the selection to the system clipboard as text, one per line (see [Copying names and paths](#copy-names)) |
| `x` | Move the selection to the trash (asks first). On an ssh host, which has no trash, it asks to delete permanently like `X` (the dialog says `no Trash on <host>`) |
| `X` | Delete the selection permanently (asks first) |
| `r` | Rename |
| `E` | Rename the marked entries (or every listed one) in `$VISUAL` / `$EDITOR` (asks first; see [Bulk rename](#bulk-rename)) |
| `F` | New folder (type its name, `Enter`) |
| `u` | Undo the last file operation (asks first; see [Undo](#undo)) |
| `/` | Search |
| `n` / `N` | Next / previous match of the last search |
| `s` | Sort menu |
| `P` | Toggle the preview of the entry under the cursor in the other pane (an archive: the list of its contents) |
| `T` | Switch a Markdown preview (`P`) between rendered and source (was `m`), an HTML one between the image and the text (see [HTML files](@/docs/preview.md#html)) |
| `.` | Hidden entries: show all · hide dot files and `[startup] hide` · back (see [Filters](@/docs/basics.md#filters)) |
| `i` | Toggle entries ignored by git |
| `M` | Toggle "changed only" (git) |
| `\|` | Show only the names matching a pattern, and the folders (empty: show all; see [Filters](@/docs/basics.md#filters)) |
| `L` | Toggle the size and modified-time columns |
| `I` | Add up the size of the folder under the cursor, or of the marked folders, in the background (see [Size and date columns](@/docs/basics.md#size-and-date-columns)); `Esc` stops it |
| `D` | Diff the files under the two cursors (or one file against `HEAD`) |
| `R` | Reload both panes |
| `A` | List the files the coding agent changed |
| `W` | List the git worktrees |
| `S` | List the ssh hosts, to open one in this pane (see [ssh hosts](@/docs/ssh.md)) |
| `Ctrl-r` | Read the config file again (see [Configuration file](@/docs/config.md#reading-it-again)) |
| `Ctrl-o` | Back to the previous directory of this pane, skipping local ones that no longer exist or do not answer (see [Moving](@/docs/basics.md#moving)) |
| `Ctrl-i`, `Tab` | Forward again (in a terminal `Ctrl-i` and `Tab` are the same key) |
| `H` | List this pane's directory history, to go back to one |
| `b` | Bookmark this pane's directory, or remove its bookmark (see [Moving](@/docs/basics.md#moving)) |
| `B` | List the bookmarks, to go to one |
| `z` | List the directories zoxide knows, to go to one (see [zoxide list](#zoxide-list)) |
| `f` | Find files and folders by name under this pane's directory, and go to one (see [Finding files](#find-list)) |
| `:` | List the external commands of the config file and kura's own (`t`), to run one |
| `q` | Quit |

## Mouse {#mouse}

The mouse is off by default, so that a drag selects text in the terminal. `[general] mouse = true` or `KURA_MOUSE=on` turns it on (see [Configuration file](@/docs/config.md#general)); `{` / `}` / `_` change the widths either way.

| Mouse | Action |
| --- | --- |
| Click a file list | Make that pane the active one and put the cursor on the row |
| Double-click a row | Same as `Enter`: open the entry; in a list, go there or run it. On the plan approval screen and the agent choice of `Y` it only chooses the row |
| Click a row of a list | Choose it: `A`, `W`, `S`, `H`, `B`, `z`, `f`, `:`, `=`, the sort menu, the agent choice of `Y` and the steps of a plan |
| Wheel over a file list | Move that pane's cursor 1 row (the active pane stays; `[general] wheel_rows` changes how many) |
| Wheel in the other lists, the text viewer and the diff | Move or scroll 1 row (`[general] wheel_rows`) |
| Wheel in the preview (`Enter`, also over the whole screen) | Next / previous image, video or document; the pages of a PDF or Office document. Wheel events within 150 ms of each other are one step (here and over the `P` preview), so one flick of a trackpad does not skip many |
| Wheel over the `P` preview | Next / previous entry of the file list |
| Drag an entry onto the other pane | Copy or move it there: a menu asks (see [Drag and drop](#drop)). With marks, the marked entries go. The other pane's border lights up while the entry is over it; a short move stays a click |
| Drag over text in the `P` preview, the text viewer or the diff | Choose characters, across rows and lines (shown reversed), and copy them when you let go, the way `t` copies names (`KURA_CLIPBOARD`). See [Selecting text](#select-text) |
| Drag the border between the panes | Change their widths, also with the `P` preview and the `Enter` preview. Each pane keeps at least 12 columns, and the share is kept when the terminal is resized (while kura runs; `[startup] pane_ratio` sets the start). `{` / `}` / `_` do the same from the keyboard |

The mouse does nothing while a name is typed (search, rename, new folder, pattern) or a dialog asks a question.

{{ <clip name="mouse" lang="en" /> }}

### Selecting text {#select-text}

While kura takes the mouse, a drag goes to kura instead of selecting text in the terminal. In the text of the `P` preview, the text viewer and the diff viewer, kura selects it itself: press the left button on the text and drag. The characters from where you pressed to where the mouse is are shown reversed, across rows and lines; letting go copies them to the clipboard, and the status line says how many. Only the text is copied: not the line numbers, the border, the other pane or the indent of a wrapped Markdown list; lines are separated by line breaks, and a line wrapped on the screen stays one line. A wide character (Japanese, for one) is taken whole, even from its right half. A move of less than 2 cells (across plus down) stays a click, as before, and the clipboard is kept.

- The selection stops at the edge of the text; it does not scroll. Scrolling, the next entry, the file read again, `m` or a resize drop it, and nothing is copied: an old selection never copies new text. Any key drops it too.
- What is copied is the text as it is in the file (rendered Markdown: as shown; `m` shows the source). Tabs are not shown in these views, but are copied when they lie inside the selection.
- At most 64 KiB is copied at once (some terminals take no more through OSC 52); a longer selection is not copied at all, and the status line says so.
- It goes the way `t` goes: OSC 52 and/or the system's clipboard tools (`KURA_CLIPBOARD`).

**The terminal's own selection.** Hold `Shift` while dragging to select text in the terminal anyway: this works in most terminals (kitty, WezTerm, Alacritty, Ghostty, GNOME Terminal, Windows Terminal, Rio). Copy it the terminal's way: `Ctrl+Shift+C` in Rio and most terminals on Linux, `Ctrl+C` in Windows Terminal. It takes whole rows of the screen, so the other pane, the border and the line numbers come too, and the sidebar or the other panes of herdr or tmux. On macOS, iTerm2 uses `Option` (⌥) and Terminal.app `Fn` (or turn off View > Allow Mouse Reporting there). `KURA_MOUSE=off` turns the mouse off again for one run.

## Drag and drop {#drop}

**From Finder or another app.** Drop files on kura's window: the terminal pastes their paths, and kura asks what to do with them. They go into the active pane's folder at first; `h` / `l` (or `←` / `→`, or a click on a pane) choose the other pane, whose border lights up and whose folder the menu's title names.

| Key | Action |
| --- | --- |
| `c` / `Enter` | Copy them here (the default) |
| `m` | Move them here |
| `o` | Open the folder they are in, in this pane, without taking them in (dropped from outside) |
| `h` / `l` | Into the left / right pane's folder (dropped from outside) |
| `Esc` / `q` | Cancel |

`j` / `k` and `↓` / `↑` move in the menu, and a click chooses a row. Copying and moving work as `c` / `m`: a name already taken asks Overwrite / Skip / Keep both, `u` takes it back, and it is in `kura log`. On an ssh host the files are uploaded. A file moved into the folder it is in, and a folder dropped into itself, are refused; a file copied into its own folder is kept as `name (copy)`.

`o` leaves the files where they are: the pane opens the folder of the first one, with the cursor on it, like "Show in Finder" (so a dropped folder is selected in its parent; `Enter` goes in). The others in that folder are marked, ready for `c`, `m`, `d` and the like; those in other folders are left out, and the status line counts them. If the first one is hidden by a filter (a dot file, `[startup] hide`), the cursor goes to the next one shown, and the status line says both. A pane on an ssh host or inside an archive switches to the local files, as the files dropped are local; `Ctrl-o` goes back.

Pasted text counts as a drop only when every path in it exists (absolute paths or `file://` URLs; escaped with `\`, quoted, or one per line). Under WSL, Windows paths dropped from Windows apps count too (`C:\…` as `/mnt/c/…`, `\\wsl.localhost\<distro>\…` as `/…`; see [WSL](@/docs/wsl.md#drop-from-windows)). Other text pasted on the file list is not run as keys. While a name is typed (search, rename, new folder, pattern, a note of the red pen, the `z` and `f` lists), a paste goes into the prompt as text, also for dropped files (line breaks are left out).

**Between the panes.** With the mouse on, drag an entry onto the other pane and let go: the same menu asks. With marks, all marked entries go.

Terminals that paste the paths of dropped files: Ghostty, iTerm2, Terminal.app, kitty, WezTerm and most others. herdr passes the paste on to kura (checked with herdr 0.9.5). Checked in Herdr.app: dropping files and folders from Finder, and dragging between the panes. kura cannot tell where in its window the files were dropped: they go to the active pane unless you choose the other one in the menu. Dragging from kura to other apps is not possible yet.

**With `herdr --remote <host>`.** The panes run on the host, and so does kura in them. Of what is dropped from Finder, herdr carries over a single image file only (png, jpg / jpeg, gif, webp or bmp, up to 16 MiB): it copies the file to the host and pastes the path of the copy there, which kura takes as a drop. The copy is named `client-…-clipboard-….png` (or `.jpg`, …), in the folder `herdr-clipboard-images-<uid>` of the host's temporary folder (usually `/tmp`), and herdr deletes it when you detach from the host: copy or move it into your project right away and rename it there. Other files, and several files dropped at once, arrive as their paths on your computer, which the host does not have, so kura does not take them as a drop (nor runs them as keys). To upload such files, use a kura on your computer instead: open the host in a pane with `S` (see [ssh hosts](@/docs/ssh.md)) and drop them on it. (Read from the source of herdr 0.9.5.)

For Herdr.app, [a report in herdr's discussion #6137](https://github.com/herdrdev/herdr/discussions/6137) says that files dropped on a terminal of a remote machine are put in a hidden folder on that machine, in that report `~/.local/state/herdr-core/default/files/t1/`. If so, open that folder in kura to move them into the project.

**A known herdr issue.** In a local herdr session on macOS, an image file dropped from Finder may not reach the pane at all, while other files do ([herdr issue #4315](https://github.com/herdrdev/herdr/issues/4315), open; reported with herdr 0.8.2 and 0.9.1). The workaround given there also works with kura: copy the file's path in Finder (`⌥⌘C`) and paste it into kura, where a pasted path that exists counts as a drop.

## Copying names and paths {#copy-names}

After `t` (also in the `:` menu): copy the selection to the system clipboard as text, one entry per line, as it is (no `@`, no quotes, unlike `Y`).

| Key | Copies | Example |
| --- | --- | --- |
| `n` / `Enter` | Name | `report 2024.xlsx` |
| `r` | Relative path: from the folder kura was started in, like `Y` (inside an archive through it: `a.zip/dir/f.txt`); outside it, or on an ssh host, the full path | `docs/report 2024.xlsx` |
| `f` | Full path: the absolute path; `host:/path` on an ssh host; inside an archive the path goes on through it | `/home/me/proj/docs/report 2024.xlsx`, `web:/srv/a.txt`, `/home/me/a.zip/dir/b.txt` |
| `Esc` / `q` | Cancel | |

`j` / `k` and `↓` / `↑` move in the menu, `Enter` copies the highlighted row, and a double click chooses a row. Each row shows what it copies (the first entry). The clipboard is written as for `Y` (`KURA_CLIPBOARD`: OSC 52 and the native tools), but never sent to an agent, also in a [supported agent terminal](@/docs/agents.md#supported-ades). It works on ssh hosts and inside archives too. The marks are cleared after a copy. Several entries are not copied when one of them has a line break in its name (the lines would no longer be one entry each); the status line names it. One such entry alone is copied as it is.

## Visual selection

After `V` in the file list.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Extend the range down / up (with a count: `4j`) |
| `V` / `Esc` | Leave visual mode; the range stays marked |

## Text viewer

After `Enter` on a text file.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Scroll down / up one line |
| `PageDown` / `PageUp`, `Ctrl-f` / `Ctrl-b` | Scroll one screen |
| `Ctrl-d` / `Ctrl-u` | Scroll half a screen |
| `gg` / `G`, `Home` / `End` | Top / bottom |
| `m` | Markdown: switch between rendered and source; HTML: back to the image |
| `Enter` / `Esc` / `q` | Back to the file list |

## Diff viewer

After `D`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `PageDown` / `PageUp`, `Ctrl-f` / `Ctrl-b` / `Ctrl-d` / `Ctrl-u`, `gg` / `G`, `Home` / `End` | Scroll, as in the text viewer |
| `Enter` / `Esc` / `q` | Back to the file list |

## Image and video preview

After `Enter` on an image, a video or a document.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Next / previous image, video or document in the list (with a count: `3j`) |
| `gg` / `G`, `Home` / `End` | First / last image, video or document in the list |
| `]` / `[`, `PageDown` / `PageUp` | Next / previous page of a PDF or Office document, or slide of an HTML deck (with a count: `3]`) |
| `o` | Open with the default application |
| `w` | Play the video in the terminal with mpv (see [Playing a video](@/docs/preview.md#play)) |
| `a` | Red pen: mark up the image or page and send it to the agent (see [Red pen](@/docs/preview.md#red-pen)) |
| `f` | Over the whole screen / back in the pane (see [Full screen](@/docs/preview.md#full-screen)) |
| `r` / `R` | Turn the image 90° clockwise / counterclockwise; the file is not changed (see [Rotating](@/docs/preview.md#rotate)) |
| `+` / `-` / `=` | Zoom the image in / out / back to the whole image (see [Zoom](@/docs/preview.md#zoom)) |
| `H` / `J` / `K` / `L` | Move the zoomed view left / down / up / right |
| `T` | An HTML file: open its text in the viewer (`m` there comes back; see [HTML files](@/docs/preview.md#html)) |
| `{` / `}` / `_` | Make the file list narrower / wider / as wide as the preview |
| `Enter` / `Esc` / `q` | Back to the file list |

## Agent changes list

After `A`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G`, `Home` / `End` | Move |
| `PageDown` / `PageUp` | Move one screen down / up |
| `Enter` | Go to the file in its directory (closes the list) |
| `e` | Open the file in your editor (Office documents and PDFs with the default application) |
| `Y` | Copy / send the file as `@path` |
| `R` | Read the log again |
| `Tab` | Show what you did instead ([`kura log`](@/docs/agents.md#what-you-did-kura-log)); `Tab` again comes back |
| `A` / `q` / `Esc` | Back to the file list |

## Worktree list

After `W`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G` | Move |
| `Enter` | Open the worktree in the current pane (closes the list) |
| `R` | Read the list again |
| `W` / `q` / `Esc` | Back to the file list |

## ssh host list

After `S`. The first row, `Local`, brings the pane back to the local directory it was in.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G`, `Home` / `End` | Move |
| `Enter` | Open the host (or `Local`) in the current pane (closes the list) |
| `S` / `q` / `Esc` | Back to the file list |

## History list

After `H`. The directories this pane showed, newest first, also before kura last started (see [The history across restarts](@/docs/basics.md#history-file)); `*` marks where the pane is. Directories on an ssh host show as `host:/path`, the home as `~`; local ones that no longer exist are dimmed and marked `(gone)`, those being checked `(checking)`, those that do not answer within 2 seconds dimmed and marked `(no reply)`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G`, `Home` / `End` | Move |
| `Enter` | Go to the directory in the current pane (closes the list). Like `Ctrl-o` / `Ctrl-i` pressed that many times: the directories ahead are kept. A host that is no longer connected is connected again |
| `H` / `q` / `Esc` | Back to the file list |

## Bookmark list

After `B`. The bookmarked directories in the order they were added; `*` marks the one the pane is in. Directories on an ssh host show as `host:/path`, the home as `~`; local ones that no longer exist are dimmed and marked `(gone)`, those being checked `(checking)`, those that do not answer within 2 seconds dimmed and marked `(no reply)`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G`, `Home` / `End` | Move |
| `Enter` | Go to the directory in the current pane (closes the list). A host that is no longer connected is connected again |
| `d` | Remove the highlighted bookmark |
| `B` / `q` / `Esc` | Back to the file list |

## zoxide list

After `z`. The directories [zoxide](https://github.com/ajeetdsouza/zoxide) knows (`zoxide query --list --score`), best first; `*` marks the one the pane is in and local ones that no longer exist are dimmed and marked `(gone)`, those being checked `(checking)`, those that do not answer within 2 seconds dimmed and marked `(no reply)`. Typing narrows the list down: every word (split at spaces) must be in the path, ignoring case (romaji finds Japanese names too, as in `/`). Letters, digits and `q` are typed, so the list has keys of its own, which the config file cannot change. Without zoxide the status line says `zoxide not found` and nothing opens. To teach zoxide the directories you move to in kura, see [`zoxide_add`](@/docs/config.md#general).

| Key | Action |
| --- | --- |
| characters | Narrow the list down (shown in the title) |
| `Backspace` | Take the last character back |
| `↓` / `↑`, `Ctrl-n` / `Ctrl-p`, `Home` / `End` | Move |
| `Enter` | Go to the directory in the current pane (closes the list) |
| `Esc` | Back to the file list |

## Finding files {#find-list}

After `f`. The files and folders under the pane's directory, found by name at any depth. The list fills while the folders are still being read, and you can type at once. The best matches come first: the whole name, then names that start with what was typed, then the rest; among these, the less deep first. The folder each one is in follows its name.

Every word (split at spaces) must be in the name, ignoring case; romaji finds Japanese names too, as in `/`. A word with a `/` is looked for in the path from the directory searched: `docs/ plan` finds `plan` somewhere under a folder whose name ends in `docs`, `/docs/ plan` only under one named `docs`.

| Key | Action |
| --- | --- |
| characters | Narrow the list down (shown in the title) |
| `Backspace` | Take the last character back |
| `↓` / `↑`, `Ctrl-n` / `Ctrl-p`, `Home` / `End` | Move |
| `Enter` | Open the folder it is in, in the current pane, with the cursor on it (closes the list) |
| `Ctrl-r` | Read the folders again, for the same words |
| `Esc` | Back to the file list; a search still running stops |

These keys cannot be changed in the config file (`f` itself can: the action is `find`).

The status line counts what was looked at and what matches, and says what is missing from the list:

- **Left out:** `node_modules`, `.git`, `target`; for Python `__pycache__`, `.tox`, `.mypy_cache`, `.pytest_cache`, `.ruff_cache`, and `.venv` / `venv` when they hold a `pyvenv.cfg`; for Julia `packages`, `artifacts`, `compiled` and `registries` of `~/.julia` (or of the depots in `JULIA_DEPOT_PATH`); on macOS `~/Library`. If the pane is inside one of them, it is searched.
- **Hidden files** follow what the pane shows (`.`), `[startup] hide` too.
- **Not entered:** symbolic links, other disks (volumes and shares mounted below), and on macOS folders that are only in iCloud, so that nothing is downloaded. They are listed themselves.
- **Folders that cannot be read** are counted, and the search goes on.
- **Limits:** a search stops at 2,000,000 entries or 100 MiB of names, and says that it is not everything. The list shows the first 1,000 matches.

What was found stays in memory until you search another directory or quit; nothing is written to the disk. `f` in the same directory shows it at once, as it was then; `Ctrl-r` searches again. Local directories only: not on an ssh host or inside an archive. `kura msg` and `kura mcp` cannot use it.

## Command menu

After `:`. The [external commands](@/docs/config.md#external-commands) of the config file, with their keys, then kura's own: Copy names / paths (`t`).

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G`, `Home` / `End` | Move |
| `Enter` | Run the highlighted command (closes the menu) |
| `:` / `q` / `Esc` | Back to the file list |

## Undo

After `u` the status of what would be undone is shown (`Undo: Moved 3 item(s) to ~/docs? (y/n)`). `y` undoes it, any other key keeps it. kura remembers its own file operations while it runs (the last 100): `c`, `m`, `p`, `r`, `E`, `F`, `x` and plans from an AI, each as one step.

- Moves and renames are moved back, unless something took the old place meanwhile.
- Copies and new folders go to the Trash, unless they changed since (their entries, size or the times of the files in them). On an ssh host, which has no Trash, they are kept.
- Entries moved to the Trash come back where the OS lets kura do it (Linux, Windows). On macOS kura cannot take things out of the Trash: use Finder's Put Back.
- An entry that replaced another (overwrite in the paste dialog) can be undone, but the replaced one is gone: the question says so.
- What cannot be undone is reported and dropped from the list, so older steps can still be undone.

## Plan approval screen

A plan sent by an AI (`kura msg plan`, see [Approving AI plans](@/docs/ai-plans.md)).

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G`, `Home` / `End`, `PageDown` / `PageUp` | Move between the steps |
| `Space` | Choose the step / leave it out (refused steps cannot be chosen) |
| `y` / `Enter` | Run the chosen steps |
| `n` / `q` / `Esc` | Reject the plan; while it runs, stop it |

## New folder

After `F`. Every key types into the name, `Backspace` deletes, `Enter` creates the folder, `Esc` cancels.

## Pattern prompt

After `+`, `-` or `|` (see [Marking](@/docs/basics.md#marking) and [Filters](@/docs/basics.md#filters)). Every key types into the pattern, `Backspace` deletes, `Enter` marks, unmarks or sets the mask (an empty mask shows everything again), `Esc` cancels.

## Copy in progress

Copies and moves (`c`, `m`, `p`, dropped files) run in the background: kura keeps working meanwhile, `kura msg` and `kura mcp` included. The status line shows the progress: `Copying 3/10 big.iso 12.3/80.0 MiB  Esc: cancel` to or from an ssh host, `Copying 2/5 IMG_0123.jpg  Esc: cancel` on this machine (each file is copied whole, so a large file is not cut short); a move says `Moving …` instead. A copy started meanwhile waits its turn (`(+1 queued)`), and an error stays in front of the progress. A pane showing a folder being written is re-read at most once a second meanwhile, without its git status; both panes are re-read in full when the task ends.

- `Esc` in the file list stops the running copy; those waiting go on. What was copied stays (and `u` can undo it); of a folder copied only in part, what the copy made is removed (a file you put there meanwhile stays).
- Until a copy is done, what it reads or writes cannot be deleted, renamed or moved (`Busy: a is being copied, moved or deleted`); nothing can be made, edited, pasted or run with a command inside what it writes; and `u` and approving a plan wait (`Wait until the copy, move or deletion finishes`). A move to another disk removes only what it copied: an entry that appeared in a moved folder meanwhile, or a file edited after it was copied, stays there, and you are told. `u` then puts what went back beside what stayed (a file at both places is left at both, and named). On an ssh host times are told to the second, so a file edited within the same second as its copy may go unnoticed.
- While a copy uses an ssh host, other requests to that host take turns with it; if the copy holds the host for more than 2 seconds (it stopped answering), they give up with `Busy: a copy is using this host; try again when it is done` instead of holding kura up. If the connection goes in the middle of a file, the message names the unfinished file left on the host.
- Each file is written under a hidden name (`.name.kura-part-…`) and gets its name when it is complete. Quitting asks first and cancels the copies; what they did is recorded. If a copy is still inside a large file after 6 seconds, kura quits anyway and says which unfinished part file is left.

Deleting and comparing run in the background the same way, in the same line of tasks:

- `x` moves to the Trash item by item (`Moving to Trash 3/40 photo.jpg  Esc: cancel`); `Esc` stops before the next item, and what went is recorded (`u` puts it back).
- `X` (and `x` on an ssh host) counts what is to go, then removes it entry by entry (`Deleting 120/3400 index.js  Esc: cancel`); `Esc` stops, what was removed stays removed.
- What is being deleted is in use like what is being copied (`Busy: …`).

## Comparing contents in progress

`=` by contents reads the files in the background (`Comparing 3/10 big.iso 12.3/80.0 MiB  Esc: cancel`) and marks what differs once it is done. `Esc` in the file list stops it and leaves the marks as they were; if a pane went to another folder meanwhile, nothing is marked. Meanwhile the two folders cannot be changed by deleting, renaming or moving what is in them (`Busy: a is being read for a comparison (=)`), and `u` and approving a plan wait (`Wait until the comparison (=) finishes`).

Adding up folders (`I`) runs in the background too, but on its own, outside this line of tasks, and changes nothing: `Esc` stops it first, and a second `Esc` cancels the running task.

The git status of a folder is read in the background too (see [Colours and marks](@/docs/basics.md#colours-and-marks)). One taking longer than a second shows in the status line; while no task runs, `Esc` stops it.

## Sort menu

After `s`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Move |
| `Enter` | Sort by the row, or toggle "Reverse order" / "Directories first" |
| `r` | Reverse the order |
| `Esc` | Close |
| `q` | Quit kura |

## Compare menu

After `=`. See [Comparing the two folders](@/docs/basics.md#comparing-the-two-folders).

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G`, `Home` / `End` | Move |
| `Enter` | Compare the highlighted way and mark |
| `n` / `t` / `s` / `c` | Compare by name / modified time / size / contents and mark |
| `=` / `Esc` / `q` | Close |

## Send target dialog

When `Y` in herdr, tmux or Rex (see [Supported agent terminals](@/docs/agents.md#supported-ades)) finds more than one agent (or `KURA_SEND_CONFIRM=always`).

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Choose the agent |
| `Enter` | Send |
| `Esc` / `q` | Cancel |

## Search and rename prompts

| Key | Search (`/`) | Rename (`r`) |
| --- | --- | --- |
| Characters | Type the query; the cursor jumps to the first match from the cursor (romaji finds Japanese names too, see [`[search]`](@/docs/config.md#search)) | Type the new name |
| `Backspace` | Delete a character | Delete a character |
| `Enter` | End the search | Rename |
| `Esc` | End the search | Cancel |
| Other keys (arrows, …) | Search again from the cursor | Ignored |

## Bulk rename {#bulk-rename}

`E` writes the names of the marked entries (without marks, of every entry listed; entries hidden by `.` or by the mask are left out) into a temporary file, one per line, and opens it in `$VISUAL` / `$EDITOR` (else `vi`). Change the lines you want, save and quit. kura then lists the changes (`a → b`) and asks:

| Key | Action |
| --- | --- |
| `y` / `Y` | Rename |
| Any other key | Cancel |

- Nothing is renamed, with the reason in the status line, when the number of lines changed, a line is empty, a name has `/` (or is `.` / `..`), two lines give the same name, or a new name is taken by another entry of the folder (hidden ones too). Quitting the editor with an error renames nothing either.
- Swaps (`a → b`, `b → a`) and cycles work: every entry is first moved to a temporary name (`.kura-rename-…`) in the same folder, then to its new name. Nothing is ever replaced.
- If a rename fails midway, the entries not renamed yet go back to their names and the status line says what was renamed and what failed.
- It works on an ssh host too. `u` undoes the whole rename as one step.
- An AI cannot ask for it (`kura msg`, external commands).

## Delete confirmation

After `x` or `X`.

| Key | Action |
| --- | --- |
| `y` / `Y` | Delete (or move to the trash) |
| `n` / `N` / `q` / `Esc` / `Enter` | Cancel |

## Paste conflict

When a name pasted (`p`), copied (`c`) or moved (`m`) already exists.

| Key | Action |
| --- | --- |
| `o` / `O` | Overwrite this item / all remaining |
| `s` / `S` | Skip this item / all remaining |
| `b` / `B` | Keep both: this item / all remaining |
| `Esc` | Cancel the paste (copy / move) |
