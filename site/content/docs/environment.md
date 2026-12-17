+++
title = "Environment variables"
description = "Every variable kura reads: KURA_*, the editor, and what it detects from the terminal."
weight = 6
+++

Values are read when kura starts. Unless noted, an unknown value means the default.

Most `KURA_*` settings can also be written in the [config file](@/docs/config.md). A variable that is set (and not empty) wins over the file.

## kura's own variables

| Variable | Values | Effect |
| --- | --- | --- |
| `KURA_WATCH` | unset · `poll` · `off` (also `0`, `false`, `no`, `none`) | How the panes notice changes: OS events, a re-scan every second, or not at all (`R` reloads). See [File watching](@/docs/shell.md#file-watching). |
| `KURA_LANG` | `ja` · `en` · `auto` | Language of the screen. Unset or `auto`: from `[general] lang`, else from `LC_ALL` / `LC_MESSAGES` / `LANG` (Japanese when it starts with `ja`). See [`lang`](@/docs/config.md#general). |
| `KURA_IMAGE_PROTOCOL` | `kitty` · `sixel` · `iterm2` (`iterm`) · `halfblocks` (`halfblock`, `none`) | Force the graphics protocol for previews instead of detecting it. |
| `KURA_CELL_SIZE` | `WIDTHxHEIGHT` in pixels, e.g. `12x32` | Cell size for image previews, for terminals that do not report it (e.g. herdr plugin panes before their first resize). Otherwise, inside herdr, try without it first (see [Sharper images](@/docs/preview.md#sharper)). |
| `KURA_OPENER` | a command, e.g. `code -r` | Program for `o`. Split on whitespace and run as `<program> <args...> <path>`. |
| `KURA_CLIPBOARD` | `auto` (default) · `osc52` · `native` | How `Y` copies: OSC 52 plus the native tool (`auto`; OSC 52 only over ssh), OSC 52 only, or the native tool only. `native` also lets `C` use the local tool over ssh. |
| `KURA_AT_PATH` | `absolute` (`abs`) | `Y` writes absolute paths instead of paths relative to the directory kura was started in. |
| `KURA_SEND_CONFIRM` | `always` | In herdr, tmux and Rex, `Y` asks which agent to send to even when there is only one. |
| `KURA_MOUSE` | `on` (`true`, `1`, `yes`) · anything else: off | `on` lets kura use the mouse (click, wheel, drag the pane border); off, a drag selects text in the terminal. Unset: `[general] mouse` (default off). See [Mouse](@/docs/keys.md#mouse). |
| `KURA_ZOXIDE_ADD` | `true` (`1`, `yes`, `on`) · `false` | Hand the local directories you move to to `zoxide add`. See [`zoxide_add`](@/docs/config.md#general). |
| `KURA_MIGEMO` | `auto` (default) · `kana` · `off` | Find Japanese names by romaji in `/`, `z` and `f`: kana, and kanji with cmigemo; kana only; or not at all. See [`[search]`](@/docs/config.md#search). |
| `KURA_MIGEMO_DICT` | a file path | cmigemo's dictionary. See [`migemo_dict`](@/docs/config.md#search). |
| `KURA_AGENT_LOG` | a file path | The log of files edited by the agent, read by `A` (and written by the hook). Default: `$XDG_STATE_HOME/kura/agent-changes.log`, i.e. `~/.local/state/kura/agent-changes.log`. |
| `KURA_LOG` | `off` (`false`, `0`, `no`) | Private mode: log nothing of what you do (like `kura --private`). See [`kura log`](@/docs/agents.md#what-you-did-kura-log). |
| `KURA_CONFIG` | a file path | The [config file](@/docs/config.md) to read instead of `$XDG_CONFIG_HOME/kura/config.toml` (`~/.config/kura/config.toml`). |
| `KURA_SOCKET` | a socket path | Where `kura msg` sends to (unless `--socket`, `--pane` or `--terminal` is given). kura sets it for the programs it starts (the editor opened with `e`, …) so they reach their own kura. |

## Editor

| Variable | Effect |
| --- | --- |
| `VISUAL`, then `EDITOR` | The editor for `e` (default `vi`). Split on whitespace like `KURA_OPENER`, e.g. `EDITOR="code -w"`. |

## Directories

| Variable | Effect |
| --- | --- |
| `XDG_CONFIG_HOME` | Base directory of the [config file](@/docs/config.md) (`$XDG_CONFIG_HOME/kura/config.toml`). Falls back to `~/.config`. |
| `XDG_STATE_HOME` | Base directory of kura's state, all in `$XDG_STATE_HOME/kura/`: the default agent log (`agent-changes.log`), the log of what you did (`human-changes.log`, read by `kura log`), the log of what AI asked for ([`ai-actions.log`](@/docs/ai-safety.md)), the bookmarks (`bookmarks`) and the folder history (`history`). Falls back to `~/.local/state`. |
| `HOME` (else `USERPROFILE`) | Used for the default agent log; `HOME` also shortens paths to `~` in the `W` list. |
| `XDG_RUNTIME_DIR` | Directory of the `kura msg` sockets: `$XDG_RUNTIME_DIR/kura/kura-<pid>.sock`, or `<temp dir>/kura-<uid>/kura-<pid>.sock` when unset (the temp dir is `$TMPDIR`, else `/tmp`). |

## Detected from the environment

kura does not need these to be set by you; it reads them to adapt.

| Variable | Read for |
| --- | --- |
| `HERDR_ENV`, `HERDR_SOCKET_PATH` | Running inside herdr: `HERDR_ENV=1` and a socket make `Y` send to agent panes, and `W` show agents. |
| `HERDR_PANE_ID`, `HERDR_WORKSPACE_ID`, `HERDR_TAB_ID` | Which herdr pane, workspace and tab kura is in (its own pane is never a send target). |
| `HC_TERMINAL_ID` | Running inside Herdr.app (herdr-core): `W` shows agents from `hc ls`; `Y` uses the clipboard. When both are set, herdr wins. |
| `TMUX`, `TMUX_PANE` | Running inside tmux (both needed; `TMUX_PANE` is kura's own pane, never a send target): `Y` sends to agent panes of kura's tmux session, and `W` shows agents. herdr wins over tmux, and so does Herdr.app unless kura's terminal is that tmux pane (see [Agent terminals](@/docs/agents.md)). |
| `REX_BLOCK`, `REX_SERVER`, `REX_BIN_DIR` | Running inside Rex. `REX_BLOCK` is kura's own block (needed; never a send target), `REX_SERVER` the server kura asks, and `REX_BIN_DIR` the directory of the `rex` command (an absolute path; else `PATH`). `Y` sends to agent blocks of kura's Rex session, and `W` shows agents. herdr, Herdr.app and tmux win over Rex, and Rex is not used when `TERM_PROGRAM` names another terminal (one started from a Rex block). |
| `SSH_CONNECTION`, `SSH_TTY`, `SSH_CLIENT` | Over ssh, `Y` (with `KURA_CLIPBOARD=auto`) uses only OSC 52, and `C` refuses (unless `KURA_CLIPBOARD=native`). |
| `WSL_DISTRO_NAME` | WSL detection (also from `/proc/sys/kernel/osrelease`): `o` uses `explorer.exe`, `Y` uses `clip.exe`. |
| `WEZTERM_EXECUTABLE`, `KONSOLE_VERSION` | In WezTerm and Konsole, images use the iTerm2 protocol instead of Kitty / Sixel. |
| `TERM`, `TERM_PROGRAM`, `LC_TERMINAL` | Read by the image library (ratatui-image) to detect tmux and to guess iTerm2 support. |
| `PATH` | Where `git`, `ffmpeg` / `ffprobe`, `pdftoppm` / `pdfinfo` / `mutool` / `soffice`, `hc`, `tmux`, `ps`, `rex`, the clipboard tools and your editor are looked up. |

## The herdr plugin

The plugin's launcher (`herdr/open.sh`) reads what herdr gives it: `HERDR_BIN_PATH`, `HERDR_PLUGIN_CONTEXT_JSON` (the focused pane's directory) and `HERDR_PLUGIN_CONFIG_DIR` (the [opt-in file](@/docs/agents.md#open-kura-in-new-worktrees)). kura panes started by the plugin are started by the herdr server, so they get the **server's** environment, not your shell's — set `KURA_WATCH` and friends where the herdr server starts.
