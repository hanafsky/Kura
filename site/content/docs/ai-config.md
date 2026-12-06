+++
title = "Let an AI write it"
description = "Ask a coding agent to write kura's config: the agent guide, the Claude Code skill, kura config check and reloading."
weight = 14
+++

You do not have to learn the [config file](@/docs/config.md) to change kura. Ask your coding agent (Claude Code or another) in plain words — "select jpg files, press z and get half-size copies" — and let it write the file. kura gives the agent what it needs:

- **`kura agent-guide`** prints a guide for AI agents (Markdown): where the file is, every setting, mode, action and placeholder, how to write external commands safely, the `[ai]` rules and examples. Its tables are made from kura itself, so they always match the kura you run.
- **`kura config check`** checks the file and prints every mistake with its line, so the agent can fix its own work.
- **`kura config schema`** prints a JSON Schema of the file; **`kura config path`** prints where the file is.

## Give the guide to your agent

**Claude Code**: install the guide as a skill. Claude Code then reads it when you ask for something about kura.

```sh
kura agent-guide --install claude             # ~/.claude/skills/kura-config/SKILL.md
kura agent-guide --install claude --project   # ./.claude/skills/kura-config/SKILL.md (this project only)
```

An existing skill is never overwritten: when it differs from this kura's guide, kura says so and stops. Run it again with `--force` after updating kura to replace it.

**Other agents**: tell them to run `kura agent-guide` and read it, or put the output into their instructions file (`kura agent-guide > kura-config.md` and point `AGENTS.md` at it).

## Ask

Say what you want, not how. For example:

"Select jpg files, press z and get half-size copies next to them":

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

"Start sorted by date, newest first, without hidden files":

```toml
[startup]
sort = "mtime"
reverse = true
hidden = false
```

"Let the agent also use ~/notes, but never .env files":

```toml
[ai]
allow = ["~/notes"]
deny = [".env"]
```

## Check and reload

The guide tells the agent to run `kura config check` after every change and fix what it prints:

```
$ kura config check
/home/me/.config/kura/config.toml:5: keys.filer.c: unknown action "copy_everything"
/home/me/.config/kura/config.toml:9: commands[1].run: unknown placeholder {flie} (known: {file} {files} {dir} {other_dir} {other_file} {name} {stem} {ext})
2 mistake(s)
```

The exit status is 1 while there is a mistake, 0 when it prints `<file>: ok`. `--json` gives `{"file", "exists", "ok", "errors": [{"line", "item", "reason"}]}`.

Then press **`Ctrl-r`** in kura's file list to read the file again (see [Reading it again](@/docs/config.md#reading-it-again)). A file with a mistake is not used; `[startup]`, `[preview]` (but `herdr_zoom`, `video_player` and the `html` settings), `watch`, `input_source`, `mouse` and `send_confirm` need a restart.

## Safety

The agent writes a file that decides what kura runs and what an AI may touch through kura, so:

- **A change of `[ai]`, of an external command, of `opener`, of `video_player` or of `html_renderer` asks you first.** On `Ctrl-r`, kura lists the `[ai]` entries added or removed, the commands added or changed (name and what they run), a new `opener`, `video_player` or `html_renderer`, and `[log]` changes that let more into the log for AI (a `private` entry removed, `human_changes` turned on). `y` uses the file; any other key keeps the current config. Read the list before you press `y`.
- Only your key reloads the config. An agent can run an external command through `kura msg run` only when its entry has `ai = true` — and a new `ai = true` is in the list `Ctrl-r` shows. Do not let the agent add it unless you want that.
- A mistake that may drop `[ai] deny` makes kura refuse every request from an AI until it is fixed — another reason to run `kura config check`.

See [AI and safety](@/docs/ai-safety.md) for what an AI may touch.
