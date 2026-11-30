+++
title = "Key reference"
description = "Every key, mode by mode, as defined in src/input.rs."
weight = 3
+++

This list follows the key tables in [`src/input.rs`](https://github.com/hanafsky/Kura/blob/main/src/input.rs). Keys are case-sensitive: `y` and `Y` do different things.

## Keys that work almost everywhere

| Key | Action |
| --- | --- |
| `q` | Quit kura. Not while typing (search, rename) or in a dialog (delete confirmation, paste conflict, send target), and in the diff viewer and the `A` / `W` lists it closes the view instead. |
| `0`–`9` | Count prefix for the next key, e.g. `4j`, `3` `↓`, `3` `PageDown`. In the file list, the text and diff viewers, the preview and the `A` / `W` lists. |
| `gg` | Go to the top (file list, viewers, lists). |
| `G` | Go to the bottom. In the text viewer the last line then stays on the bottom row when the terminal is resized, until you scroll up. |

## File list

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Move down / up |
| `h`, `←` | Left pane: parent directory · right pane: switch to the left pane |
| `l`, `→` | Left pane: switch to the right pane · right pane: parent directory |
| `Home` / `End` | Top / bottom (like `gg` / `G`) |
| `PageDown` / `PageUp` | Move one screen down / up |
| `Enter` | Enter the directory, open a text file in the viewer, or preview an image / video in the other pane |
| `o` | Open with the default application (`KURA_OPENER` overrides it) |
| `e` | Open in your editor (`$VISUAL`, `$EDITOR`, `vi`) |
| `v` | Mark / unmark the entry |
| `V` | Start a range selection ([Visual](#visual-selection)) |
| `y` | Copy the selection to kura's clipboard |
| `p` | Paste (copy) into this directory |
| `Y` | Copy the selection as `@path` references, or send them to an agent in herdr |
| `x` | Move the selection to the trash (asks first) |
| `X` | Delete the selection permanently (asks first) |
| `r` | Rename |
| `/` | Search |
| `n` / `N` | Next / previous match of the last search |
| `s` | Sort menu |
| `P` | Toggle the preview of the entry under the cursor in the other pane |
| `m` | Switch a Markdown preview (`P`) between rendered and source |
| `.` | Toggle hidden entries |
| `i` | Toggle entries ignored by git |
| `M` | Toggle "changed only" (git) |
| `D` | Diff the files under the two cursors (or one file against `HEAD`) |
| `R` | Reload both panes |
| `A` | List the files the coding agent changed |
| `W` | List the git worktrees |
| `q` | Quit |

## Visual selection

After `V` in the file list.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Extend the range down / up |
| `V` / `Esc` | Leave visual mode; the range stays marked |

## Text viewer

After `Enter` on a text file.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Scroll down / up one line |
| `PageDown` / `PageUp`, `Ctrl-f` / `Ctrl-b` | Scroll one screen |
| `Ctrl-d` / `Ctrl-u` | Scroll half a screen |
| `gg` / `G`, `Home` / `End` | Top / bottom |
| `m` | Markdown: switch between rendered and source |
| `Enter` | Back to the file list |
| `q` | Quit kura |

## Diff viewer

After `D`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `PageDown` / `PageUp`, `Ctrl-f` / `Ctrl-b` / `Ctrl-d` / `Ctrl-u`, `gg` / `G`, `Home` / `End` | Scroll, as in the text viewer |
| `Enter` / `Esc` / `q` | Back to the file list |

## Image and video preview

After `Enter` on an image or video.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Next / previous image or video in the list (with a count: `3j`) |
| `gg` / `G`, `Home` / `End` | First / last image or video in the list |
| `o` | Open with the default application |
| `Enter` / `Esc` | Back to the file list |

## Agent changes list

After `A`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G`, `Home` / `End` | Move |
| `PageDown` / `PageUp` | Move one screen down / up |
| `Enter` | Go to the file in its directory (closes the list) |
| `e` | Open the file in your editor |
| `Y` | Copy / send the file as `@path` |
| `R` | Read the log again |
| `A` / `q` / `Esc` | Back to the file list |

## Worktree list

After `W`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑`, `gg` / `G` | Move |
| `Enter` | Open the worktree in the current pane (closes the list) |
| `R` | Read the list again |
| `W` / `q` / `Esc` | Back to the file list |

## Sort menu

After `s`.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Move |
| `Enter` | Sort by the row, or toggle "Directories first" |
| `Esc` | Close |
| `q` | Quit kura |

## Send target dialog

When `Y` in herdr finds more than one agent (or `KURA_SEND_CONFIRM=always`).

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Choose the agent |
| `Enter` | Send |
| `Esc` / `q` | Cancel |

## Search and rename prompts

| Key | Search (`/`) | Rename (`r`) |
| --- | --- | --- |
| Characters | Type the query; the cursor jumps to the first match from the cursor | Type the new name |
| `Backspace` | Delete a character | Delete a character |
| `Enter` | End the search | Rename |
| `Esc` | End the search | Cancel |
| Other keys (arrows, …) | Search again from the cursor | Ignored |

## Delete confirmation

After `x` or `X`.

| Key | Action |
| --- | --- |
| `y` / `Y` | Delete (or move to the trash) |
| `n` / `N` / `q` / `Esc` / `Enter` | Cancel |

## Paste conflict

When a pasted name already exists.

| Key | Action |
| --- | --- |
| `o` / `O` | Overwrite this item / all remaining |
| `s` / `S` | Skip this item / all remaining |
| `b` / `B` | Keep both: this item / all remaining |
| `Esc` | Cancel the paste |
