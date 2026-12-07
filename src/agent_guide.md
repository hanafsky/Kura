# Writing kura's config file (guide for AI agents)

kura is a two-pane TUI file manager. Its config file (TOML) changes settings, key bindings and adds external commands that run with the entries of the panes. Use this guide when the user asks you to change kura's keys or settings, or to make a key or menu entry that runs a command on files ("select jpg files, press z, get smaller copies").

## How to work

1. Find the file: `kura config path` prints where kura reads it (`$KURA_CONFIG`, else `$XDG_CONFIG_HOME/kura/config.toml`, else `~/.config/kura/config.toml`). It may not exist yet; create it then.
2. Read the file first and change only what the user asked for. Keep the user's other entries and comments.
3. **Always run `kura config check` after writing**, and fix every line it prints until it prints `<file>: ok` and exits with 0. Each mistake is printed as `FILE:LINE: ITEM: REASON`. `kura config check --json` gives the same as JSON, and `kura config schema` prints a JSON Schema of the whole file.
4. Tell the user to press `Ctrl-r` in kura (the action `reload_config`) or to restart it. A file with a mistake is not used. When `[ai]`, `[[commands]]`, `opener`, `[preview] video_player` or `[preview] html_renderer` changed, kura shows the change and the user must press `y`: say so, and tell the user exactly what you changed there.
5. Do not try to reload kura's config yourself: only the user's keys do. You may run an external command only with `kura msg run`, and only one the user marked `ai = true` (see `kura msg` below).

Rules:

- Never widen `[ai]` (add to `allow`, remove from `deny`, set `claude_settings = false`) unless the user asked for exactly that. Do not add `[ai]` to get access to files for yourself.
- Never set `ai = true` on a command unless the user asked for exactly that: it lets an AI run the command. `ai = true` needs `mode = "background"` (otherwise `kura config check` reports it); such a command gets only the paths its `run` uses, as placeholders and their `KURA_*` variables.
- External commands run with the user's rights. Prefer local tools the user already has; do not add commands that send files to the network or delete files unless the user asked for that.
- A command key replaces the default key of the file list (see the actions below). Pick a key the user named; otherwise warn which default key it replaces, or leave `key` out (the command is then in the menu `:`).

## Settings

`[section]` then `key = value`. A setting with an environment variable is overridden by that variable when it is set.

{{SETTINGS}}

`[startup]`, `[preview]` (but `herdr_zoom` and `image_scale`), `watch`, `input_source`, `mouse` and `send_confirm` are read when kura starts: after changing them, kura must be restarted (`Ctrl-r` does not apply them).

## Keys

`[keys.<mode>]` binds a key to an action, or removes its binding with `"none"`. Keys not written keep their defaults.

```toml
[keys.filer]
"Q" = "quit"     # quit with Q ...
"q" = "none"     # ... and not with q
"ctrl-n" = "move_down"
```

Writing keys: {{KEY_NOTATION}}

- A key written in the file wins over its default in that mode (also over `q`, `G`, the `g` of `gg` and the digits of a count).
- Each mode is separate. Only the actions listed for a mode can be bound there; anything else is a mistake.
- A terminal sends `Ctrl-i` as `Tab`: bind `"tab"`.
- Dialogs, text input (search, rename) and the key help cannot be changed.

### Modes

{{MODES}}

### Actions

{{ACTIONS}}

## External commands (`[[commands]]`)

```toml
[[commands]]
name = "Shrink the image into the other pane"
run = "magick {file} -resize 50% {other_dir}/{stem}-small.{ext}"
key = "Z"
mode = "background"
```

{{COMMAND_FIELDS}}

`run` is **not handed to a shell**. A string is split into words at blanks: `'...'` keeps everything inside as written, `"..."` keeps blanks (`\"` is a quote), `\` keeps the next character. A list is taken as the words. `$`, `*`, `|`, `;` and `>` are just characters. The first word is the program.

Placeholders are filled into each word on its own, so a file name with spaces stays one argument. `{{` and `}}` are braces; an unknown placeholder is a mistake. This applies inside a `sh -c` script too: write `${{name}}` for the shell's `${name}`.

{{PLACEHOLDERS}}

The same paths are in the environment of the command: `KURA_FILE`, `KURA_FILES` (one path per line), `KURA_DIR`, `KURA_OTHER_DIR`, `KURA_OTHER_FILE`. For pipes, loops or `&&`, run a shell yourself and read them:

```toml
[[commands]]
name = "Make it executable"
run = ["sh", "-c", 'chmod +x "$KURA_FILE" && ls -l "$KURA_FILE"']
mode = "background"
```

Never paste a placeholder into the `sh -c` script itself (`sh -c "convert {file} ..."`): a file name would then be read as shell code. Pass it as an argument after the script (`["sh", "-c", 'convert "$1" ...', "sh", "{file}"]`) or use the environment variables.

The command runs in the active pane's folder; afterwards both panes are read again. With `mode = "terminal"` (default) kura gives it the screen; `wait` says when kura waits for Enter afterwards. `mode = "background"` suits jobs that need no input; the status line shows how it ended. Commands are refused in a pane on an ssh host. A command with a mistake is left out.

## `[ai]` and the AI guard

kura runs with the user's rights, outside any agent sandbox. Requests from an AI (`kura msg`) are checked by kura's AI guard:

- **Allow list**: an AI may only touch the folder kura was started in, the other git worktrees of its repository, and the folders of `[ai] allow` (absolute, `~/…`, relative to the start folder, or `"host:/path"` for an ssh host; no patterns).
- **Deny list**: inside those, places matching `[ai] deny` (gitignore-like patterns: `"~/.ssh"`, `"*.pem"`, `".env"`) or the `Read(...)` rules of Claude Code's `permissions.deny` (`~/.claude/settings.json`, and `.claude/settings.json` / `.claude/settings.local.json` of the start folder; `[ai] claude_settings = false` turns this off) are refused.
- When a request is refused, `kura msg` exits with a non-zero status and prints the reason, e.g. `kura: AI guard refused cd: the path is outside the folders AI may use (start folder, its worktrees, [ai] allow)` or `kura: AI guard refused reveal: the path is denied by [ai] deny`. The reason never names the place. Do not try another way to reach the path: ask the user.
- A mistake in the config file that may drop `[ai] deny` (a mistake in `[ai]`, a TOML syntax error, a file that cannot be read) makes kura refuse **every** request from an AI until the file is fixed and reloaded. So check the file with `kura config check` after every change.

Details: https://hanafsky.com/Kura/docs/ai-safety/

## `kura msg`

`kura msg` drives a running kura. Every request counts as coming from an AI: it is checked by the AI guard and written to kura's AI log (`ai-actions.log`).

```sh
kura msg state                      # what the panes show
kura msg do move_down --count 3     # carry out an action (the list is below)
kura msg do copy_to_other           # c: copy the marked entries (or the one under the cursor) to the other pane
kura msg run "Half-size copies"     # run a [[commands]] entry that has ai = true
kura msg cd src                     # move the active pane
kura msg reveal src/main.rs         # show the entry, cursor on it
kura msg plan plan.json             # propose file operations; the user approves them (below)
kura msg list                       # the running kura
```

- `do`, `run`, `state` and `list` print one line of JSON: `{"ok":true,...}`, or `{"ok":false,"error":"...","reason":"..."}`. `reason` is one of `outside` (not in the folders AI may use), `denied` (`[ai] deny` or a Claude Code `Read` rule), `not_exposed` (not an action or command AI may use), `prompt` (the user has a prompt or dialog open), `viewer` (the text viewer or the gallery is open: only `back` works there), `unknown` (no such command), `ambiguous`, `broken` (kura could not read its AI rules), `busy` or `error`. `reveal` and `cd` print nothing on success and the reason on stderr.
- Exit status: 0 done, 1 refused or failed, 2 no kura reached (`reason`: `no_kura`, `ambiguous` or `not_here` with the `candidates`, or `unreachable`).
- `state` answers `{"ok":true,"state":{"mode":"filer","active":"left","preview":false,"left":{"hidden":false,"dir":"/abs/dir","host":null,"cursor":"a.txt","marked":["a.txt"]},"right":{"hidden":true},"tasks":[],"finished_tasks":[]}}`. A pane in a place AI may not use shows only `"hidden": true`, and entries AI may not use are left out. `tasks` lists the copies, moves, deletions and comparisons running in the background or waiting (`job`: `copy`, `move`, `delete`, `trash` or `compare`) (`{"id":3,"job":"copy","items":2,"state":"running","item":1,"name":"a.txt"}`).
- `do copy_to_other` copies in the background. Done within two seconds, the answer is its result (`{"ok":true,"message":"Copied 1 item(s) to …"}`); otherwise `{"ok":true,"task":{"id":3,"state":"running"},...}`: the copy goes on, so do not ask for it again; `state` lists it under `tasks` until it is done, then under `finished_tasks` (the last 8) with how it ended: `{"id":3,"job":"copy","items":2,"result":"ok","done":2,"failed":0,"skipped":0}` (`result` is `ok`, `failed` or `cancelled`).
- Which kura: a program started by kura (`KURA_SOCKET`) reaches that kura. Otherwise `--pane <herdr pane id>` or `--terminal <hc terminal id>` names it (or `--socket`). Without those, inside herdr only the kura in your workspace is used; inside Herdr.app (`HC_TERMINAL_ID`) nothing is sent; outside both, the most recently started one. When it is not clear (several in your workspace: `ambiguous`; none there or in Herdr.app: `not_here`), nothing is sent: pick one from `candidates` (or `kura msg list`) with `--pane` / `--terminal`.
- While the user has a prompt or dialog open (rename, delete confirmation, ...), `do` and `run` are refused. Never try to answer the user's dialogs.
- When a request is refused, do not try another way to reach the path or to do the same thing: ask the user.

The actions AI may use (`kura msg do <action>`); every other action (deleting, renaming, moving, pasting, quitting, reloading, opening files in other programs) is refused:

{{AI_ACTIONS}}

Folders a pane would move to (`move_left` / `move_right` to the parent, `sync_*`, `history_*`) and, for `copy_to_other`, every entry copied (with what is inside it) and where it goes are checked by the AI guard first. While the preview (`toggle_text_preview`) is on, the entry it would show must be one AI may use too; otherwise the preview is closed and the request refused.

## What the user did (`kura log`)

The user moves, renames, copies and deletes files in kura while you work. Before you start, and whenever a path you use is gone, run `kura log --since 10m --under .`: it lists those changes under the folder (oldest first; `--json` for one JSON object per line), so that you go on with the new paths. Private places never appear in it (a side shown as `<private>` is one you may not know), and nothing is logged while the user's kura is in private mode.

## Plans: file operations the user approves (`kura msg plan`)

To move, rename, copy, make folders or move to the Trash on the user's behalf, do not change the files yourself: write a **plan** and send it to kura. kura shows it to the user on an approval screen (the steps, what each folder will hold afterwards, warnings); **the user** chooses the steps and runs them with `y`, or rejects the plan. Everything that ran can be undone in kura with `u`. You cannot approve a plan or undo anything yourself.

```sh
kura msg plan plan.json             # waits for the user's answer, prints it as JSON
kura msg plan - < plan.json         # the plan from stdin
kura msg plan plan.json --no-wait   # returns once kura shows it (no result)
```

```json
{
  "version": 1,
  "title": "Sort the photos by month",
  "steps": [
    {"op": "mkdir", "path": "photos/2024-05"},
    {"op": "move", "from": "photos/IMG_0001.jpg", "to": "photos/2024-05/"},
    {"op": "move", "from": "photos/IMG_0002.jpg", "to": "photos/2024-05/may-2.jpg"},
    {"op": "rename", "path": "notes.txt", "to_name": "notes.md"},
    {"op": "copy", "from": "report.pdf", "to": "backup/report.pdf"},
    {"op": "trash", "path": "tmp/build.log"}
  ]
}
```

- `op` is one of `move`, `copy`, `rename`, `mkdir`, `trash`. Deleting for good is not possible in a plan (`delete` is refused: use `trash`). Steps run in order, so make a folder (`mkdir`, one level at a time) before moving into it.
- `to` (move, copy) is the **new path** of the entry. Ending in `/`, it is the folder the entry goes into, keeping its name. `to_name` (rename) is a name, not a path.
- Paths are absolute or relative to the folder **kura was started in** (not your working directory; `kura msg list` shows it), and may not contain `..`. Local paths only: ssh hosts are not supported in plans. At most 1000 steps.
- Every step is checked by the AI guard: a step outside the folders AI may use, or touching a denied place (or a folder holding one), is shown as refused and cannot be chosen. Steps are checked again right before they run.
- A step whose source is missing, whose folder is missing, or whose destination is taken is shown with a warning and left out unless the user takes it. A taken destination is moved to the Trash before it is replaced.
- While the approval screen is open, other requests (`do`, `run`, `cd`, another plan) are refused with `reason` `prompt`.
- The answer once the user has run the plan: `{"ok":true,"approved":true,"summary":{"done":4,"failed":0,"skipped":1,"refused":1,"cancelled":0},"steps":[{"step":1,"op":"mkdir","status":"done"},...]}`. `status` is `done`, `failed` (with `error`), `skipped` (the user left it out), `refused` (with `error` and `reason`) or `cancelled` (the user stopped the run). Rejected: `{"ok":false,"error":"The user rejected the plan","reason":"rejected"}` (exit status 1). A plan that does not parse: `reason` `invalid`, with the step named (`step 3: ...`).
- Do not send the same plan again after a rejection or a refusal: ask the user what to change.

## Examples

"Select jpg files, press z and get half-size copies next to them" (needs ImageMagick):

```toml
[[commands]]
name = "Half-size copies"
run = ["sh", "-c", 'for f in "$@"; do magick "$f" -resize 50% "small-$(basename "$f")"; done', "sh", "{files}"]
key = "z"
mode = "background"
```

"Zip the marked files into the other pane":

```toml
[[commands]]
name = "Zip into the other pane"
run = "zip -j {other_dir}/archive.zip {files}"
mode = "background"
```

"Open files with VS Code when I press o":

```toml
[general]
opener = "code -r"
```

"Quit with Q instead of q, and move with Ctrl-n / Ctrl-p":

```toml
[keys.filer]
"Q" = "quit"
"q" = "none"
"ctrl-n" = "move_down"
"ctrl-p" = "move_up"
```

"Start sorted by date, newest first, without hidden files" (applies at the next start):

```toml
[startup]
sort = "mtime"
reverse = true
hidden = false
```

"Let the agent also use ~/notes, but never .env files" (only because the user asked):

```toml
[ai]
allow = ["~/notes"]
deny = [".env"]
```
