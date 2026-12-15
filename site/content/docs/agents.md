+++
title = "Agent terminals"
description = "Supported agent terminals (herdr, Herdr.app, tmux, Rex; Orca and T3 Code through kura mcp), the herdr plugin, keys for Herdr.app and Rex, Y (@path to an agent), A (files the agent changed), W (worktrees), kura msg and kura mcp."
weight = 7
+++

kura is meant to sit beside coding agents such as Claude Code. Where it can, it uses the agent terminal (ADE) or terminal multiplexer it runs in, detected from the environment.

## Supported agent terminals {#supported-ades}

| | herdr | Herdr.app / herdr-core | tmux | Rex | Orca / T3 Code | Anything else |
| --- | --- | --- | --- | --- | --- | --- |
| Detected by | `HERDR_ENV=1` and `HERDR_SOCKET_PATH` | `HC_TERMINAL_ID` | `TMUX` and `TMUX_PANE` | `REX_BLOCK` | `TERM_PROGRAM=Orca` / `TERM_PROGRAM=t3code` (looked at first) | — |
| kura talks through | herdr's socket | the `hc` command | the `tmux` command | the `rex` command | — | — |
| [`Y`](#y-send-path-to-an-agent): type `@path` into an agent | yes | no (clipboard) | yes | yes | no (clipboard) | clipboard |
| [When an agent finishes](#when-an-agent-finishes) | yes | yes | no | no | no | no |
| [`W`](#w-worktrees): agents per worktree | yes | yes | yes | yes | no | no |
| Zoom kura's pane (`[preview] pane_zoom`) | yes | no | no | no | no | no |
| [`kura msg`](#kura-msg) goes to | the kura in the sender's workspace | the kura you name | the kura started last | the kura started last | the kura started last | the kura started last |
| [`kura mcp`](#kura-mcp) picks | the kura in the agent's workspace and tab, else by start folder | by start folder | by start folder | by start folder | by start folder; see [setup](#orca-and-t3-code) for T3 Code started from a herdr pane | by start folder |

**Orca and T3 Code are looked at first.** Their terminals are not panes of herdr, Herdr.app, tmux or Rex, but an app started from such a pane hands `HERDR_*`, `HC_TERMINAL_ID`, `TMUX` or `REX_BLOCK` down to its terminals. So when `TERM_PROGRAM` is `Orca` or `t3code`, kura takes none of those for its own: `Y` copies to the clipboard instead of typing into a pane outside the app, and a `kura msg` or `kura mcp` run in such a terminal does not look for a herdr workspace. T3 Code's agents do not run in its terminal, so their `kura mcp` does not see `TERM_PROGRAM=t3code`: with T3 Code started from a herdr pane, it still picks a kura in that herdr workspace and tab first, when one is open there. A tmux you start inside such a terminal sets `TERM_PROGRAM=tmux` itself (tmux 3.2 and later) and is used as tmux. One case is not prevented: with the app started from a herdr pane **and** tmux inside the app's terminal, kura sees `TERM_PROGRAM=tmux` together with herdr's variables and takes it for herdr, as it does for tmux inside herdr. kura cannot type into the agents of these apps; they reach kura with [`kura mcp`](#orca-and-t3-code).

Otherwise, when several apply, the first wins, in this order: **herdr, Herdr.app, tmux, Rex**. Rex comes last because it is the outermost terminal: herdr, Herdr.app or tmux started in a Rex block keep `REX_BLOCK`, and still win. Other terminals started from a Rex block (an editor's built-in terminal, another ADE; Orca and T3 Code are already set apart above) keep `REX_BLOCK` too: where `TERM_PROGRAM` is set to something other than `rex`, kura does not count itself as inside Rex. A terminal that leaves `TERM_PROGRAM` as it was (kitty or Alacritty started from a Rex block, for example) cannot be told apart this way: there kura still takes itself to be in the Rex block. So herdr running inside an `hc` terminal is herdr, and herdr or Herdr.app started from a tmux pane (which hands `TMUX` down) stay herdr and Herdr.app. tmux inside herdr is herdr too: `Y` then sends to herdr's agent panes, not to tmux's. One exception: **tmux inside Herdr.app** is tmux when kura's terminal is the tmux pane `TMUX_PANE` names (kura asks tmux for that pane's tty once at start and compares it with its own); if it is not, or tmux does not answer, Herdr.app wins as above. Herdr.app cannot type into an agent anyway, so `Y` then reaches tmux's agent panes; following the agents' status (`on_done`) and `hc ls` in `W` are left out.

## The herdr plugin

The plugin opens kura as a pane of [herdr](https://herdr.dev/), next to your agents, in the directory of the focused pane.

Install the `kura` binary first ([Installation](@/docs/install.md)). The plugin does not build kura; it runs `kura` from the `PATH` of the herdr **server** (make sure the folder kura is in is on it: `~/.local/bin` for the install script, `~/.cargo/bin` for Cargo; Homebrew's is usually there already). On macOS, run `kura --version` once in a terminal first: if the binary was downloaded with a browser, Gatekeeper blocks it, and from a plugin pane that only shows up as a pane that closes at once (see the macOS note under Installation). Then, with herdr 0.9.5 or later:

```sh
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

You can also run an action from the shell: `herdr plugin action invoke kura.open`. Quitting kura (`q`) closes its pane. To try a local checkout, use `herdr plugin link /path/to/Kura` instead of `install`. If nothing opens, check `herdr plugin log list --plugin kura` (when `kura` is not on the server's `PATH`, the plugin also says so in a herdr notification).

About the popup:

- A popup receives every key, including `Esc` and the herdr prefix, so you cannot switch panes while it is open. `Esc` does not close it; quit kura with `q`.
- A popup has no pane ID (no `HERDR_PANE_ID`) and is not part of the layout. Use the split when kura should stay beside your agents.
- It does not open while another herdr popup or modal (Settings, Copy mode) is open.

### Open kura in new worktrees

The plugin can also open kura whenever herdr creates a worktree (`herdr worktree create` or the `worktree.create` socket method): it splits kura to the right of the new worktree's pane, in that worktree, without moving the focus — also when that workspace is not the focused one. It is **off by default**, because event hooks run for everyone who installed the plugin. To turn it on, create an empty file in the plugin's config directory:

```sh
touch "$(herdr plugin config-dir kura)/open-on-worktree-created"
```

Delete the file to turn it off again; no restart is needed.

{{ <clip name="herdr" lang="en" /> }}

## Herdr.app: open kura with a key {#herdr-app}

Herdr.app has no plugins, but a key in `~/.config/herdr-app/keys.json` can run its `terminal.open` command, which starts a program next to the focused pane. Add one line to the `global` section you already have; do not replace the file, or Herdr.app's other keys are gone:

```json
  "global": {
    …the keys already there…,
    "cmd-shift-k": {"command": "terminal.open", "args": {"argv": ["kura"], "place": "right"}}
  },
```

Herdr.app reads the file as soon as you save it. If the file is not valid, it keeps the last good version and writes why to `~/.config/herdr-app/keys.error`; a binding whose arguments are wrong shows an error toast when you press the key.

- **Folder**: kura starts in the focused pane's current folder (where its shell has `cd`'d to, not where it was started), so press the key while the agent's pane has the focus. `"folder": "/Users/you/src/app"` in `args` picks a folder instead (a full path: `~` is not expanded there).
- **Where**: `"place": "right"` splits to the right of the focused pane, `"down"` below it, `"tab"` (the default) opens a new tab. Right and down do not work while a terminal inside a layout block (a mod's panel) has the focus.
- **Full screen**: to open kura on the right and zoom its pane at once (as `pane.zoom`, `cmd-shift-enter` by default, does), start it through `sh`, which zooms the new pane with Herdr.app's `herdr-app` command first. The `herdr-app` command must be on herdr-core's `PATH`:

  ```json
  "cmd-shift-k": {"command": "terminal.open", "args": {"argv": ["sh", "-c", "herdr-app do pane.zoom >/dev/null 2>&1; exec kura"], "place": "right"}}
  ```

  The zoom ends when you quit kura, as its pane closes.
- **Quitting** kura closes its pane.
- **`kura` not found**: Herdr.app starts `argv` without a shell, using the `PATH` of herdr-core (on macOS, your login shell's). If the folder kura is in is not on it, give the full path, for example `"argv": ["/Users/you/.local/bin/kura"]`; aliases and shell functions do not work there. As with the herdr plugin, run `kura --version` once in a terminal first on macOS.

Choosing the key:

- Pick a free `cmd-` key: look at the `global` and `terminal` sections of your `keys.json` first. In the default keys, `cmd-d` splits to the right and `cmd-p` opens the picker, while `cmd-shift-k` is free.
- Avoid plain `ctrl-` letters: they belong to the program in the terminal (`ctrl-c`, `ctrl-r`, `ctrl-a`, `ctrl-e`, … in the shell, Claude Code and kura). On a Mac, `alt-` (Option) letters type characters on many keyboard layouts.
- **Once you edit `keys.json`, the file is yours**: Herdr.app no longer adds the new default keys of later versions to it (an untouched file gets them on upgrade). Read the release notes and add new keys by hand.

A kura opened this way also receives the requests of [`kura mcp`](#kura-mcp): Herdr.app has no workspaces or tabs to match, so an agent's `show` and `ask_edit` go to the kura whose start folder holds the agent's working folder. Opening kura from the agent's pane makes that kura. A kura started higher up (in your home folder, …) also holds the agents below it; when several do, the one you used last is chosen.

Optionally, `~/.config/herdr-app/programs.json` sets how kura's panes are named and shown (`icon` is a path inside `~/.config/herdr-app`; leave it out to keep a plain tile). If the file already exists, add the `kura` entry to its `programs`:

```json
{ "programs": { "kura": { "name": "kura", "tile": "#b33a2a" } } }
```

kura is a terminal program, so it needs no Herdr mod; `terminal.open` is enough.

## Rex: open kura with a key {#rex}

Rex reads `~/.config/rex/init.lua` (create it if it is not there). Custom actions defined there can be bound to keys, so a key can open kura beside the focused block. Add the following, then run `rex config reload`:

```lua
-- Open kura beside the focused block, in that block's working directory.
local function open_kura(ctx, zoom)
  local p = rex.block.call("com.superlogical.terminal", "process", { block_id = ctx.block_id })
  local cwd = p and p.foreground and p.foreground.cwd
  local r, err = rex.session.new_split{
    anchor_id = ctx.block_id, direction = "horizontal", side = "after", focus = true,
    layout = rex.layout.block{
      flavor = "com.superlogical.terminal.shell",
      options = { command = { "kura" }, cwd = cwd },
    },
  }
  if err ~= nil then error(err, 0) end
  if zoom then rex.session.zoom_block{ block_id = r.block_ids[1], zoomed = true } end
end

rex.action{ name = "kura", title = "Open kura", run = function(ctx) open_kura(ctx, false) end }
rex.action{ name = "kura_zoom", title = "Open kura (full screen)", run = function(ctx) open_kura(ctx, true) end }

rex.bind("cmd+shift+f", "kura")
rex.bind("cmd+shift+g", "kura_zoom")
```

- **Folder**: kura starts in the working folder of the program in the focused block (the shell's, after `cd`), so press the key while the agent's block has the focus.
- **Full screen**: `kura_zoom` opens kura the same way and zooms its block.
- **Quitting** kura closes its block.
- **Other ways in**: the actions also show in the command palette (search for "Open kura"), and `rex do kura` runs one from a shell.
- **Choosing the key**: a shortcut set in the Rex app itself wins over `init.lua`. If the key does nothing, the app has its own shortcut for it: pick another key. `rex keymap` lists the bindings `init.lua` made.
- **`kura` not found**: Rex starts `command` through your login shell's environment, so kura must be on that `PATH`; give the full path in `command` otherwise.

## `Y`: send @path to an agent {#y-send-path-to-an-agent}

`Y` takes the entry under the cursor or all marked entries and writes them as `@path` references, the form coding agents such as Claude Code read: `@src/main.rs @"docs/my notes.md"`. Paths are relative to the directory kura was started in (paths outside it stay absolute) and separated by spaces; a path with spaces is quoted as `@"..."`. `KURA_AT_PATH=absolute` always writes absolute paths.

**Inside herdr**, `Y` types the references into an agent pane through herdr's socket, followed by a space and without pressing Enter. Targets are the agents in kura's workspace other than kura's own pane, and the paths are relative to that agent's working directory.

- With one agent, `Y` sends right away.
- With several, a dialog asks which one: `j` / `k`, `Enter` sends, `Esc` / `q` cancels.
- `KURA_SEND_CONFIRM=always` shows the dialog for a single agent too, so one key press never types a path into an agent's input — useful when some paths must not reach an outside LLM.
- Without an agent pane, `Y` falls back to the clipboard.

**Inside tmux**, `Y` works the same way with `tmux send-keys -l` (typed as is, without pressing Enter). Targets are the panes of kura's tmux session other than kura's own whose program is a coding agent — `claude`, `codex`, `gemini`, `opencode`, `aider`, `amp`, `goose`, `crush`, `cursor-agent`, `qwen` or `copilot`, as tmux shows it in `pane_current_command` (some versions of Claude Code show their version number instead, e.g. `2.0.14`; kura counts that as Claude Code too). An agent run by `node`, `bun`, `deno` or `python` is found from the command line of the pane's foreground process (`ps`). Agents in kura's window come first; the paths are relative to the agent pane's current directory. kura asks tmux in the background, so a slow tmux does not hold up the screen.

Nothing is typed, and the paths are copied to the clipboard instead with the reason in the status line, when:

- `synchronize-panes` is on in the agent's window or in kura's: the keys would reach the other panes too, kura's own among them, where they would be read as kura's keys;
- the agent pane is in a mode (copy mode, …), which would take the text as its keys (kura does not take the pane out of it);
- a path has a control character (a newline, an escape), which would act as a key.

The panes are checked when the agents are listed and again just before typing. An agent behind an interpreter is found from its command line as `ps` prints it, with the arguments joined by spaces: a path with spaces is read as far as it can be (`node /Users/me/My Tools/codex` is found), but not when the interpreter's own path has a space.

**Inside Rex**, `Y` works the same way with the `rex` command (`rex send`: typed as is, without pressing Enter). Targets are the terminal blocks (panes) of kura's Rex session other than kura's own in which one of the coding agents above runs. kura asks Rex for each block's foreground process (`rex block call -b BLOCK process`) and goes by its name, the path it was started through, its first argument and, for `node`, `python` and the like, the script it runs. Only the foreground process counts, because that is where the text goes: while an agent has an editor, a pager or a shell in front, its block is not a target, and kura asks once more just before typing. Agents in kura's tab come first; the paths are relative to the agent's working directory. kura uses the `rex` in `REX_BIN_DIR` (Rex sets it; used when it is an absolute path), else the one on `PATH`; it only talks to the server in `REX_SERVER` and never starts one. `Y` and `W` ask in the background. Looking for the agents ends after four seconds in all, and at most 64 blocks are asked; for `W`, if blocks were left unasked, the status line says how many (`R` reads again). A path with a control character is not typed, as in tmux. Rex has no way to tell kura that an agent finished, so [`on_done`](#when-an-agent-finishes) does nothing there.

The red pen of the preview (`a`, see [Red pen](@/docs/preview.md#red-pen)) sends a marked-up image the same way, with a request to fix what is marked and its numbered notes.

**Elsewhere** (and in Herdr.app), `Y` copies to the system clipboard. The text is sent with the OSC 52 escape sequence, which works through tmux, herdr and ssh. Because kura cannot tell whether the terminal accepted it, it also writes it with `pbcopy` (macOS), `wl-copy` / `xclip` (Linux) or `clip.exe` (WSL) — except over ssh (`SSH_CONNECTION`, `SSH_TTY` or `SSH_CLIENT` set), where only OSC 52 is used. Inside tmux, set `set -g set-clipboard on` in `~/.tmux.conf`. `KURA_CLIPBOARD` changes this: `auto` (the default, as above), `osc52` (OSC 52 only) or `native` (the native tools only).

### Claude Code's `/ide` (experimental) {#claude-ide}

With `claude_ide = true` in [`[agent]`](@/docs/config.md#agent) of the config file, kura also acts as an "IDE" that Claude Code can connect to, and `Y` sends to it directly. This uses **Claude Code's IDE protocol, which Anthropic does not document**: it follows what [claudecode.nvim](https://github.com/coder/claudecode.nvim) and [yazi-claude-ide](https://github.com/FunnyQ/yazi-claude-ide) found out, and a new Claude Code may change it without notice. It is off by default.

1. Start kura in your project. It listens on `127.0.0.1` only and writes a lock file to `~/.claude/ide/` (`$CLAUDE_CONFIG_DIR/ide/` when that is set) with a random token; a connection without the token is refused. The lock file lists the folder kura was started in and the local folders of both panes at startup (never `/` or your home folder, which would match a Claude Code started anywhere below them), and goes away when kura ends. `/ide` lists kura for a Claude Code running in one of these folders.
2. Run `claude` in the same folder (in another pane) and type `/ide`, then choose kura. The status line says when Claude Code connects or disconnects.
3. `Y` now puts the marked entries (or the entry under the cursor) into Claude Code's prompt as `@` mentions, one per entry, whole files and folders. Claude Code reads them when you submit the prompt; kura sends paths, never the contents. The status line says how many were sent. Up to 100 at a time: with more marked, nothing is sent.

- While no Claude Code is connected, `Y` works as described above (an agent pane in herdr, tmux or Rex, or the clipboard) and the status line adds that Claude Code is not connected.
- Only local files are sent: in a pane on an ssh host or inside an archive, `Y` refuses. Entries denied to AI (`[ai] deny`, Claude Code's settings) are never sent; `Y` says so instead.
- Moving the cursor tells Claude Code nothing: only `Y` sends.
- With `send_confirm = "always"` (`KURA_SEND_CONFIRM=always`), `Y` asks first in the same dialog as in herdr, tmux and Rex, with Claude Code as the target: `Enter` sends, `Esc` / `q` cancels. With several Claude Codes connected, `Y` sends to all of them.
- **Claude Code's edits show in kura as diffs.** While kura is connected, Claude Code prints "Opened changes in kura" instead of the diff in its terminal (it does so with any IDE). kura shows the change in the diff viewer — removed lines in red, added lines in green — and **you still answer Yes or No in Claude Code**: kura never accepts or rejects an edit for you. The diff closes when you have answered there. It opens by itself only over the file list; while you are in a dialog or a viewer, the status line says a diff came, and it opens when you are back in the file list (`q` / `Esc` closes it). kura compares in memory and writes nothing to the disk.
- **A diff shows in kura only when Claude Code asks Yes / No before an edit.** In auto mode or with accept edits on (`Shift+Tab`), Claude Code edits without asking, so no diff comes to kura either.
- Paths denied to AI are shown too: the diff goes to your screen only, and nothing goes back to the AI.
- kura keeps up to 8 diffs; past that the oldest goes (Claude Code closes the diffs you answered, so these are ones left behind).
- When kura cannot show a change — a file larger than 1 MiB or with more than 20,000 lines, something that is not a file, or 4 diffs still being made (files on a hung network mount, say) — the status line says so in red. **Claude Code shows no diff either then**: answer No if you are not sure of the change.
- A change of the line endings only (CRLF → LF and alike) is said above the diff. A diff longer than 5,000 lines is cut, and its title says so.
- Problems with the server (the port, the lock file) are said once in the status line, and the feature stops; kura goes on as without it.

## Files changed by the agent

`A` lists the files a Claude Code session edited, newest first, in the current pane. kura cannot see this by itself: a `PostToolUse` hook appends the absolute path of each file the agent edits (`Edit`, `Write`, `NotebookEdit`) to a log, one path per line, and kura reads that log.

Add the hook to `~/.claude/settings.json` (all projects) or to a project's `.claude/settings.json`. It needs [`jq`](https://jqlang.org/) (`brew install jq`, `apt install jq`; on Windows `winget install jqlang.jq`) and a POSIX shell:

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

- The log is `$XDG_STATE_HOME/kura/agent-changes.log`, by default `~/.local/state/kura/agent-changes.log`: one file for all projects, outside the project so it never shows up as an untracked file. `KURA_AGENT_LOG` uses another file; the hook and kura must see the same value.
- Every agent with the hook adds to the same log. When an agent must be kept apart (for example one that runs on an in-house LLM only), give it and the kura you use with it their own `KURA_AGENT_LOG`; otherwise the paths it touched stay in the shared log for everyone to read.
- kura lists only files under the directory it was started in, each once. Only the last 1 MiB of the log is read; delete the file to start over.
- While the list is open, the log is watched (unless `KURA_WATCH=off`; then press `R`), so new edits show up by themselves. As in the file list, files changed in the last 10 seconds, and those changed since kura started, are highlighted.
- Files that no longer exist stay in the list, dimmed and marked `(deleted)`; `Enter` on one goes to the directory it was in.
- Only edits made with the file tools are logged. Files changed by shell commands the agent runs (`mv`, `rm`, `sed -i`, formatters, …) are not.

In the list: `j` / `k` or `↓` / `↑` (with a count such as `5j`), `gg` / `G` or `Home` / `End`, and `PageDown` / `PageUp` move, `Enter` goes to the file (closing the list), `e` opens it in your editor (Office documents and PDFs with the default application), `Y` copies or sends it as `@path`, `R` re-reads the log, `Tab` shows what you did instead ([`kura log`](#what-you-did-kura-log)), and `A`, `q` or `Esc` closes the list.

### When an agent finishes {#when-an-agent-finishes}

Inside herdr and Herdr.app, kura follows the status of the agents and notices when one goes from working to waiting for input (`working` → `idle` / `done`). It then re-reads both panes (panes on an ssh host are left alone) and the `A` list if it is open, and says `<agent> finished its work (A: see the changes)` in the status line. `[agent] on_done` chooses what happens:

- `"notify"` (default): as above.
- `"open_changes"`: also opens the `A` list, but only when the file list is shown; over a prompt, a dialog or another list it only says so.
- `"off"`: nothing.

Which agents: in herdr, those in kura's workspace (other than kura's own pane), through herdr's `events.subscribe`. In Herdr.app, which has no workspaces, the terminals working in the directory kura was started in or below it, through `hc events`; a terminal in a directory above it (the home, …) is not followed. When the connection is lost (herdr restarted, …), kura connects again by itself after a pause. Elsewhere (tmux and Rex included: they cannot tell kura when an agent finishes), nothing runs.

## What you did: `kura log` {#what-you-did-kura-log}

The other way round from `A`: kura logs what **you** do to files, so that an agent learns that a file it works on was moved, renamed or thrown away, instead of carrying on with the old path. Tell your agent to read it, e.g. in the project's `CLAUDE.md`:

```markdown
Before you start, and when a path you use is gone, run `kura log --since 10m --under .`:
it lists the files the user moved, renamed, copied or deleted in kura.
```

```sh
kura log                          # everything, oldest first
kura log --since 10m --under .    # the last 10 minutes, about this folder only
kura log --since 2026-11-30T12:00:00Z --json   # one JSON object per line
```

- `--since` takes `30s`, `10m`, `2h`, `3d` or a UTC time. The text prints one change per line — the time (local time), the operation, `old -> new` and which kura did it (`herdr w1 t2 p3`, `hc t5` or `pid 123`) — while the file and `--json` keep UTC. `--under DIR` keeps the changes whose old or new path lies in `DIR` (`host:/path` for an ssh host): what happened in other projects stays out. To open a directory named `log`, write `kura ./log`.
- Each line: `time` (UTC, milliseconds), `seq` (a number per kura), `op` (`copy`, `move`, `rename`, `bulk_rename`, `mkdir`, `trash`, `delete`, `undo`, `plan_move`, `plan_copy`, …), `from` / `to` (real paths, `host:/path` on an ssh host; `null` for a new folder or a removal), `result` (`ok`, `failed`, `undone`), `group` (the files one key moved), `undoes` (for an undo: the group it took back), `by` (`user`, or `agent` for what an AI asked through `kura msg`) and `instance` (which kura: pid, start time, start folder, herdr workspace / tab / pane or hc terminal). Only paths are written: never the contents.
- In kura, `Tab` in the `A` list shows the same changes under the start folder, newest first: `Enter` goes to the file, `p` switches private mode, `Tab` goes back to the agent's changes.

### Several kura

All kura write to one log, `$XDG_STATE_HOME/kura/human-changes.log` (by default `~/.local/state/kura/human-changes.log`; folder `0700`, file `0600`). A file moved in the kura of one herdr tab reaches the agent of another tab: readers choose lines by place (`--under`), not by kura. Each write opens the file, takes a lock, writes and closes, so lines never mix; the kura that trims old lines (older than `[log] keep_days`, 7 by default; beyond `[log] keep_lines`, 10000 by default) writes a new file and renames it, under the same lock, so no other kura's line is lost. Lines are sorted by time, and by `seq` within one kura. Undo stays inside the kura that did the operation. `[log] human_changes = false` turns the log off.

### Private places and private mode {#private-places-and-private-mode}

The paths of private places are never written to the file, not even hashed: an agent can read the file itself, so hiding them later would not do. Private are the places of `[ai] deny`, the `Read(...)` rules of Claude Code's `permissions.deny` (the user's, and those of the project each path is in, found by walking up from the path, whichever kura it was), `[log] private`, and `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.config/gh` and other places of keys. Paths are checked as written and as their real path (links and `..` resolved). A settings file kura cannot read makes its project private.

| Operation | Logged |
| --- | --- |
| Inside private places only | nothing |
| Out of a private place | `to` only; `from` is `"<private>"` |
| Into a private place | `from` only; `to` is `"<private>"` |
| Deleting a private file | nothing |

**Private mode**: started with `kura --private` or `KURA_LOG=off`, or in a private folder, a kura logs nothing at all and the status line shows `🔒 private`. `p` in the list turns it off for that kura only (and on again); even then, private places stay out. Moving into a private folder later does not turn it on: the table above applies.

## `W`: worktrees {#w-worktrees}

`W` lists the git worktrees of the current pane's repository (`git worktree list --porcelain`). Each row shows the branch (or `(detached …)`), the path and — inside herdr, Herdr.app, tmux or Rex — the agents whose working directory is in that worktree (with many agents, the first name and the number of the others, e.g. `claude +6`). `*` marks the worktree the pane is in.

The list opens at once; the agents are asked for in the background and appear on their rows when the answer comes (the title says `looking for agents…` until then). `R` asks again and keeps the agents shown until the new ones come. If the terminal cannot be asked, the list stays and the status line says why.

`j` / `k` or `↓` / `↑` (with a count), `gg` / `G` move, `Enter` opens the worktree in the current pane (closing the list), `R` reads the list again, and `W`, `q` or `Esc` closes it. Outside a git repository the status line says `Not a git repository`.

In Herdr.app, `hc ls` reports the directory an agent was **started** in, so an agent that changed directory afterwards is shown under its start directory's worktree (or not at all).

## `kura msg` {#kura-msg}

A running kura accepts commands from other programs — coding agents, scripts, your editor:

```sh
kura msg reveal src/main.rs        # show the file in the active pane, cursor on it
kura msg cd ~/project              # move the active pane to the directory
kura msg do move_down --count 3    # carry out an action (the list is below)
kura msg do copy_to_other          # c: copy the marked entries to the other pane
kura msg run "Zip into the other pane"   # run a [[commands]] entry that has ai = true
kura msg state                     # what the panes show, as JSON
kura msg plan plan.json            # propose file operations for you to approve (see Approving AI plans)
kura msg list                      # the running kura, as JSON
```

Relative paths are resolved against the sender's working directory.

### Which kura

The message goes to:

1. the socket given with `--socket <PATH>`, else
2. the kura in the herdr pane given with `--pane <PANE_ID>`, or in the Herdr.app terminal given with `--terminal <TERMINAL_ID>`, else
3. `$KURA_SOCKET` — kura sets it for the programs it starts (the editor opened with `e`, …), so they reach their own kura, else
4. inside herdr (`HERDR_ENV=1`), the kura in the sender's herdr workspace — and no other: when none runs there, nothing is sent;
5. inside Herdr.app (`HC_TERMINAL_ID`), which has no workspaces, nothing is sent: name the kura;
6. outside both, the most recently started kura that is still running.

When several kura run in the sender's workspace (`ambiguous`), or none runs there or the sender is in Herdr.app (`not_here`), nothing is sent: `kura msg` lists the kura as `candidates` and exits with status 2; choose one with `--pane` or `--terminal`. `kura msg list` shows every running kura with its process id, herdr pane and workspace, Herdr.app terminal and start folder (the folder only when the AI guard allows it). Each kura records these when it starts.

Each kura listens on `$XDG_RUNTIME_DIR/kura/kura-<pid>.sock` (or `<temp dir>/kura-<uid>/kura-<pid>.sock` when `XDG_RUNTIME_DIR` is unset or not an absolute path); the socket is removed on exit.

### Actions, commands and state

- `kura msg do <action> [--count N]` carries out an action of the [key map](@/docs/config.md) — only those listed below. Deleting, renaming, moving, pasting, quitting, reloading the config, opening files in other programs and every other action are refused (`"reason":"not_exposed"`).
- `kura msg run <name>` runs an [external command](@/docs/config.md) — only one whose `[[commands]]` entry has `ai = true`, which must run with `mode = "background"` (it never takes over your screen). It gets only the paths its `run` uses — as placeholders and as their `KURA_*` variables (`KURA_FILE` only for `{file}`, …) — and those are checked like any other.
- `kura msg state` prints the mode, the active pane, whether the preview is open and, for each pane, its folder, the entry under the cursor and the marked entries: `{"ok":true,"state":{"mode":"filer","active":"left","preview":false,"left":{"hidden":false,"dir":"/home/me/project","host":null,"archive":null,"cursor":"a.txt","marked":["a.txt"]},"right":{"hidden":true},"tasks":[],"finished_tasks":[]}}`. Inside an archive, `archive` is the archive file and `dir` goes on through it (`/home/me/a.zip/docs`; not a folder on the disk). A pane in a place the AI guard keeps from AI shows only `"hidden": true`, and entries it keeps from AI are left out. `tasks` lists the copies, moves, deletions and comparisons running in the background or waiting (`job` is `copy`, `move`, `delete`, `trash` or `compare`) (`{"id":3,"job":"copy","items":2,"state":"running","item":1,"name":"a.txt"}`; the name is left out when the copy touches a place AI may not use).
- `kura msg do copy_to_other` copies in the background. When the copy is done within two seconds, the answer is its result (`{"ok":true,"message":"Copied 1 item(s) to …"}`); otherwise it is `{"ok":true,"task":{"id":3,"state":"running"},"message":"Copying 1 item(s) in the background …"}`, and `state` lists the task under `tasks` until it is done, then under `finished_tasks` (the last 8) with how it ended: `{"id":3,"job":"copy","items":2,"result":"ok","done":2,"failed":0,"skipped":0}`, where `result` is `ok`, `failed` or `cancelled`.

The actions `kura msg do` accepts:

| Action | What it does |
| --- | --- |
| `move_down` `move_up` `page_down` `page_up` `half_page_down` `half_page_up` `go_top` `go_bottom` | Move the cursor (`--count` repeats) |
| `move_left` `move_right` | Switch panes / go to the parent folder (`h` / `l`) |
| `sync_from_other` `sync_to_other` | Open the other pane's folder here / this folder there (`<` / `>`) |
| `history_back` `history_forward` | Back / forward in the folder history. A local folder is read in the background: the answer may say `Moving in the background`, then `state` (`"opening"`) and the AI log tell where the pane went. Other file list actions fail with `busy` meanwhile |
| `toggle_mark` `invert_marks` | Mark / unmark, invert the marks (`*`) |
| `compare_names` `compare_times` `compare_sizes` | Compare the two panes' folders by name, modified time or size and mark what differs (`=`; both folders must be allowed; the counts leave out what the AI may not see; comparing contents is not allowed) |
| `toggle_text_preview` `toggle_markdown` | Preview in the other pane / Markdown rendered or source |
| `sort_menu` `sort_confirm` `sort_reverse` | The sort menu |
| `toggle_git_filter` `toggle_hidden` `toggle_ignored` `toggle_columns` `refresh` | What is shown |
| `copy_to_other` | Copy to the other pane (`c`) |
| `back` | Close a view or menu |

`kura agent-guide` prints the same list (generated from kura itself).

### Answers

- kura answers after carrying out the command. `do`, `run`, `state` and `list` print one line of JSON: `{"ok":true}` (with `"message"` when the status line says something), or `{"ok":false,"error":"...","reason":"..."}`. `reveal` and `cd` print nothing on success and the reason on stderr.
- `reason` is `outside` (not in the folders AI may use), `denied` (`[ai] deny` or a Claude Code `Read` rule), `not_exposed`, `prompt` (a prompt or dialog is open), `viewer` (the text viewer or the gallery is open: only `back` works there), `unknown` (no such command), `ambiguous`, `broken` (kura could not read its AI rules), `busy` or `error`.
- Exit status: 0 done; 1 refused or failed; 2 no kura reached (`no_kura`, `ambiguous` or `not_here` with `candidates`, or `unreachable`).
- `reveal` and `cd` close views (text viewer, preview, sort menu, agent changes list) first. While a prompt or dialog is open (search, rename, delete confirmation) every command except `state` is refused, so an AI never answers a question meant for you.
- `kura msg` counts as a request from an AI: it may only touch the start folder, its worktrees and `[ai] allow`, and never the places that `[ai] deny` or Claude Code's `Read(...)` deny rules deny. The folders a pane would move to and, for `copy_to_other`, every entry copied (with what is inside it) and where it goes are checked first. The screen can be read by an agent in the same terminal, so while the preview is on, the entry it would show is checked too (if it is refused, the preview is closed before it is drawn). The cursor may also move after the request was answered: the git status comes and `M` or `i` narrows the listing, or the folder is read again and the entry is gone. As long as the cursor is where a request of an AI left it, the entry under it is checked again before each draw, and a refusal shows in the status line and the AI log. Once you move the cursor or the folder of that pane yourself, it is yours to look at. Every request is written to the AI log. See [AI and safety](@/docs/ai-safety.md).
- A command kura cannot take within 3 seconds (for example while the editor started with `e` is open) is dropped and reported as timed out.
- The protocol is one JSON object per line, `{"cmd":"reveal","path":"/abs/path"}`, `{"cmd":"do","action":"move_down","count":3}`, `{"cmd":"run","name":"..."}`, `{"cmd":"state"}`, answered with one line as above.

## `kura mcp`: let the agent ask you {#kura-mcp}

`kura mcp` is an [MCP](https://modelcontextprotocol.io/) server (stdio) through which a coding agent asks **you**, at the running kura, for something: to look at what it made, to fill in a secret it must not see, for your red-pen notes. It has no tool that changes files — the agent has its own — and every request goes through the AI guard like `kura msg`.

| Tool | What it does |
| --- | --- |
| `show(path, page?, fullscreen?)` | Puts the cursor on the file and previews it: images, videos and documents in the preview (`page` from 1 for a PDF; `fullscreen` as with `f`, for that preview only: closing it gives your setting back), other files in the pane preview. A folder is only revealed. Refused for places outside the folders AI may use or denied to AI. |
| `ask_edit(path, message?, timeout_seconds?)` | Asks you to fill in the file in your editor (see below). Returns only `saved`, `cancelled` or `timeout`. |
| `get_annotations()` | The requests you saved with the red pen (`a` in the preview, then `s`) since the agent last asked: the marked-up image (attached), the numbered notes, the file and page. Taken out once read. Those about a file denied to AI, or on an ssh host `[ai] allow` does not name, are left out (only counted as `withheld`). |
| `get_selection()` | Both panes' folders, the entry under the cursor and the marked entries — the same as `kura msg state`. |
| `human_changes(since?, under?)` | What you did to files in kura, as `kura log --json` prints it. Needs no running kura. |

### `ask_edit`

kura shows **"An AI asks you to fill in &lt;path&gt;"** with the agent's message. `y` opens the file in `$VISUAL` / `$EDITOR` / `vi`, in kura's terminal like `e`; any other key declines. When you close the editor, the agent is told `saved` (the file changed) or `cancelled` (declined, not changed, or the editor failed) — never what the file holds or how it changed. The file may be one denied to AI, such as `.env`: that is what this is for, and the answer is the same single word. The path must still lie in the folders AI may use; a file there that does not exist yet is created by the editor. The file is checked again just before the editor opens (if it was replaced meanwhile by a link to somewhere else, the editor does not open and the agent gets `cancelled`).

`timeout_seconds` (default 600) is how long kura waits for your `y` or `n`; after it the dialog closes and the agent gets `timeout`. Once the editor is open, kura waits until you close it. While a prompt or dialog is open, the question waits (the status line says so) and appears when it closes. One question at a time.

### Which kura

Each tool call picks the kura again:

1. `$KURA_SOCKET`, when the agent was started from kura's own shell;
2. else the kura in the agent's herdr workspace and tab;
3. else the kura whose start folder holds the agent's working folder;
4. of several, the one you used (pressed a key or clicked in) last.

A kura in private mode (`🔒 private`) is never chosen and refuses these requests. When no kura is found the tool answers that kura is not open, so the agent can ask you to start one. `kura msg list` shows what each kura says about itself (`herdr_tab`, `private`, `last_input_ms`, …).

### Registering it

Claude Code (for you in this project; `--scope user` for all your projects):

```sh
claude mcp add kura -- kura mcp
claude mcp add --scope user kura -- kura mcp
```

Codex (`codex mcp add kura -- kura mcp`, or in `~/.codex/config.toml`):

```toml
[mcp_servers.kura]
command = "kura"
args = ["mcp"]
```

To have the agent offer it, add something like this to the project's `CLAUDE.md` (or `AGENTS.md`):

```markdown
## kura
- When you finish a file meant for me to look at (a PDF, an image, a page), ask me
  whether to show it in kura; if I say yes, call the kura `show` tool
  (`fullscreen: true` for a PDF or an image).
- After I say I marked it up, read my notes with `get_annotations` and fix what they say.
- Never ask me to paste secrets into the chat: use `ask_edit` (for example on `.env`)
  and go on when it says `saved`.
- Before working on files I may have moved, read `human_changes` (since: "1h").
```

### Orca and T3 Code {#orca-and-t3-code}

In [Orca](https://github.com/stablyai/orca) and [T3 Code](https://github.com/pingdotgg/t3code), kura runs in the app's terminal and the agents use it through `kura mcp`; `Y` copies to the clipboard, for you to paste into the agent's input. The steps below follow what the two projects document (December 2026). **They were not tried on a running Orca or T3 Code**; if one does not match your version, the registration above (in the agent's own settings) is the fallback.

**Orca**

- Register the server in **Settings → MCP servers → Custom server**: paste the command `kura mcp` (or the `claude mcp add kura -- kura mcp` line). Orca gives it to new agent sessions; a terminal agent already running keeps the servers it started with.
- Leave **Advanced → Share one process across agents** off for kura. With it on, the server does not run in the workspace folder, so `kura mcp`, which finds the kura by the agent's working folder, finds none.
- A server already registered in the agent's own settings (as above), or in the repository's `.mcp.json`, is used as it is.
- Orca makes each workspace a git worktree (by default under `~/orca/workspaces`). Open kura in a terminal of that workspace, so that its start folder holds the agent's working folder. [`W`](#w-worktrees) lists these worktrees like any other.

**T3 Code**

- T3 Code reads the MCP servers of the agent's own settings (`~/.claude`, `~/.codex`): the registration above is enough. Servers can also be added in T3 Code's **Settings → Tools**.
- A Claude instance set up with its own `CLAUDE_CONFIG_DIR` does not read `~/.claude`: register kura in Settings → Tools, or in that folder.
- A thread that works in a worktree runs in that worktree (by default under `~/.t3/worktrees`), not in the project's folder. Open kura in that worktree, or the agent's `show` and `ask_edit` find no kura. Going by T3 Code's source, the terminal of such a thread starts in its worktree, so opening kura there is enough.
- The clipboard `Y` writes to is the one of the machine kura runs on. Whether it reaches you when you use T3 Code from a browser or phone on another device is not confirmed.
