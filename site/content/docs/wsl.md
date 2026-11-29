+++
title = "WSL"
description = "Using kura under WSL2: file watching on /mnt/c, the trash, opening files, the clipboard and herdr."
weight = 8
+++

Native Windows is not supported; kura runs inside WSL2. Use the Linux binaries (`x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl`, see [Installation](@/docs/install.md)) — they are statically linked and need nothing from the distribution.

kura detects WSL from `WSL_DISTRO_NAME` or `/proc/sys/kernel/osrelease`.

## File watching on Windows drives

Windows drives mounted under `/mnt/c` (and network drives) do not deliver file events to Linux, so the panes would not update by themselves there. Use polling:

```sh
export KURA_WATCH=poll   # re-scan every second
```

Or turn watching off with `KURA_WATCH=off` and press `R` to reload. Inside the Linux file system (your WSL home), the default works.

## Trash

`x` moves entries to the OS trash. If the trash is not available — as on WSL and some Linux setups — kura shows an error in the status line and **deletes nothing**. Use `X` for a permanent delete (after its confirmation dialog) when you mean it.

## Opening files

`o` converts the path with `wslpath -w` and opens it with `explorer.exe`, so Windows applications open the file. Set `KURA_OPENER` to use something else (for example `KURA_OPENER="code -r"`).

## Clipboard

`Y` sends OSC 52 and also writes to `clip.exe`, so the text reaches the Windows clipboard even when the terminal ignores OSC 52. `KURA_CLIPBOARD=osc52` or `native` uses only one of the two.

## herdr

With the [herdr plugin](@/docs/agents.md#the-herdr-plugin), kura panes are started by the **herdr server**, not by your shell. Two things follow:

- `kura` must be on the server's `PATH` (if the plugin cannot find it, it says `kura is not on the herdr server's PATH`).
- Environment variables such as `KURA_WATCH=poll` must be in the environment the herdr server was started with. Setting them in an interactive shell after the server is running does not reach the kura panes.

## The `A` hook from Windows tools

The Claude Code hook for `A` needs `jq` and a POSIX shell. Inside WSL install `jq` with `sudo apt install jq`; for a Windows-side Claude Code, `winget install jqlang.jq`. The hook and kura must write and read the same log file (`KURA_AGENT_LOG`).
