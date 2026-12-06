+++
title = "ssh hosts"
description = "Open a host of ~/.ssh/config in a pane over SFTP: browse, preview, copy to and from the local disk, rename, delete, new folders."
weight = 10
+++

One pane can show the files of an ssh host, so you can browse a server and copy files between it and your machine without another program.

## Connecting

Press `S` in the file list. The active pane lists the `Host` names of `~/.ssh/config` (and the files it `Include`s); names with wildcards (`*`, `?`, `!`) are left out. Choose a host and press `Enter`.

kura runs your `ssh` (`ssh -s <host> sftp`) and speaks SFTP over it, so everything in `~/.ssh/config` applies: `HostName`, `User`, `Port`, `ProxyJump`, keys, the ssh agent, `ControlMaster`. While `ssh` connects, kura leaves the screen so you can type a password or a passphrase, or accept the host key; it comes back once the connection is ready. `Ctrl-C` gives up.

The pane title shows `<host>:<path>`, starting in the remote home directory. If the other pane opens the same host, it shares the connection (no second login); so does `<` / `>`, which open the other pane's directory here / this one there. The connection ends when no pane (and no copied entry) uses it any more.

To go back, press `S` and choose the first row, `Local`: the pane returns to the local directory it was in. `kura msg cd`, the agent changes list (`A`) and the worktree list (`W`) also bring the pane back to the local disk.

Directories on a host go into the pane's history like local ones. `Ctrl-o` / `Ctrl-i` and the history list (`H`, rows shown as `<host>:<path>`) take the pane back to them: on the open connection, or by connecting again (asking for a password as above) if it was closed. They can be bookmarked with `b` too (saved as `<host>:<path>`); choosing one in the `B` list opens it the same way.

If connecting fails, the status line says why, for example:

- `Cannot connect to web: unknown host name`
- `Cannot connect to web: Permission denied (publickey).`
- `Cannot connect to web: the server has no SFTP subsystem`
- `Cannot connect to web: Unexpected data from the server (does the remote shell print text at login?)` — the server's shell startup files print text; make them quiet for non-interactive shells.

A server that stops answering, or stops taking what kura sends, for 30 seconds ends the connection: kura closes it and reports `The server stopped responding; disconnected (S to reconnect)`. The pane stays where it was; choose the host again with `S` to reconnect. During a copy, `Esc` pressed once the server has not answered for 5 seconds closes the connection at once instead of waiting out the 30 seconds. The limit is for one request that the server neither answers nor takes, not for a whole transfer. When the connection is closed in the middle of a copy to the host, the partly written file may stay there.

## What works on a host

| | |
| --- | --- |
| Moving around, sorting, search, hidden files (`.`) | yes |
| Size and date columns (`L`), as read with the listing | yes |
| Folder totals (`I`) | yes, in the background (no hard links or disks there) |
| Free space in the pane's border | yes, if the server has `statvfs@openssh.com` |
| Text viewer (`Enter`, files up to 8 MiB) and preview (`P`) | yes, read in the background |
| Image, video, PDF and Office previews (`Enter` and `P`, files up to 64 MiB by default) | yes, fetched first (see below) |
| [Archive contents](@/docs/preview.md#archives) (`P`) and [going into an archive](@/docs/preview.md#inside-archives) (`Enter`): zip of any size, tar (also tar.gz, …) up to 64 MiB by default | yes, of a zip only the table of contents and the items read are fetched |
| Copy with `y` / `p` between the host and a local pane, both ways (files and folders) | yes, with progress |
| Copy (`c`) and move (`m`) to the other pane: between the host and a local pane, within the host, or to another host | yes, with progress |
| Copy within the host | yes |
| Rename (`r`), bulk rename (`E`), new folder (`F`), delete (`x` / `X`) | yes |
| Copy from one host to another with `y` / `p` | no (use `c` / `m`) |
| git status, `M` / `i`, diff (`D`), `e`, `o`, `Y`, `C`, `W`, file watching | not yet: `Only available for local directories` |
| Playing a video (`w`) | not yet: `Videos on an ssh host cannot be played yet` (mpv runs on this machine; with herdr --remote, kura runs on the host and plays it with the host's mpv, see [Playing a video](@/docs/preview.md#play)) |

Copies to or from a host run in the background and show their progress in the status line (`Copying 3/10 big.iso 12.3/80.0 MiB  Esc: cancel`). `Esc` in the file list stops: the file being copied is removed (and a folder copied only in part), the ones already copied stay, and an overwrite that was stopped leaves the original. Both panes on a host share one connection, so while a copy uses it, the text preview (`P`) of that host's files says `Busy: a copy is using this host; the preview follows when it is done` instead of waiting. Permissions are copied along. A move (`m`) removes a source only after it was copied completely; within one host it is a rename. A move shows `Moving 3/10 …` instead of `Copying`.

To preview an image, a video, a PDF or an Office document on a host, kura copies it over SFTP into its temporary directory (`$TMPDIR/kura-<pid>-<n>/`) in the background, then shows it as it would a local file: "Loading…" meanwhile, and keys keep working. Thumbnails (`ffmpeg`) and conversions (poppler, MuPDF, LibreOffice) run on this machine, so they need those commands here, not on the host. Files over 64 MiB are not fetched; the preview and the status line say `Too large to preview over ssh (70.0 MiB; limit 64.0 MiB)` instead (the status line once per file shown, also when the fetch fails). Set `remote_max_size` in `[preview]` of the [config file](@/docs/config.md) to change the limit, e.g. `"200MB"` (it takes effect at the next start). A fetched file is kept for its host, path, modification time and size, so showing it again does not fetch it again unless it changed (press `R` to see changes, as the listing's time and size are used); the copies are removed when kura exits. Only the images next to the cursor are loaded ahead; videos and documents are fetched only when shown. An HTML file is fetched alone and drawn by the browser here, without the CSS, scripts and images next to it on the host (see [HTML files](@/docs/preview.md#html)). `o` (open with the default application) is still local only.

A host has no trash, so `x` asks for permanent deletion like `X` (the dialog says `no Trash on <host>`). Deleting on a host first counts what is to go (`Counting 1200 node_modules  Esc: cancel`), then removes it entry by entry with its progress in the status line (`Deleting 120/3400 index.js  Esc: cancel`). This runs in the background like a copy; `Esc` in the file list stops it: what was removed stays removed, the rest is left, and the status line says how far it got (`Delete cancelled (deleted 1 item(s), removed 120/3400 entries)`).

The pane is not watched for changes on the host; press `R` to read it again.

When kura exits on a remote pane, `--last-dir-path` gets the other pane's directory if it is local, else the directory kura was started in.
