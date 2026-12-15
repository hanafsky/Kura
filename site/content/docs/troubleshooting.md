+++
title = "Troubleshooting"
description = "Common problems and the messages kura shows in the status line."
weight = 9
+++

kura reports problems in the status line at the bottom. Here is what the common messages mean.

## Installing and starting

**macOS refuses to run `kura`.** The archive was downloaded with a browser and is quarantined. Run `xattr -d com.apple.quarantine ~/.local/bin/kura` ([Installation](@/docs/install.md#macos-archives-downloaded-with-a-browser)).

**`kura: command not found`.** The directory you put the binary in (`~/.local/bin` for the install script, or `~/.cargo/bin` for `cargo install`) is not on your `PATH`.

**The checksum does not match.** Download both files again from the same release; do not use the binary.

## Previews

**Images look blocky.** The terminal does not support the Kitty, Sixel or iTerm2 graphics protocol, or did not answer kura's query (the preview footer then shows `no reply`), so half blocks are used. If you know your terminal supports one, force it with `KURA_IMAGE_PROTOCOL=kitty` (or `sixel`, `iterm2`). If the footer says `no cell size` (e.g. in a pane opened by the herdr plugin), resize the pane once, or set `KURA_CELL_SIZE=12x32` (your font's cell size in pixels). Plugin panes inherit the environment of the herdr server, so export `KURA_CELL_SIZE` in your shell profile and restart the server (`herdr server stop`, then `herdr`). A popup cannot be resized on its own: resize the terminal window, or use `KURA_CELL_SIZE`. In Windows Terminal, Sixel images are drawn on a fixed 10x20 virtual cell, so they are coarser than in terminals with the Kitty protocol.

**Images are a little soft or out of proportion, and the footer says `cell size guessed`.** The terminal answered the Kitty query but not the cell size (e.g. a pane opened by the herdr plugin), so kura draws with Kitty and a guessed cell size of 8x16. The image is never cut off, but it may be less sharp than it could be, and herdr stretches it to its cells, so it can be slightly too wide or too tall. Resize the pane once to bring the real size, or set `KURA_CELL_SIZE` as above. Videos (`w`) are drawn with characters until then.

**Videos and HEIC / AVIF images do not preview.** Install `ffmpeg` (it includes `ffprobe`) and make sure it is on `PATH`.

**PDF or Office documents do not preview.** Install poppler (and LibreOffice for Office documents) and make sure `pdftoppm`, `pdfinfo` and `soffice` are on `PATH`; `Enter` on the file says what is missing. If a conversion fails or takes longer than 60 seconds, the preview shows the reason; `o` opens the file with the default application instead.

**A file does not open in the viewer.** The viewer opens only valid UTF-8 text. Use `o` to open the file with another application.

**`D` says `Close the preview first`.** The `P` preview hides the other pane's cursor; press `P` to close it.

## Files and directories

**The list does not update.** On WSL `/mnt/c` or network drives, set `KURA_WATCH=poll`. `File watching disabled: …` or `Cannot watch: …` in the status line means watching could not start for a directory; press `R` to reload.

**`x` does not delete.** `Cannot move to Trash …` means there is no usable trash (common on WSL and some Linux setups). Nothing was deleted. Use `X` to delete permanently.

**`Hidden by a filter: …`.** The file exists but `.`, `i` or `M` hides it in this pane. Toggle the filter.

## Clipboard and agents

**`Y` copies nothing.** Your terminal may ignore OSC 52, and no native tool was found (`pbcopy`, `wl-copy`, `xclip`, `clip.exe`). Inside tmux, set `set -g set-clipboard on`. Over ssh only OSC 52 is used. `Copy failed: …` shows the reason.

**`Y` types into the wrong place, or nowhere.** `Y` types into an agent pane only in herdr, tmux and Rex (see [Supported agent terminals](@/docs/agents.md#supported-ades); elsewhere it copies), and only to the agents beside kura: in herdr those in its own workspace, in tmux and Rex those in its own session. With `KURA_SEND_CONFIRM=always` it always asks first. `Send failed: …` shows the error of herdr, tmux or Rex.

**`A` shows `No agent changes logged yet`.** The Claude Code hook is missing or writes somewhere else. Check the hook ([Agent terminals](@/docs/agents.md#files-changed-by-the-agent)) and that the hook and kura see the same `KURA_AGENT_LOG`. `Cannot find the agent log: set KURA_AGENT_LOG` means kura could not work out a default location (neither `HOME` nor `USERPROFILE` is set).

**A file the agent changed is missing from `A`.** Only edits made with the agent's file tools are logged; changes made by shell commands (`mv`, `sed -i`, formatters) are not. Files outside the directory kura was started in are not listed.

**`W` shows no agents, or puts one in the wrong worktree.** Agents are shown only inside herdr, Herdr.app, tmux or Rex. The list opens at once and the agents appear on their rows a moment later, when the terminal answers (the title says `looking for agents…` until then). In Herdr.app, `hc ls` reports the directory an agent was started in. `Cannot list agents: …` shows why the agents could not be listed; in Rex, `Agents: 3 block(s) could not be asked in time` means some blocks gave no answer in time (`R` reads again). See [`W`: worktrees](@/docs/agents.md#w-worktrees).

## herdr plugin

**Nothing opens.** Check `herdr plugin log list --plugin kura`. The most common cause is `kura is not on the herdr server's PATH`: install kura where the server can find it.

**`Esc` does not close the popup.** Popups get every key; quit kura with `q`.

## `kura msg`

- `no running kura found (set KURA_SOCKET or use --socket)` — no kura is running for your user, or its socket directory differs (`XDG_RUNTIME_DIR`).
- `kura is busy (timed out); nothing was done` — kura could not take the command within 3 seconds, for example while the editor started with `e` is open.
- `Cannot reveal: finish the current prompt first` (or `cd`, `do …`, `run …`) — a prompt or dialog is open in kura.
- `several kura run in this herdr workspace; …` (exit status 2) — more than one kura could be meant. Pick one from the `candidates` (or `kura msg list`) with `--pane <PANE_ID>`, `--terminal <TERMINAL_ID>` or `--socket <PATH>`.
- `no kura runs in this herdr workspace` / `kura msg runs in Herdr.app` (exit status 2, `not_here`) — sent from inside herdr or Herdr.app without naming a kura, and none runs in the sender's workspace (Herdr.app has none). Name one with `--pane`, `--terminal` or `--socket`.
- The message reaches the wrong kura — name it with `--pane` / `--terminal` / `--socket`; `kura msg list` shows which kura runs in which pane.
- `AI guard refused do …: not an operation AI may use` — only the actions listed in [`kura msg`](@/docs/agents.md#kura-msg) can be asked for, and `kura msg run` only runs commands with `ai = true`.
