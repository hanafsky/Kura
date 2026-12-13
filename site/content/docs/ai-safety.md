+++
title = "AI and safety"
description = "What requests from an AI may touch in kura: allowed folders, deny rules, Claude Code's Read rules, the log."
weight = 12
+++

kura runs with your rights, outside any agent sandbox. When a coding agent can drive kura (`kura msg`, including the external commands it may run and [plans](@/docs/ai-plans.md)), it could ask kura to fetch a file it is not allowed to read and put it where it can read it. kura's **AI guard** refuses that.

> **kura is not a sandbox for your agent.** The guard only limits what kura does when an AI asks it to. The agent still needs its own limits (Claude Code's permission rules, its sandbox, the user it runs as): kura cannot stop an agent that reads files by other means.

## Who asked

kura tells apart:

- **you** — keys pressed in kura. Never refused (but see [Safeguards for your keys](#safeguards-for-your-keys)).
- **an AI** — `kura msg` (and the external commands it runs with `kura msg run`), and later plans started by an agent.

## What an AI may touch

A request from an AI may only touch the **allowed folders**:

- the folder kura was started in,
- the other git worktrees of its repository,
- the folders in `[ai] allow` of the [config file](@/docs/config.md) (added to the above).

Inside them, the **denied places** are refused:

- `[ai] deny` of the config file,
- the `Read(...)` rules in `permissions.deny` of Claude Code's settings: `~/.claude/settings.json`, and `.claude/settings.json` and `.claude/settings.local.json` in the start folder (turn this off with `[ai] claude_settings = false`).

```toml
[ai]
allow = ["~/notes", "build-server:/srv/app"]
deny = ["~/.ssh", "*.pem", ".env", "secrets"]
claude_settings = true
```

Every path is checked twice: as given (its folder resolved) and as its real target (symbolic links resolved, `..` removed). It must lie in an allowed folder both ways, and a deny rule that matches either way refuses it — so a link in the project that points outside, or a harmless name that links to a secret, is refused. A path that does not exist yet (a destination) is checked through its nearest existing folder. `reveal` also lists the folder the entry is in, so that folder must be allowed too (revealing the start folder itself is refused).

What is checked for each request: the path of `reveal` and `cd`; for `kura msg do`, the folder a pane would move to and, for `copy_to_other`, every entry copied (with what is inside it) and where it goes; for `kura msg run`, every path the command would be given (only those its `run` uses); while the preview is on, the entry it would show (the screen can be read by an agent in the same terminal). Only the actions listed in [`kura msg`](@/docs/agents.md#kura-msg) and the commands with `ai = true` can be asked for at all. `kura msg state` shows nothing of a pane in a place an AI may not use, and leaves out the entries it may not use.

ssh hosts are refused unless `[ai] allow` names them as `host:/path`; `[ai] deny` takes `host:/path` too. kura cannot resolve links on a host, so there only `..` is removed.

### Rules

`[ai] allow` takes folders: absolute, `~/…`, or relative to the start folder. Patterns are not allowed there.

`[ai] deny` and Claude Code's `Read(...)` rules take gitignore-like patterns: `*` and `?` within a name, `**` for any number of folders. A rule that matches a folder covers everything in it.

| Rule | Means |
| --- | --- |
| `Read(//etc/secret/**)` | absolute path |
| `Read(~/.ssh/**)` | in the home folder |
| `Read(/secrets/**)` | relative to the settings file: `~/.claude/` for `~/.claude/settings.json`, the start folder for a project's settings |
| `Read(./.env)`, `Read(*.pem)`, `Read(secrets/**)` | relative: kura applies them **at any depth, anywhere** (stricter than Claude Code, which applies them under its working folder) |
| `Read`, `Read()`, `Read(*)` | everything: every request from an AI is refused |

In `[ai] deny`, `/…` is an absolute path, `~/…` is in the home folder and anything else applies at any depth.

When kura is not sure, it errs on the side of refusing:

- Syntax it does not understand (`[…]`, `{…}`, `\`) makes the rule cover the whole folder before it (`Read(./src/[ab].rs)` denies all of `src`).
- A `!` exception is ignored, so the rules it would carve into stay whole.
- A Claude Code settings file that cannot be read or parsed refuses **every** request from an AI until kura is restarted (or the config reloaded with a change of `[ai]`); the status line says which file.
- A mistake in kura's config file that may have dropped `[ai] deny` (a mistake in `[ai]` or `[ai] deny`, a TOML syntax error, a file that cannot be read) also refuses every request from an AI until it is fixed and read again (`Ctrl-r`, confirmed with `y`) or kura restarted. `kura config check` finds such mistakes.
- Names are compared ignoring case on macOS.

## When a request is refused

Nothing is done. `kura msg` exits with a non-zero status and prints the reason; the status line shows the same (in Japanese when the screen is; what `kura msg` prints and the log stay English). The reason says which kind of rule refused it but **never names the place**:

```
kura: AI guard refused reveal: the path is denied by a Claude Code Read rule (.claude/settings.json)
kura: AI guard refused cd: the path is outside the folders AI may use (start folder, its worktrees, [ai] allow)
```

An agent that gets one of these should not try another way to reach the path: ask the user instead.

## The log

Every request from an AI, allowed or refused, is written to `$XDG_STATE_HOME/kura/ai-actions.log` (`~/.local/state/kura/ai-actions.log`), one JSON object per line, with the rule that matched:

```json
{"op":"reveal","origin":"agent","path":"/home/me/proj/.env","reason":"denied by [ai] deny: .env","result":"refused","time":"2026-11-30T10:54:56Z"}
```

If the log cannot be written, the request is refused.

A line whose `op` starts with `preview after` (`"op":"preview after cd"`) is not a refusal of that request, which was answered before: the listing was read again later (the git status came, a file went away) and the cursor moved to an entry an AI may not use, so kura closed the preview. The status line says so too (`AI guard closed the preview: the cursor moved after cd (…)`).

## Safeguards for your keys

Your keys are never refused, but two things ask first:

- **`Y` with a denied path** (in a [supported agent terminal](@/docs/agents.md#supported-ades), where `Y` types into an agent pane): the dialog to choose the agent opens even when there is only one (as with `KURA_SEND_CONFIRM=always`). Elsewhere `Y` copies to the clipboard as usual and the status line warns.
- **`c` / `m` / `p` from a denied place into an allowed folder** (where an agent works): a warning names the rule; `y` copies or moves, any other key cancels. A folder that holds a denied entry counts too (kura looks through at most 20,000 entries; a larger folder is treated as holding one).
