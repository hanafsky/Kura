# Writing kura's config file (guide for AI agents)

kura is a two-pane TUI file manager. Its config file (TOML) changes settings, key bindings and adds external commands that run with the entries of the panes. Use this guide when the user asks you to change kura's keys or settings, or to make a key or menu entry that runs a command on files ("select jpg files, press z, get smaller copies").

## How to work

1. Find the file: `kura config path` prints where kura reads it (`$KURA_CONFIG`, else `$XDG_CONFIG_HOME/kura/config.toml`, else `~/.config/kura/config.toml`). It may not exist yet; create it then.
2. Read the file first and change only what the user asked for. Keep the user's other entries and comments.
3. **Always run `kura config check` after writing**, and fix every line it prints until it prints `<file>: ok` and exits with 0. Each mistake is printed as `FILE:LINE: ITEM: REASON`. `kura config check --json` gives the same as JSON, and `kura config schema` prints a JSON Schema of the whole file.
4. Tell the user to press `Ctrl-r` in kura (the action `reload_config`) or to restart it. A file with a mistake is not used. When `[ai]`, `[[commands]]` or `opener` changed, kura shows the change and the user must press `y`: say so, and tell the user exactly what you changed there.
5. Do not try to make kura run or reload anything yourself: only the user's keys reload the config and run external commands.

Rules:

- Never widen `[ai]` (add to `allow`, remove from `deny`, set `claude_settings = false`) unless the user asked for exactly that. Do not add `[ai]` to get access to files for yourself.
- External commands run with the user's rights. Prefer local tools the user already has; do not add commands that send files to the network or delete files unless the user asked for that.
- A command key replaces the default key of the file list (see the actions below). Pick a key the user named; otherwise warn which default key it replaces, or leave `key` out (the command is then in the menu `:`).

## Settings

`[section]` then `key = value`. A setting with an environment variable is overridden by that variable when it is set.

{{SETTINGS}}

`[startup]`, `[preview]`, `watch`, `input_source` and `send_confirm` are read when kura starts: after changing them, kura must be restarted (`Ctrl-r` does not apply them).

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

A running kura accepts `kura msg reveal <path>` (show the entry in the active pane) and `kura msg cd <dir>` (move the active pane), checked by the AI guard. Nothing else can be asked of it.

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
