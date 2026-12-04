+++
title = "Command line and shell"
description = "Arguments, cd on exit for bash / zsh / fish, and file watching."
weight = 5
+++

## Arguments

```
kura [OPTIONS] [LEFT] [RIGHT]
kura msg [--socket <PATH> | --pane <ID> | --terminal <ID>] <reveal|cd> <PATH>
kura msg [...] do <ACTION> [--count N] | run <NAME> | state | plan <FILE> [--no-wait] | list
kura config check [FILE] [--json] | schema | path
kura agent-guide [--install claude [--project] [--force]]
kura log [--since WHEN] [--under DIR] [--json]
kura mcp
```

- `LEFT` / `RIGHT` — directories for the left / right pane. With one path it is used for the left pane; an omitted pane starts in the current directory. Relative paths are resolved against the current directory, and each must be a directory.
- `--last-dir-path <FILE>` — on exit, write the active pane's directory to `FILE` (for [cd on exit](#cd-on-exit)).
- `--private` — private mode: log nothing of what you do (see [What you did](@/docs/agents.md#what-you-did-kura-log)); `KURA_LOG=off` does the same.
- `-h`, `--help` / `-V`, `--version`.
- `kura msg …` — send a command to a running kura, see [Agent terminals](@/docs/agents.md#kura-msg). To open a directory that is called `msg`, write `kura ./msg`.
- `kura config …` — check the [config file](@/docs/config.md) and print its schema or path; `kura agent-guide` — the guide for AI agents (see [Let an AI write it](@/docs/ai-config.md)); [`kura log`](@/docs/agents.md#what-you-did-kura-log) — what you did to files, for AI; [`kura mcp`](@/docs/agents.md#kura-mcp) — serve MCP for AI agents. A directory with one of these names is opened the same way: `kura ./config`, `kura ./log`, `kura ./mcp`.

## cd on exit

A program cannot change its parent shell's directory, so use a small wrapper function. It runs kura with `--last-dir-path` and then `cd`s to the directory that was active when you quit.

bash / zsh (`~/.bashrc` or `~/.zshrc`):

```bash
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

fish (`~/.config/fish/functions/k.fish`):

```fish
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

Then start kura with `k` instead of `kura`.

## File watching

The directories shown in the two panes are watched, and the listing updates by itself when files change; the cursor and marks stay on the same files. `KURA_WATCH` chooses how:

| `KURA_WATCH` | Watching |
| --- | --- |
| unset | OS file events |
| `poll` | re-scan every second, for filesystems without events (e.g. WSL2 `/mnt/c`, network drives) |
| `off` | none — press `R` to reload |

If watching cannot start, the status line shows `File watching disabled: …`; if one directory cannot be watched, `Cannot watch: …`. `R` always reloads both panes.

Files changed in the last 10 seconds are shown bold on a grey background, and files changed since kura started are underlined — whoever changed them.
