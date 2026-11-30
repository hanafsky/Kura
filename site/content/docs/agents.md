+++
title = "Agent terminals"
description = "The herdr plugin, Y (@path to an agent), A (files the agent changed), W (worktrees) and kura msg."
weight = 7
+++

kura is meant to sit beside coding agents such as Claude Code. Where it can, it uses the agent terminal it runs in, detected from the environment:

1. **herdr** (the TUI terminal workspace manager, `HERDR_ENV=1` with `HERDR_SOCKET_PATH`): kura talks to herdr's socket.
2. **Herdr.app / herdr-core** (`HC_TERMINAL_ID` is set): kura uses the `hc` command.
3. Anything else: the clipboard.

When both 1 and 2 are set (herdr running inside an `hc` terminal), herdr wins.

## The herdr plugin

The plugin opens kura as a pane of [herdr](https://herdr.dev/), next to your agents, in the directory of the focused pane.

Install the `kura` binary first ([Installation](@/docs/install.md)). The plugin does not build kura; it runs `kura` from the `PATH` of the herdr **server** (if you installed with Cargo, make sure `~/.cargo/bin` is on it). Then, with herdr 0.9.5 or later:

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

You can also run an action from the shell: `herdr plugin action invoke kura.open`. Quitting kura (`q`) closes its pane. To try a local checkout, use `herdr plugin link /path/to/Kura` instead of `install`.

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

## `Y`: send @path to an agent

`Y` takes the entry under the cursor or all marked entries and writes them as `@path` references, the form coding agents such as Claude Code read: `@src/main.rs @"docs/my notes.md"`. Paths are relative to the directory kura was started in (paths outside it stay absolute) and separated by spaces; a path with spaces is quoted as `@"..."`. `KURA_AT_PATH=absolute` always writes absolute paths.

**Inside herdr**, `Y` types the references into an agent pane through herdr's socket, followed by a space and without pressing Enter. Targets are the agents in kura's workspace other than kura's own pane, and the paths are relative to that agent's working directory.

- With one agent, `Y` sends right away.
- With several, a dialog asks which one: `j` / `k`, `Enter` sends, `Esc` / `q` cancels.
- `KURA_SEND_CONFIRM=always` shows the dialog for a single agent too, so one key press never types a path into an agent's input — useful when some paths must not reach an outside LLM.
- Without an agent pane, `Y` falls back to the clipboard.

**Elsewhere** (and in Herdr.app), `Y` copies to the system clipboard. The text is sent with the OSC 52 escape sequence, which works through tmux, herdr and ssh. Because kura cannot tell whether the terminal accepted it, it also writes it with `pbcopy` (macOS), `wl-copy` / `xclip` (Linux) or `clip.exe` (WSL) — except over ssh, where only OSC 52 is used. Inside tmux, set `set -g set-clipboard on` in `~/.tmux.conf`. `KURA_CLIPBOARD` changes this (`auto`, `osc52`, `native`).

## Files changed by the agent

`A` lists the files a Claude Code session edited, newest first, in the current pane. kura cannot see this by itself: a `PostToolUse` hook appends the absolute path of each file the agent edits (`Edit`, `Write`, `NotebookEdit`) to a log, one path per line, and kura reads that log.

Add the hook to `~/.claude/settings.json` (all projects) or to a project's `.claude/settings.json`. It needs [`jq`](https://jqlang.org/) and a POSIX shell:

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
- While the list is open, the log is watched (unless `KURA_WATCH=off`; then press `R`), so new edits show up by themselves, highlighted like in the file list.
- Files that no longer exist stay in the list, dimmed and marked `(deleted)`; `Enter` on one goes to the directory it was in.
- Only edits made with the file tools are logged. Files changed by shell commands the agent runs (`mv`, `rm`, `sed -i`, formatters, …) are not.

In the list: `j` / `k`, `gg` / `G` move, `Enter` goes to the file (closing the list), `e` opens it in your editor (Office documents and PDFs with the default application), `Y` copies or sends it as `@path`, `R` re-reads the log, and `A`, `q` or `Esc` closes the list.

## `W`: worktrees

`W` lists the git worktrees of the current pane's repository (`git worktree list --porcelain`). Each row shows the branch (or `(detached …)`), the path and — inside herdr or Herdr.app — the agents whose working directory is in that worktree (with many agents, the first name and the number of the others, e.g. `claude +6`). `*` marks the worktree the pane is in.

`Enter` opens the worktree in the current pane, `R` reads the list again, and `W`, `q` or `Esc` closes it. Outside a git repository the status line says `Not a git repository`.

In Herdr.app, `hc ls` reports the directory an agent was **started** in, so an agent that changed directory afterwards is shown under its start directory's worktree (or not at all).

## `kura msg`

A running kura accepts commands from other programs — coding agents, scripts, your editor:

```sh
kura msg reveal src/main.rs   # show the file in the active pane, cursor on it
kura msg cd ~/project         # move the active pane to the directory
```

Relative paths are resolved against the sender's working directory. The message goes to:

1. the socket given with `--socket <PATH>`, else
2. `$KURA_SOCKET` — kura sets it for the programs it starts (the editor opened with `e`, …), so they reach their own kura, else
3. the most recently started kura that is still running.

Each kura listens on `$XDG_RUNTIME_DIR/kura/kura-<pid>.sock` (or `<temp dir>/kura-<uid>/kura-<pid>.sock` without `XDG_RUNTIME_DIR`); the socket is removed on exit.

- Views (text viewer, preview, sort menu, agent changes list) are closed first. While a prompt or dialog is open (search, rename, delete confirmation) the command is refused.
- kura answers after carrying out the command. When it failed or was refused, `kura msg` prints the reason and exits with a non-zero status.
- `kura msg` counts as a request from an AI: it may only touch the start folder, its worktrees and `[ai] allow`, and never the places that `[ai] deny` or Claude Code's `Read(...)` deny rules deny. See [AI and safety](@/docs/ai-safety.md).
- A command kura cannot take within 3 seconds (for example while the editor started with `e` is open) is dropped and reported as timed out.
- The protocol is one JSON object per line, `{"cmd":"reveal","path":"/abs/path"}`, answered with `{"ok":true}` or `{"ok":false,"error":"..."}`.
