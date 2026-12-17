+++
title = "Configuration file"
description = "config.toml: settings, startup view, key bindings and external commands, with every action name."
weight = 11
+++

kura runs without a config file. When there is one, it can change the settings that environment variables change today, how the panes look at startup and the keys, and add [external commands](#external-commands).

## Where it is

kura reads the first of these:

1. the file named by `KURA_CONFIG`
2. `$XDG_CONFIG_HOME/kura/config.toml`
3. `~/.config/kura/config.toml`

The file is read when kura starts. After editing it, press `Ctrl-r` in the file list (the action `reload_config`) to read it again, or restart kura. No file at the default place is fine; a missing `KURA_CONFIG` file is reported. `kura config path` prints which file kura reads.

### Reading it again

`Ctrl-r` reads the file again without a restart:

- A file with a mistake is **not used at all**: the status line shows the first mistake and the current config stays. Fix it (`kura config check` lists them all) and press `Ctrl-r` again.
- Keys and settings change at once. `[startup]`, `[preview]` (but `pane_zoom`, `video_player` and the `html` settings), `watch`, `input_source`, `mouse`, `history_persist`, `send_confirm` and `claude_ide` are read when kura starts: restart kura for them.
- When `[ai]` changes (an `allow` or `deny` entry added or removed, `claude_settings`), a `[log] private` entry is removed or `[log] human_changes` is turned on, an external command is added or changed (its `name` and `run`) or `opener` (the program `o` runs), `video_player` (the one `w` runs) or `html_renderer` (the one that draws HTML files) changes, kura lists the change first: `y` uses the new file, any other key keeps the current config. An AI that edits the file cannot widen what it may touch or slip in a command unseen. The AI guard (with Claude Code's settings) is read again only then.
- Only your key reads it again: requests from an AI (`kura msg`) cannot.

## Mistakes

A mistake never stops kura. It starts, the item with the mistake keeps its default, and the status line shows the first mistake with its line, e.g.

```
config.toml:12: keys.filer.c: unknown action "copy_everything" (+2 more)
```

`kura config check` checks the file without starting kura and prints every mistake, one per line as `FILE:LINE: ITEM: REASON`; its exit status is 1 when there is one (`--json` for scripts, `kura config check other.toml` for another file). `kura config schema` prints a JSON Schema of the file. See [Let an AI write it](@/docs/ai-config.md).

Mistakes are: TOML syntax errors, an unknown section, setting, mode, key or action, a value of the wrong type or not in the list, an action that does nothing in the mode it is bound in, and in an [external command](#external-commands) an unknown placeholder, an unclosed quote or a key that `[keys.filer]` or another command already uses. A command with a mistake is left out.

## Example

```toml
[general]
opener = "code -r"
watch = "poll"
input_source = "off"

[preview]
image_protocol = "kitty"

[agent]
send_confirm = "always"

[ai]
allow = ["~/notes"]
deny = ["~/.ssh", "*.pem", ".env"]

[startup]
sort = "mtime"
reverse = true
hidden = false
columns = false
hide = ["*:Zone.Identifier", ".DS_Store"]

[keys.filer]
"Q" = "quit"          # in the file list, quit with Q ...
"q" = "none"          # ... and not with q
"ctrl-n" = "move_down"
"F2" = "rename_start"

[keys.viewer]
"space" = "page_down"
```

## Settings

A setting that has an environment variable is overridden by it: when the variable is set (and not empty), the file's value is not used. See [Environment variables](@/docs/environment.md).

### `[general]` {#general}

| Setting | Values | Variable | Effect |
| --- | --- | --- | --- |
| `opener` | a command, e.g. `"code -r"` | `KURA_OPENER` | Program for `o`. Split on whitespace and run as `<program> <args...> <path>`. |
| `watch` | `"native"` (default) · `"poll"` · `"off"` | `KURA_WATCH` | How the panes notice changes: OS events, a re-scan every second, or not at all (`R` reloads). |
| `free_space` | `true` (default) · `false` | — | Show the free space of each pane's disk in its bottom border (see [Size and date columns](@/docs/basics.md#size-and-date-columns)). `false` hides it, and the disk or ssh host is no longer asked for the border. The check that what is copied out of an archive fits still runs. `Ctrl-r` applies a change. |
| `history_persist` | `true` (default) · `false` | — | Keep each pane's [folder history](@/docs/basics.md#moving) (`H`, `Ctrl-o`) for the next start, in `$XDG_STATE_HOME/kura/history`. `false` neither reads nor writes the file (one already there is left as it is). Read at startup. |
| `input_source` | an input source ID, or `"off"` | — | macOS only: the input source selected when kura starts, so Vim-like keys work at once. Default `"com.apple.keylayout.ABC"` (ASCII). `"off"` keeps the current one. |
| `lang` | `"auto"` (default) · `"en"` · `"ja"` | `KURA_LANG` | Language of the screen (status line, dialogs, list titles, key hints, the key help). `auto` uses Japanese when the first of `LC_ALL`, `LC_MESSAGES` and `LANG` that is set starts with `ja`, else English. Key names, file names, OS errors, action and setting names stay as they are; what programs read (`kura msg`, `kura config check`, the agent guide) stays English. `Ctrl-r` applies a change. |
| `wheel_rows` | a whole number from `1` to `20` (default `1`) | — | Rows one turn of the mouse wheel moves the cursor of a list, or scrolls the text viewer and the diff (see [Mouse](@/docs/keys.md#mouse)). The previews step one file or page at a time whatever this is. `Ctrl-r` applies a change. |
| `zoxide_add` | `false` (default) · `true` | `KURA_ZOXIDE_ADD` | Hand the local folders you move to to `zoxide add`, so that zoxide (and `z` in kura) learns them. Only moves you make, not those asked for by `kura msg`. The variable takes `true` / `false` (also `1` / `0`). Applies at once, also after `Ctrl-r`. |
| `line_numbers` | `"relative"` (default) · `"absolute"` · `"off"` | — | Numbers on the left of the file list (see [Moving](@/docs/basics.md#moving)). `relative`: the cursor row shows where it is (from 1), the others how many rows they are from it, the count for `j` / `k`. `absolute`: the rows from 1. `off`: no numbers. The column is as wide as the number of entries (at least two digits). The name gives up the room and the size and date columns stay in line; in a narrow pane they are left out that much sooner. `Ctrl-r` applies a change. |
| `mouse` | `false` (default) · `true` | `KURA_MOUSE` | Use the mouse: click a pane or a row, double-click to open, scroll with the wheel, drag the border between the panes, drag over text in the `P` preview, the text viewer or the diff to copy it (see [Mouse](@/docs/keys.md#mouse) and [Selecting text](@/docs/keys.md#select-text)). Off by default, so that a drag selects text in the terminal. The variable takes `on` / `true` / `1` / `yes` to turn it on, anything else turns it off. Read at startup. |

{{ <clip name="language" lang="en" /> }}

### `[preview]`

| Setting | Values | Variable | Effect |
| --- | --- | --- | --- |
| `image_protocol` | `"auto"` (default) · `"kitty"` · `"sixel"` · `"iterm2"` · `"halfblocks"` | `KURA_IMAGE_PROTOCOL` | Graphics protocol for previews; `auto` detects it. |
| `cell_size` | `"WIDTHxHEIGHT"` in pixels, e.g. `"12x32"` | `KURA_CELL_SIZE` | Cell size for image previews, for terminals that do not report it. Inside herdr or another multiplexer, try without it first: with Kitty kura tells the terminal how many cells an image takes, so the multiplexer's own guess of the cell size no longer cuts the image off, and a `cell_size` that is not the one the multiplexer reports only makes the image coarser or heavier (see [Sharper images](@/docs/preview.md#sharper)). |
| `image_scale` | `"auto"` (default) · `1` to `4` | — | With the Kitty protocol, make images with this many times the pixels of the cells they take; the terminal shrinks them to the cells, so they are sharper where the cells are small or guessed (8x16). `auto`: 2 for 8x16 cells, 3 for 6x12, 1 for 12x32 and larger. Never more pixels than the image has. No effect with Sixel, iTerm2 or half blocks. `Ctrl-r` applies a change to images made afterwards (see [Sharper images](@/docs/preview.md#sharper)). |
| `remote_max_size` | a size: `"64MiB"` (default), `"200MB"`, … (units `B`, `KB`, `MB`, `GB`, `KiB`, `MiB`, `GiB`; `MB` is 1000², `MiB` 1024²), or a number of bytes | — | Largest file on an ssh host that is fetched for an image / video / document preview (see [ssh hosts](@/docs/ssh.md#what-works-on-a-host)). It must be above 0; there is no "unlimited", give a large size instead. |
| `fullscreen` | `false` (default) · `true` | — | Open the image / video / document preview over the whole screen. `f` switches it while kura runs, and the next preview opens the way the last one was left (see [Full screen](@/docs/preview.md#full-screen)). Read at startup. |
| `pane_zoom` | `true` (default) · `false` | — | Inside herdr, zoom kura's pane while the preview covers the screen or a video plays (`w`), and unzoom it afterwards unless it was zoomed before. Nothing happens in Herdr.app, tmux, Rex or outside herdr. `Ctrl-r` applies a change. Its old name `herdr_zoom` was removed in kura 2.0: it is no longer read, and the status line and `kura config check` warn that `pane_zoom` is the name to use. |
| `video_player` | a command, e.g. `"mpv --vo=tct -- {path}"`, or a list of words like `run` | — | The command `w` plays a video with (see [Playing a video](@/docs/preview.md#play)), instead of `mpv` with the `--vo` that suits the terminal and `--keep-open=yes`. Split into words like `run` of an [external command](#external-commands), never handed to a shell; `{path}` is the video, added at the end when no word is `{path}`. kura adds nothing else, so put `--` before `{path}` yourself. `~` is not expanded; a program with a `/` is relative to the folder kura was started in. `Ctrl-r` applies a change (shown for confirmation first). |
| `html` | `true` (default) · `false` | — | Show HTML files as images drawn by the Chrome, Chromium or Edge on this machine, without the network, running their scripts (see [HTML files](@/docs/preview.md#html)); `false` shows them as text, as before, and never runs them. `Ctrl-r` applies a change. |
| `html_size` | `"WIDTHxHEIGHT"` in pixels, each from 100 to 8192 (default `"1920x1080"`) | — | Window an HTML file is drawn in: a 16:9 screen by default. `Ctrl-r` applies a change to previews opened afterwards. |
| `html_renderer` | a command, e.g. `"wkhtmltoimage --width {width} {path} {out}"`, or a list of words like `run` | — | Draw HTML files with this command instead of the browser. Split into words like `run` of an [external command](#external-commands), never handed to a shell; `{path}` is the file, `{url}` its `file://` URL, `{out}` the PNG to write (needed), `{width}` / `{height}` the page size; the path is added at the end when no word has `{path}` or `{url}`. An image taller than the page is cut into pages. kura does not cut the network for it. `Ctrl-r` applies a change (shown for confirmation first). |

### `[agent]` {#agent}

| Setting | Values | Variable | Effect |
| --- | --- | --- | --- |
| `clipboard` | `"auto"` (default) · `"osc52"` · `"native"` | `KURA_CLIPBOARD` | How `Y` copies: OSC 52 plus the native tool (OSC 52 only over ssh), OSC 52 only, or the native tool only. `native` also lets `C` use the local tool over ssh. |
| `at_path` | `"relative"` (default) · `"absolute"` | `KURA_AT_PATH` | `Y` writes paths relative to the directory kura was started in, or absolute paths. |
| `send_confirm` | `"auto"` (default) · `"always"` | `KURA_SEND_CONFIRM` | In herdr, tmux and Rex, `always` makes `Y` ask which agent to send to even when there is only one; with Claude Code connected through [`/ide`](@/docs/agents.md#claude-ide), `Y` asks before sending to it. |
| `log` | a path; `~/` is the home directory | `KURA_AGENT_LOG` | The log of files edited by the agent, read by `A`. The hook that writes it does not read this file: give it the same path (see [Agents](@/docs/agents.md)). |
| `claude_ide` | `false` (default) · `true` | — | **Experimental, unofficial protocol.** Let Claude Code connect to kura with `/ide`, and `Y` send the marked entries to it as `@` mentions while it is connected; its edits then show in kura as diffs, still answered in Claude Code — only when Claude Code asks before an edit, not in auto mode or with accept edits (see [Claude Code's `/ide`](@/docs/agents.md#claude-ide)). Read at startup. |
| `on_done` | `"notify"` (default) · `"open_changes"` · `"off"` | — | When an agent in herdr or Herdr.app finishes its work: re-read the panes (and the `A` list, if open) and say so in the status line; `open_changes` also opens the `A` list when only the file list is shown; `off` does nothing. Applies at once, also after `Ctrl-r`. See [Agents](@/docs/agents.md#when-an-agent-finishes). |

### `[search]` {#search}

migemo: `/` (and the `z` and `f` lists) also finds Japanese names by romaji. `kaigi` finds `かいぎ.txt` and `カイギ.md`; with [cmigemo](https://github.com/koron/cmigemo) installed (`brew install cmigemo`, `apt install cmigemo`) also `会議資料.pptx`. Hepburn and Kunrei spellings both work (`shi` / `si`, `chi` / `ti`, `tsu` / `tu`, `fu` / `hu`, `ji` / `zi`), as do `n` / `nn` for ん (one `n` also before a vowel: `konichiha` finds こんにちは), a doubled consonant for っ (`kekka`), the long vowel ー (`-`, the vowel again, or nothing: `ko-hi-`, `kouhii`, `kohi`) and a half-typed last syllable (`kaig`). Names of ASCII letters only are searched as before.

| Setting | Values | Env | Effect |
| --- | --- | --- | --- |
| `migemo` | `"auto"` (default) · `"kana"` · `"off"` | `KURA_MIGEMO` | `auto`: kana, and kanji when cmigemo and its dictionary are found (otherwise kana only, without a word). `kana`: kana only, cmigemo is not started. `off`: the plain search. |
| `migemo_dict` | a path; `~/` is the home directory | `KURA_MIGEMO_DICT` | cmigemo's (UTF-8) dictionary. Unset: `share/migemo/utf-8/migemo-dict` under `/opt/homebrew` or `/usr/local`, or `/usr/share/cmigemo/utf-8/migemo-dict`. A path given that is not there is told in the status line. |

cmigemo runs as one process from the first search in a folder with Japanese names. Changes apply at once, also after `Ctrl-r`.

### `[ai]`

What requests from an AI (`kura msg`) may touch; see [AI and safety](@/docs/ai-safety.md).

| Setting | Values | Effect |
| --- | --- | --- |
| `allow` | a list of folders: absolute, `~/…`, relative to the start folder, or `"host:/path"` for an ssh host (no patterns) | Folders an AI may use besides the start folder and its git worktrees. |
| `deny` | a list of patterns, e.g. `["~/.ssh", "*.pem", ".env"]`; `"host:/path"` for an ssh host | Places an AI may never touch, even inside the allowed folders. |
| `claude_settings` | `true` (default) · `false` | Also deny what the `Read(...)` rules of Claude Code's `permissions.deny` deny. |

### `[log]`

The log of what you do to files, for AI (`kura log`); see [Agent terminals](@/docs/agents.md#what-you-did-kura-log).

| Setting | Values | Effect |
| --- | --- | --- |
| `human_changes` | `true` (default) · `false` | Log what you do to files in kura (copies, moves, renames, new folders, the Trash, deleting, undo, approved plans). |
| `private` | a list of places, written like `[ai] deny` (`"~/Documents/hr"`, `"*.key"`, `"host:/path"`) | Places never written in the log, besides `[ai] deny`, Claude Code's `Read(...)` rules and `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.config/gh`, … |
| `keep_days` | a whole number above 0 (default `7`) | Lines older than this many days are dropped. |
| `keep_lines` | a whole number above 0 (default `10000`) | At most this many lines are kept. |

### `[startup]`

How both panes start. The keys still change them afterwards (`s`, `.`, `L`).

| Setting | Values | Effect |
| --- | --- | --- |
| `sort` | `"name"` · `"ext"` · `"size"` · `"mtime"` · `"ctime"` | Sort order, as shown in the pane title. Unset: by name in byte order. |
| `reverse` | `true` · `false` (default) | Reverse the sort order. |
| `dirs_first` | `true` (default) · `false` | List folders before files. |
| `hidden` | `true` (default) · `false` | Show hidden (dot) files. `false` starts with them and the names of `hide` hidden, as after `.` twice. |
| `hide` | a list of name patterns (default `["*:Zone.Identifier"]`) | Names not listed, shown again by `.` (see [Filters](@/docs/basics.md#filters)). Written like the patterns of `+`: `*`, `?`, `[abc]`, `;` between alternatives, a trailing `/` for folders (`"__MACOSX/"`). Matched in every pane: local folders, ssh hosts and inside archives. `[]` hides nothing. `Ctrl-r` reads it again. |
| `columns` | `true` (default) · `false` | Show the size and date columns. |
| `pane_ratio` | a whole number from `10` to `90` (default `50`) | Width of the left pane in percent of the screen. `{` / `}` / `_` and dragging the border change it while kura runs (not saved). |

## External commands

`[[commands]]` adds a command of your own: run with a key in the file list, or chosen from the command menu (`:`). Compressing, converting and other jobs are done by the tools you already have, with the entries of the panes filled in.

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

[[commands]]
name = "Edit in Neovim"
run = "nvim {file}"
key = "O"

[[commands]]
name = "Diff with the other pane"
run = "nvim -d {file} {other_file}"
```

| Field | Values | Effect |
| --- | --- | --- |
| `name` | a string (required) | Shown in the menu (`:`), the key help (`?`) and the status line. |
| `run` | a string or a list of strings (required) | The program and its arguments, see below. |
| `key` | a key, written as in [`[keys.filer]`](#writing-keys) | Runs it in the file list. It replaces a default key; a key that `[keys.filer]` or another command already uses is a mistake. |
| `mode` | `"terminal"` (default) · `"background"` | `terminal`: kura leaves the screen to the command and comes back when it ends (see `wait`). `background`: it runs without input while you go on; the status line shows how it ended (its last line of output, or the exit status and the last line of its errors). Only the last 64 KB of its output are kept. |
| `wait` | `"on_error"` (default) · `"always"` · `"never"` | For `terminal`: when kura waits for Enter before it comes back, so that you can read the output. `on_error`: only when the command failed (exit status not 0, a signal, or it could not be started). `never`: a failure is only shown in the status line. |
| `remote` | `"refuse"` (default) | In a pane on an ssh host the command is not run. |
| `ai` | `false` (default) · `true` | `true`: an AI may run it with [`kura msg run <name>`](@/docs/agents.md#kura-msg). Only with `mode = "background"` (with `terminal` it is a mistake), so an AI never takes over your screen. Such a run gets only the paths its `run` uses (and only their `KURA_*` variables), checked by the [AI guard](@/docs/ai-safety.md). Set it only for commands you are happy for an agent to start. |

### Arguments and placeholders

`run` is **not handed to a shell**. A string is split into words at blanks: `'...'` keeps everything inside as written, `"..."` keeps blanks (`\"` is a quote), `\` keeps the next character. A list is taken as the words, one argument each. `$`, `*`, `|`, `;` and `>` are just characters.

The placeholders are filled into each word on its own, so a file name with spaces, quotes or `$` stays one argument:

| Placeholder | Stands for |
| --- | --- |
| `{file}` | The entry under the cursor (absolute path) |
| `{files}` | The marked entries, or the one under the cursor: one argument each. It must be a word of its own. |
| `{dir}` | The active pane's folder |
| `{other_dir}` | The other pane's folder |
| `{other_file}` | The entry under the other pane's cursor |
| `{name}` | The name of the entry under the cursor (`photo.jpg`) |
| `{stem}` | That name without its extension (`photo`) |
| `{ext}` | Its extension without the dot (`jpg`; empty if none) |

`{{` and `}}` are braces. An unknown placeholder is a mistake. A command whose placeholder has nothing to stand for (an empty folder, the other pane on an ssh host) is not run, and the status line says why.

The same paths are in the environment: `KURA_FILE`, `KURA_FILES` (one path per line), `KURA_DIR`, `KURA_OTHER_DIR` and `KURA_OTHER_FILE`. When you need a shell, run one and read them from there:

```toml
[[commands]]
name = "Make it executable"
run = ["sh", "-c", 'chmod +x "$KURA_FILE" && ls -l "$KURA_FILE"']
mode = "background"
```

The command runs in the active pane's folder. Afterwards both panes are read again, and an exit status other than 0 is shown as an error. Commands run only on the local disk: in a pane on an ssh host they are refused, and so is a command that uses `{other_dir}` or `{other_file}` while the other pane is on one.

### The command menu

`:` lists the commands of the config file in the active pane, then kura's own (Copy names / paths, `t`; see [Copying names and paths](@/docs/keys.md#copy-names)); without commands, a dim line says where to add them: `j` / `k` move, `Enter` runs the highlighted one, `:`, `q` or `Esc` closes the menu. Its keys are the mode `commands`.

Quitting (`q`) while background commands still run asks first: `N command(s) still running. Quit anyway? (y/n)`. `y` quits and leaves them running; any other key cancels.

Only your keys and the menu run commands. Requests from an AI (`kura msg`) can run only a command with `ai = true`, with `kura msg run <name>` (see the field `ai` above).

## Keys

`[keys.<mode>]` changes the keys of one mode: each line binds a key to an [action](#actions), or removes its binding with `"none"`. Keys not written keep their defaults ([Key reference](@/docs/keys.md)).

```toml
[keys.filer]
"c" = "copy_to_other"
"x" = "none"
```

Press `?` to list the keys of the current mode, with the changes of the config file.

### Modes

| Mode | Where |
| --- | --- |
| `filer` | The file list (also while the `P` preview is shown) |
| `visual` | Range selection (`V`) |
| `viewer` | Text viewer |
| `diff` | Diff viewer (`D`) |
| `preview` | Full-screen preview of an image, video or document (`Enter`) |
| `changes` | Files changed by the agent (`A`) |
| `my_changes` | What you did to files (`Tab` in the `A` list) |
| `worktrees` | Worktree list (`W`) |
| `hosts` | ssh host list (`S`) |
| `history` | Folder history (`H`) |
| `bookmarks` | Bookmark list (`B`) |
| `commands` | External command menu (`:`) |
| `sort` | Sort menu (`s`) |
| `compare` | Compare menu (`=`) |

The keys of dialogs (delete confirmation, paste conflict, send target), of typing (search, rename, new folder, the zoxide list `z`, the list of `f`) and of the key help itself cannot be changed.

### Writing keys

| Key | Written |
| --- | --- |
| A character | `"a"`, `"A"`, `"<"`, `"?"`, `"5"` (case-sensitive: `"A"` is Shift-a) |
| Ctrl + a key | `"ctrl-o"`, `"ctrl-d"` |
| Function keys | `"F1"` … `"F12"` |
| Named keys | `"enter"`, `"esc"`, `"tab"`, `"backtab"`, `"backspace"`, `"space"`, `"up"`, `"down"`, `"left"`, `"right"`, `"home"`, `"end"`, `"pageup"`, `"pagedown"`, `"insert"`, `"delete"` |

Names are case-insensitive (`"Enter"`, `"CTRL-O"`). A terminal sends `Ctrl-i` as `Tab`, so bind `"tab"`.

### How changed keys work

- A key written in the file wins over its default in that mode, also over `q`, `G`, the `g` of `gg` and the digits of a count: binding `"g"` to something else turns `gg` off there, binding `"5"` makes `5` no count there.
- A count still applies to a changed key that takes one (`move_down`, `page_down`, `history_back`, …): with `"J" = "move_down"`, `3J` moves 3 rows.
- Each mode is separate: changing `x` in `[keys.filer]` changes nothing in the viewer, and `"q" = "none"` in `[keys.filer]` leaves `q` quitting in `visual` and `sort`.
- `Ctrl` with a key that has no `Ctrl` binding of its own acts as the key (as without a config), so it follows the key's change: with `"x" = "none"`, `Ctrl-x` does nothing too.
- Only actions that do something in a mode can be bound there (see the table below); binding `paste` in `[keys.viewer]` is a mistake.
- The key hints at the bottom of the lists and the previews follow the change, like the key help (`?`): an unbound action leaves the hint, a moved one shows its new key.

### Actions

| Action | What it does | Modes |
| --- | --- | --- |
| `quit` | Quit kura | all |
| `move_down` | Move down | all |
| `move_up` | Move up | all |
| `page_down` | Page down | filer, viewer, diff, preview, changes, my_changes |
| `page_up` | Page up | filer, viewer, diff, preview, changes, my_changes |
| `half_page_down` | Half page down | viewer, diff |
| `half_page_up` | Half page up | viewer, diff |
| `go_top` | Go to the top | all but visual, sort |
| `go_bottom` | Go to the bottom | all but visual, sort |
| `move_left` | Left pane / parent directory | filer |
| `move_right` | Right pane / parent directory | filer |
| `open` | Open (in the command menu: run; in the compare menu: compare) | filer, changes, my_changes, worktrees, hosts, history, bookmarks, commands, compare |
| `open_external` | Open with the default app | filer, preview |
| `open_editor` | Open in the editor | filer, changes |
| `play_video` | Play the video in the terminal with mpv (q to come back) | filer, preview |
| `toggle_mark` | Mark / unmark | filer |
| `mark_pattern` | Mark files by pattern (folders: end it with /) | filer |
| `unmark_pattern` | Unmark files by pattern (folders: end it with /) | filer |
| `invert_marks` | Invert the marks | filer |
| `mask` | Show only names matching a pattern | filer |
| `compare_dirs` | Compare the two folders and mark the differences (`=`) | filer, compare |
| `compare_names` | Compare the two folders by name | compare |
| `compare_times` | Compare the two folders by modified time | compare |
| `compare_sizes` | Compare the two folders by size | compare |
| `compare_contents` | Compare the two folders by contents | compare |
| `visual_start` | Select a range | filer |
| `yank` | Copy to kura's clipboard | filer |
| `paste` | Paste the clipboard here | filer |
| `copy_to_other` | Copy to the other pane | filer |
| `move_to_other` | Move to the other pane | filer |
| `sync_from_other` | Open the other pane's folder here | filer |
| `sync_to_other` | Open this folder in the other pane | filer |
| `copy_at_paths` | Send `@path`s to an agent / the clipboard | filer, changes |
| `copy_files` | Copy as files to the system clipboard | filer |
| `copy_names` | Copy the names or paths as text (menu) | filer |
| `delete` | Move to the Trash (asks first) | filer |
| `delete_permanent` | Delete permanently (asks first) | filer |
| `rename_start` | Rename | filer |
| `bulk_rename` | Rename the marked entries (or all) in the editor (asks first) | filer |
| `search_start` | Search | filer |
| `search_next` | Next match | filer |
| `search_prev` | Previous match | filer |
| `sort_menu` | Sort menu | filer |
| `toggle_git_filter` | Show only git changes | filer |
| `toggle_hidden` | Show / hide hidden files | filer |
| `toggle_ignored` | Show / hide git-ignored files | filer |
| `toggle_columns` | Size and date columns | filer |
| `count_sizes` | Add up the size of the folder (or the marked folders) (`I`) | filer |
| `diff` | Diff | filer |
| `toggle_text_preview` | Preview in the other pane (an archive: its contents) | filer |
| `toggle_markdown` | Markdown: rendered / source; HTML: image / text | filer, viewer, preview |
| `refresh` | Reload | filer, changes, my_changes, worktrees |
| `toggle_agent_changes` | Files the agent changed | filer, changes, my_changes |
| `toggle_my_changes` | What you did to files (the log for AI) | changes, my_changes |
| `toggle_private` | Private mode: stop / start logging what you do | my_changes |
| `toggle_worktrees` | Git worktrees | filer, worktrees |
| `toggle_hosts` | ssh hosts | filer, hosts |
| `history_back` | Back in the folder history | filer |
| `history_forward` | Forward in the folder history | filer |
| `toggle_history` | Folder history | filer, history |
| `toggle_bookmark` | Bookmark this folder / remove it | filer |
| `toggle_bookmarks` | Bookmarks | filer, bookmarks |
| `remove_bookmark` | Remove the bookmark | bookmarks |
| `zoxide` | Folders zoxide knows (`z`) | filer |
| `find` | Find files by name under this directory (`f`) | filer |
| `make_dir_start` | New folder | filer |
| `undo` | Undo the last file operation (`u`) | filer |
| `command_menu` | [External commands](#external-commands) (`:`) | filer, commands |
| `reload_config` | [Read the config file again](#reading-it-again) (`Ctrl-r`) | filer |
| `sort_confirm` | Sort by the highlighted order | sort |
| `sort_reverse` | Reverse the order | sort |
| `annotate` | Red pen: mark up the image and send it to the agent (`a`) | preview |
| `toggle_fullscreen` | Preview over the whole screen / in the other pane (`f`) | preview |
| `rotate_right` | Turn the image 90° clockwise, the file is not changed (`r`) | preview |
| `rotate_left` | Turn the image 90° counterclockwise, the file is not changed (`R`) | preview |
| `zoom_in` | Zoom the image in, made again with more pixels (`+`) | preview |
| `zoom_out` | Zoom the image out (`-`) | preview |
| `zoom_reset` | Show the whole image again (`=`) | preview |
| `pan_left` | Move the zoomed view left (`H`) | preview |
| `pan_down` | Move the zoomed view down (`J`) | preview |
| `pan_up` | Move the zoomed view up (`K`) | preview |
| `pan_right` | Move the zoomed view right (`L`) | preview |
| `narrow_pane` | Make this pane narrower (`{`) | filer, preview |
| `widen_pane` | Make this pane wider (`}`) | filer, preview |
| `equal_panes` | Make both panes equally wide (`_`) | filer, preview |
| `cancel_task` | Cancel the task running in the background (folder size, copy, move, delete, Trash, compare) (`Esc`) | filer |
| `back` | Close / back | all but filer |
| `help` | Key help (`?`) | all |

The names are the commands of [`src/command.rs`](https://github.com/hanafsky/Kura/blob/main/src/command.rs) in snake_case (`delete_permanent` is `Delete` with the permanent kind).
