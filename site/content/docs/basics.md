+++
title = "Basic usage"
description = "Two panes, moving around, marking, copying, deleting, searching, filtering and sorting."
weight = 2
+++

{{ <screen name="filer-markdown" caption="The left pane lists a git repository; P shows README.md rendered in the right pane." /> }}

## Two panes

`kura` opens two panes, both in the current directory (or in the directories you pass, see [Command line and shell](@/docs/shell.md)). One pane is active at a time; most keys act on it.

The keys `h` and `l` point outwards, to the parent directory, and inwards, to the other pane:

| | `h` | `l` |
| --- | --- | --- |
| left pane | parent directory | switch to the right pane |
| right pane | switch to the left pane | parent directory |

`Enter` enters the directory under the cursor, opens a text file in the [text viewer](@/docs/preview.md#text-viewer) or shows an image or video [preview](@/docs/preview.md#image-and-video-preview) in the other pane.

{{ <clip name="panes" lang="en" /> }}

{{ <clip name="pane-width" lang="en" /> }}

## Moving

- `j` / `k` move down / up. A number before them repeats: `4j` moves four entries down.
- The numbers on the left of the list tell that number: the cursor row shows where it is (from 1), every other row how many rows it is from the cursor, so `4j` goes to the row below marked `4` (like vim's `number` with `relativenumber`). `[general] line_numbers = "absolute"` numbers the rows from 1 instead, `"off"` hides the numbers (see [Settings](@/docs/config.md#general)). The column is as wide as the number of entries in the folder (at least two digits), so it stays put as the cursor moves. The name gives up the room for it; in a narrow pane the date and size columns are left out that much sooner, and in a very narrow pane the numbers are left out, so that the name keeps its room.
- `gg` goes to the top, `G` to the bottom.
- `Ctrl-o` goes back to the directory the pane showed before, `Ctrl-i` (or `Tab`, the same key in a terminal) forward again, like the back and forward buttons of a web browser. Each pane keeps its own history (up to 100 directories, local or on an ssh host), also across restarts (see [The history across restarts](#history-file)); going somewhere new after going back drops the directories ahead. `Ctrl-o` / `Ctrl-i` skip local directories that no longer exist, and those that do not answer within 2 seconds (a dead NFS server, a disk taken out): kura checks them in the background and never waits for them, and reads the directory it goes to in the background too, with `Opening …  Esc: cancel` in the status line meanwhile; until it shows, the keys of the file list, mouse clicks and dropped files are ignored (only `Esc`, `Ctrl-o` / `Ctrl-i` and quitting work), so that none acts on the folder still shown; so are the file list actions of an AI (`kura msg do`, `kura mcp`), which fail with `busy`. A count goes that many steps (`3` then `Ctrl-o`); at either end the status line says `No older directory` / `No newer directory`. `H` lists the history newest first: pick one and press `Enter` to go there. Directories that no longer exist are dimmed, and choosing one shows the error in the status line.
  While kura checks whether a local directory is there, it is marked `(checking)`; one that does not answer within 2 seconds is dimmed and marked `(no reply)`. Choosing it still tries to open it, in the background (`Esc` stops waiting).
- `<` opens the other pane's directory in this pane, `>` this pane's directory in the other pane; the focus stays. The pane that moves puts its cursor on the entry under the other pane's cursor (or on the first entry), goes onto the same ssh connection when the directory is on a host, and records the move in its history (`Ctrl-o` goes back). With both panes in the same directory you get `Already in the same directory`; while the preview (`P`) covers the other pane, `<` / `>` only say `Close the preview first`.
- `b` bookmarks the pane's directory (press it again to remove the bookmark; the status line says `Bookmarked ~/foo` / `Removed bookmark ~/foo`), and `B` lists the bookmarks in the order they were added: pick one and press `Enter` to go there, or `d` to remove it. Directories on an ssh host can be bookmarked too; choosing one connects again if the connection was closed. The bookmarks are kept in `$XDG_STATE_HOME/kura/bookmarks` (by default `~/.local/state/kura/bookmarks`), one directory per line, so you can edit the file by hand: an absolute path (`/home/me/src`, or `C:\src` on Windows), `~` or `~/...` (under your home, as `b` writes it; `~/src` and the same directory as an absolute path are one bookmark) is a local directory, `host:/path` a directory on that ssh host, and other lines (blank lines, notes) are ignored and kept. The file is read each time you press `b` or `B`, so bookmarks added by another kura show up, and written to a temporary file that is then renamed over it, so a kura reading it never sees half a file.
- `z` lists the directories [zoxide](https://github.com/ajeetdsouza/zoxide) knows, best first, if it is installed: type to narrow the list down (every word, ignoring case), move with `↓` / `↑` or `Ctrl-n` / `Ctrl-p`, and press `Enter` to go there (`Esc` closes it). With `[general] zoxide_add = true` (or `KURA_ZOXIDE_ADD=true`) the directories you move to in kura go to `zoxide add` too. See [zoxide list](@/docs/keys.md#zoxide-list).
- `f` finds files and folders by name under the current directory, at any depth: type to narrow the list down while it still fills, and press `Enter` to go to the one highlighted (`Esc` closes it). `node_modules`, `.git`, virtual environments and the like are left out. See [Finding files](@/docs/keys.md#find-list).
- `/` starts a search: type part of a name (case-insensitive) and the cursor jumps to the next match from the cursor, wrapping at the end. Romaji finds Japanese names too: `kaigi` finds `かいぎ.txt`, `カイギ.md` and, with cmigemo, `会議資料.pptx` (see [`[search]`](@/docs/config.md#search)). `Enter` or `Esc` ends the search. Afterwards `n` / `N` jump to the next / previous match.

{{ <clip name="sync-panes" lang="en" /> }}

{{ <clip name="history" lang="en" /> }}

{{ <clip name="search" lang="en" /> }}

### The history across restarts {#history-file}

Each pane's folder history is kept in `$XDG_STATE_HOME/kura/history` (by default `~/.local/state/kura/history`) and comes back when kura starts: the left pane gets the left pane's, the right pane the right pane's. The folder kura starts in is the newest entry and the current one, so `Ctrl-o` goes back to where the last kura was. A folder is kept once, at its newest place. Folders on an ssh host are kept as `host:/path` and listed without connecting: choosing one connects, as for a host that was closed. Folders inside an archive are not kept.

- The file is written after every move, on a thread of its own, and once more when kura quits, so a kura ended by closing its herdr pane (SIGHUP), by SIGTERM or by a crash keeps the history up to its last move.
- With several kura open, the one that writes last wins. Each writes a temporary file (readable by you only, `0600`) and renames it over the file, so the file is never half written, even when two kura quit at once.
- The file is read as something anyone could have written: at most 1 MiB and 4096 bytes a line; lines that are not folders, or that hold control characters or ones that turn the writing direction around, are dropped. A file kura cannot read is left as it is and not written.
- Private places (those [`kura log`](@/docs/agents.md#private-places-and-private-mode) leaves out: `[ai] deny`, `[log] private`, Claude Code's `Read(...)` rules, `~/.ssh`, …) are never written to the file, since an agent can read it; they stay in the `H` list until kura quits. When those rules cannot be read, the file is not written at all.
- A kura started in private mode (`kura --private`, `KURA_LOG=off` or in a private folder, see [What you did](@/docs/agents.md#what-you-did-kura-log)) reads the history but writes none of it. A kura where private mode is turned on later (`p` in the `A` list) writes nothing more, even after it is turned off again.
- `[general] history_persist = false` neither reads nor writes the file (see [Settings](@/docs/config.md#general)).

## Marking

- `v` marks or unmarks the entry under the cursor (marked entries show `*`).
- `V` starts a range selection like Vim's Visual Line mode: move with `j` / `k` (with a count too: `4j`), then `V` or `Esc` leaves it with the range marked.
- `+` asks for a pattern and marks the files whose name matches it; `-` unmarks them. `*.jpg` marks the JPEG files, `2024-*` the files starting with `2024-`, and `*` every file. Folders are left alone unless the pattern ends in `/`: `2024-*/` marks the folders starting with `2024-`, and `*;*/` everything (so `-` then `*;*/` clears all marks). With `;`, each pattern decides for itself: `*.jpg;raw/` marks the JPEG files and the folder `raw`. `*` (the key) inverts the marks of every entry, folders too: marked entries are unmarked and the others marked.
- Patterns (the same for the mask `|`): `*` is any run of characters, `?` one character, `[abc]` one of `a` `b` `c` (`[a-z]` a range, `[!abc]` any other character). Separate several patterns with `;`: `*.jpg;*.png`. On macOS and Windows a pattern ignores case (`*.jpg` matches `A.JPG`); on Linux and on ssh hosts it does not.
- Only the listed entries are marked: what a filter hides is never marked.

Marks and the cursor stay on the same files when the list is reloaded or re-sorted. Commands that act on "the selection" use all marked entries, or the entry under the cursor when nothing is marked.

{{ <clip name="mark-patterns" lang="en" /> }}

## Copying, renaming, deleting

{{ <clip name="copy-move" lang="en" /> }}

- `c` (or `F5`) copies the selection to the directory open in the other pane; `m` (or `F6`) moves it there. Neither asks first. Within one filesystem a move is a rename; across filesystems (and to or from an ssh host) the entries are copied and a source is removed only after it was copied completely — a folder only if everything in it was. The status line says what happened (`Moved 3 item(s) to ~/proj/docs`; with failures the first one and `(moved 2, failed 1)`), both panes are re-read and the marks cleared. With both panes in the same directory you get `Source and destination are the same`; a folder cannot be copied or moved into itself. While the preview (`P`) covers the other pane, `c` / `m` only say `Close the preview first` (like `D`). Copies and moves run in the background; see [Copy in progress](@/docs/keys.md#copy-in-progress).
- `y` copies the selection to kura's clipboard; `p` pastes (copies) it into the active pane's directory. `p` always copies.
- When a name already exists (`p`, `c` or `m`), a dialog asks what to do: `o` overwrite, `s` skip, `b` keep both. The capitals `O` / `S` / `B` apply the choice to all remaining items; `Esc` cancels the paste (copy / move) without changing anything.
- `r` renames the entry under the cursor in a prompt at the bottom (`Enter` renames, `Esc` cancels).
- `x` moves the selection to the OS trash after a confirmation; `X` deletes it permanently after a "Confirm Permanent Deletion" dialog. In both dialogs `y` confirms, and `n`, `Esc`, `Enter` or `q` cancel. kura cannot list or restore the trash; on macOS use the Trash in Finder ("Put Back").
- If the trash is not available (for example on WSL or some Linux setups), `x` shows an error in the status line and deletes nothing.

`Y` is different from `y`: it copies the selection as `@path` text for a coding agent, see [Agent terminals](@/docs/agents.md#y-send-path-to-an-agent). `C` copies it to the system clipboard as files, see [below](#copy-files).

## Copying files to other apps {#copy-files}

Terminals cannot drag files out to other applications yet, so `C` does the next best thing: it puts the marked entries (or the one under the cursor) on the system clipboard **as files**. Paste them with ⌘V / Ctrl-V in Finder, Explorer or a file manager to copy them there, or into Slack or a mail to attach them. The status line says how many (`Copied 3 file(s) to the clipboard as files`) and the marks are cleared. Folders work too.

How kura does it depends on the system; no shell is involved, and the names are passed as arguments or on the standard input, never as part of a script:

| System | Command | If it is missing |
|---|---|---|
| macOS | `osascript` (writes file URLs to the pasteboard) | part of macOS |
| Linux, Wayland | `wl-copy --type text/uri-list` | `sudo apt install wl-clipboard` |
| Linux, X11 | `xclip -selection clipboard -t text/uri-list` | `sudo apt install xclip` |
| WSL | Windows PowerShell (`powershell.exe`): `Set-Clipboard -LiteralPath`, with the paths from `wslpath -w` | Windows interop must be on (see [WSL](@/docs/wsl.md#clipboard)) |

On Linux the clipboard holds a `text/uri-list` (`file:///…`, percent-encoded). Most applications and file managers that take dropped files accept it; whether a particular file manager pastes it as files depends on that file manager.

`C` works on local files only. In a pane on an [ssh host](@/docs/ssh.md) it says `Only available for local directories`, inside an [archive](@/docs/preview.md#inside-archives) `Not available inside an archive; copy the file out first`. When kura itself runs over ssh (`SSH_CONNECTION`, `SSH_TTY` or `SSH_CLIENT` set), the clipboard there is not yours, so `C` refuses too, unless `KURA_CLIPBOARD=native` (an X11 display forwarded with `ssh -X`, say).

## Comparing the two folders

`=` opens a menu of how to compare the folders open in the two panes, and marks what differs in both panes (the marks there before are dropped). Choose a row with `j` / `k` and `Enter`, or press its key:

- `n` — names: what is only in one pane.
- `t` — modified time: also the newer of two files of the same name (in whole seconds, as an ssh host keeps them).
- `s` — size: also both files when their sizes differ.
- `c` — contents: also both files when their contents differ. Files of the same size are read and compared byte by byte; the status line shows the progress and `Esc` stops it (the marks are then left as they were). Only between local folders: with an ssh host in either pane it says so and does nothing.

Every way marks what is only in one pane, and a file and a folder of the same name. The status line counts the result: `Left only 3, right only 2, newer 4`, or `No differences`. Only the entries the panes list are compared (not what a filter or the mask hides), and only the folder itself: subfolders are not walked into, and a folder in both panes is not compared further. Names are matched ignoring case when both panes are local on macOS or Windows.

The marks are ready for `c` / `m`: compare by time, then `c` copies the marked entries of the active pane (the newer files and what the other side is missing) across, asking before it overwrites a file there. `c` clears the marks of that pane only, so go to the other pane and press `c` again to bring its newer files back. A copy does not always keep the modified time (to and from an ssh host it gets the time of the copy), so to check the result compare by size or contents, not by time.

{{ <clip name="compare" lang="en" /> }}

## Opening files elsewhere

- `o` opens the entry with the default application (`open` on macOS, `explorer.exe` on WSL), for example a video in QuickTime. Set `KURA_OPENER` to use another program.
- `e` opens the file or directory in your editor (`$VISUAL`, else `$EDITOR`, else `vi`). kura leaves the screen while the editor runs and comes back, reloaded, when it exits. Office documents (`pptx`, `docx`, `xlsx`, `key`, `pages`, `numbers`, `odt`, …) and PDFs are opened with the default application instead, like `o` (the status line says `Opened with the default app`).

## Filters

These toggle per pane and can be combined. Marks on entries a filter hides are cleared, so hidden entries are never acted on.

- `.` — hidden entries. It goes round three states:
  1. At start, hidden (dot) files are listed and the names of [`[startup] hide`](@/docs/config.md#startup) are not (by default `*:Zone.Identifier`, the files Windows leaves next to a file put into WSL; see [WSL](@/docs/wsl.md#zone-identifier)).
  2. `.` once lists everything. The pane title shows `[all shown]`.
  3. `.` again hides both, the dot files and those names. The title shows `[no hidden]`. `.` once more goes back to the start.

  With `hide = []` there is nothing more to show, so `.` only hides and shows the dot files. The hidden names still count in the folder totals of `I`, which add up what is on the disk.
- `i` — hide entries ignored by git (`.gitignore` etc.), only inside a git repository. The title shows `[no ignored]`. It uses the git status (`--ignored`) read when the directory was loaded, so toggling does not run git. Inside an ignored directory (such as `target/`) nothing is hidden. `.git` is not an ignored entry; `.` hides it.
- `M` — show only entries with git changes and the directories that contain them. The title shows `[changed only]`.
- `|` — the mask: type a pattern (written as for `+`, see [Marking](#marking)) and only the names that match it are listed, with every folder. The title shows `[mask: *.jpg]`. `|` again shows the mask to edit; leave it empty and press `Enter` to show everything. The mask stays when you move to another folder.

## Size and date columns

`L` shows the size and the modified time of each entry on the right of the pane, and hides them again (per pane, shown by default; `[startup] columns = false` starts without them). Sizes are short, such as `4.2K` or `13M` (powers of 1024, like `ls -h`); directories show `-` until they are added up (`I`, below). Times are `11-30 09:56` for this year and `2025-03-14` for earlier ones. In a narrow pane the name comes first: the time is left out, then the size. On an ssh host the values are those read with the listing. Handy for checking a sort order (`s`).

A name too long for the pane keeps both ends, with `…` in the middle: `2026年度_…_修正.xlsx`. Files keep their extension (after the last `.`); in a very narrow pane, or when the extension would take more than half of the room, the name is cut at the end instead (`report_f…`). The same goes with the columns hidden.

The status line shows the size of the entry under the cursor next to the position (`4.2K  5/20`), also when the columns are hidden. With marks it shows their number and total instead: `3 selected 12M`, or `3 selected 12M (2 folder(s) not counted)` when marked folders were not added up yet. When the status line is narrow these are shortened (`12M+`) or left out, so that a message keeps its room.

`I` adds up what the folder under the cursor holds (with marks: every marked folder) in the background. The status line shows how far it got (`Counting node_modules: 12034 file(s), 230M…  Esc: cancel`) and `Esc` in the file list stops it; kura keeps working meanwhile, also on an ssh host. Once done, the size column and the status line show the folder's total, and the status line says it: `node_modules: 230M in 12034 file(s)`.

- Symlinks are not followed: a link counts as itself. A link to a folder given to `I` itself (under the cursor or marked) is followed.
- On this machine, a file with several hard links counts once, and folders on another disk (mount points) are left out, like `du -x`; the message then says `other disks not counted`.
- Folders that cannot be read are left out, and the message says how many (`2 could not be read`).
- Sizes are the sizes of the files (as listed), not the space they take on the disk.
- A total is forgotten when kura sees the folder change: the file watcher, a copy, move or deletion by kura, a folder whose modified time changed, and `R` or `Ctrl-r`. A change deep inside a folder made by another program is not seen; press `I` again (or `R`) to count again. A total that changed while it was being added up is not kept (`press I again`).
- On an ssh host the listing is read a batch at a time, and kura's other requests to the host go in between, so browsing stays responsive; `Esc` stops after the batch being fetched. A copy using the same host makes it stop with `Busy: …`. The exception is a host that stopped answering: what you do there is refused after 2 seconds (`Busy: adding up a folder (I) on this host; the server is not answering`) until the connection gives up (30 seconds).

The pane's bottom border shows the free space of its disk (`120G free`), asked again when the pane goes to another folder, after a copy, move or deletion, at `R`, and every 30 seconds. On an ssh host it is shown when the server supports the `statvfs@openssh.com` extension (OpenSSH does), and asked every 2 minutes instead; while a copy is using the host, the last value stays. `[general] free_space = false` hides it and stops asking for it (the check before copying out of an archive still runs; see [Settings](@/docs/config.md#general)).

## Sorting

`s` opens the "Sort By" menu: modified, created, size, name or extension (`j` / `k` or the arrow keys, `Enter` to choose, `Esc` to close). Dates are oldest first and size is largest first. Extension order sorts by the part after the last `.` (case-insensitive), by name within the same extension; files without an extension, including names like `.gitignore`, come first.

The row `Reverse order: on/off` (or `r` anywhere in the menu) reverses the order. The last row, `Directories first: on/off`, toggles listing directories before files (on by default); directories and files are each reversed. The order and the reverse setting are kept per pane, also in other directories.

The right end of the pane title shows the current order and its direction, e.g. `mtime ↓` for newest first: `↑` is ascending (A to Z, old to new, small to large) and `↓` descending.

## Colours and marks

- **Blue**: directories · **Red**: hidden entries (names starting with `.`) · **Green**: executable files
- **Grey background, bold**: changed in the last 10 seconds (by kura or any other program, such as a coding agent)
- **Underlined**: changed since kura started

Inside a git repository a status mark is shown before each name: `M` modified, `A` added, `D` deleted, `R` renamed, `U` conflicted, `?` untracked, `!` ignored, `+` a directory containing changes (deleted files have no row; their directory gets `+`). The current branch is shown in the status line. The status is read again whenever the listing is reloaded, in the background: the folder is listed at once and the marks and the branch come once git answers. A reload keeps the marks it had until then; a folder just entered has none until they come. `M` and `i` pressed meanwhile work once they come (and are turned off again if the folder is not in a repository). git gets 5 seconds for it: a repository that takes longer (a very large one, or one on a network disk that does not answer) is listed without the marks and without the branch in the status line, and git is stopped; reloading a folder that had them keeps them, and reloads do not run git there again before another 5 seconds (entering the folder does). A git running longer than a second shows in the status line, and `Esc` stops it (`M` and `i` pressed meanwhile are turned off again). So does one waiting because too many git commands that do not end are running (a network disk that does not answer). Going elsewhere stops the git of the folder left. A folder chosen in a list (`H`, `B`, `z`) or gone to with `Ctrl-o` / `Ctrl-i` is listed the same way, without waiting for git: its git starts once it is listed.

## Reloading and quitting

- The panes update by themselves when files change (see [File watching](@/docs/shell.md#file-watching)). `R` reloads both panes from disk, for example with `KURA_WATCH=off`.
- `q` quits. To have your shell follow kura to the last directory, see [cd on exit](@/docs/shell.md#cd-on-exit).
