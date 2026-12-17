+++
title = "WSL"
description = "Using kura under WSL2: file watching on /mnt/c, the trash, opening files, files dropped from Windows, HTML previews, sizes on /mnt/c, the clipboard and herdr."
weight = 8
+++

Native Windows is not supported; kura runs inside WSL2. Use the Linux binaries (`x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl`, see [Installation](@/docs/install.md)) — they are statically linked and need nothing from the distribution.

kura detects WSL from `WSL_DISTRO_NAME` or `/proc/sys/kernel/osrelease`.

## File watching on Windows drives

Windows drives mounted under `/mnt/c` (and network drives) do not deliver file events to Linux, so the panes would not update by themselves there. Use polling:

```sh
export KURA_WATCH=poll   # re-scan every second
```

Or turn watching off with `KURA_WATCH=off` and press `R` to reload.

## Sizes and free space on /mnt/c {#mnt-c-sizes}

The free space in a pane's bottom border ([Size and date columns](@/docs/basics.md#size-and-date-columns)) is that of the disk the folder is on: under `/mnt/c` it is the free space of the Windows drive `C:`, elsewhere that of the distribution's own disk.

`I` (adding up a folder) does not cross into another disk, like `du -x`: started on `/` or `/mnt`, it leaves out `/mnt/c` and the other Windows drives and says `other disks not counted`. Started on a folder under `/mnt/c`, it counts that folder on the `C:` drive. A symlink into `/mnt/c` (from your home folder, say) counts as the link itself. `f` (finding files) stays on one disk in the same way, and says how many folders on other disks it left out.

## Trash

`x` moves entries to the OS trash. If the trash is not available — as on WSL and some Linux setups — kura shows an error in the status line and **deletes nothing**. Use `X` for a permanent delete (after its confirmation dialog) when you mean it.

## Opening files

`o` converts the path with `wslpath -w` and opens it with `explorer.exe`, so Windows applications open the file. Set `KURA_OPENER` to use something else (for example `KURA_OPENER="code -r"`).

## PDF and Office previews

Install the Linux packages inside WSL (`sudo apt install poppler-utils libreoffice`); a LibreOffice installed on Windows is not used. To check that they work:

1. `pdftoppm -v` and `soffice --version` print their versions.
2. In kura, `Enter` on a PDF shows its first page, and `]` the next one.
3. `Enter` on a pptx or docx shows "Converting…", then its first page. The first conversion in a kura session takes longest, while LibreOffice sets up its profile.

## HTML previews {#html}

[HTML files](@/docs/preview.md#html) are drawn by a Chrome or Chromium installed **inside WSL, on the Linux side** (how to install Google Chrome's `.deb` is in that section). Edge or Chrome of Windows is not used: kura drives the browser over a pipe that a Windows program started from WSL cannot be given, and it could not be sure to stop it afterwards. Without a browser on the Linux side, HTML files are shown as text and `Enter` says `HTML is shown as text: install Chrome inside WSL (Linux side)`.

## Dropping files from Windows {#drop-from-windows}

Files dropped from Explorer (or another Windows app) on the terminal arrive as Windows paths. Under WSL kura turns them into paths of the distribution before it checks that they exist, and then offers them as a drop (Copy / Move / Open their folder):

- `C:\Users\me\a.txt`, `C:/Users/me/a.txt`, and the doubled form `C:\\Users\\me\\a.txt` that some terminals (Rio) paste become `/mnt/c/Users/me/a.txt`. The drive letter is lowercased. If `/etc/wsl.conf` sets `root` under `[automount]`, that is used instead of `/mnt/`.
- `\\wsl.localhost\<distro>\home\me\a.txt` and `\\wsl$\<distro>\…` become `/home/me/a.txt`, when `<distro>` is this distribution (`WSL_DISTRO_NAME`). Paths of other distributions are not taken.
- `\\fileserver\share$\dir\file.xlsx` on a share of a file server becomes a path under where the share is mounted in WSL, as `/proc/mounts` shows it: with `//fileserver/share$ /mnt/share drvfs …` in `/etc/fstab`, it becomes `/mnt/share/dir/file.xlsx`. Mounts with drvfs (WSL2 shows them as `9p` with `aname=drvfs`) and with Linux's SMB client (`cifs`, `smb3`) count; host and share names are compared ignoring case, whole names only (`share` does not take `share2`), and when a folder of a share is mounted apart too, the longer one wins (if the same share is mounted in two places, the later line of `/proc/mounts` wins). A share mounted while kura runs is followed. If the share is not mounted, the status line says `This share is not mounted in WSL: \\fileserver\share$` — mount it (`sudo mount -a` after adding it to `/etc/fstab`) and drop again. The host must be written the same way as in the mount: a short name (`fileserver`) does not match a full one (`fileserver.example`), nor does a name match its IP address. Network drives (`G:\…` mapped in Windows) become `/mnt/g/…` like other drives, and are found only if that drive is mounted in WSL.
- Terminals that escape the path as for a shell (`\\\\fileserver\\share\$\\file.xlsx`) are read too: when the paths as written do not all exist, kura undoes `\\` and `\$` in the paths that have a doubled backslash (`\\\\fileserver\\…`, `C:\\dir\\a\$b.txt`) and tries again. A path written plainly (`C:\dir\a$b.txt`) is read as written.
- Several files may come one per line, or separated by spaces, quoted (`"…"` or `'…'`) or not.

## Zone.Identifier files {#zone-identifier}

Windows marks a downloaded file with where it came from, in a hidden part of the file named `Zone.Identifier`. A Linux disk has no place for it, so putting such a file into WSL (with Explorer under `\\wsl.localhost\…`, for example) leaves a second, ordinary file next to it: `photo.png:Zone.Identifier`. It is safe to delete.

kura does not list these files, in every pane and on every OS ([`[startup] hide`](@/docs/config.md#startup), default `["*:Zone.Identifier"]`). To delete them:

1. `.` to list them (the title shows `[all shown]`).
2. `+` and `*:Zone.Identifier` to mark them.
3. `X` to delete them (after a confirmation, for good: it cannot be undone; `x` moves them to the trash where there is one; see [Trash](#trash)).

## Clipboard {#clipboard}

`Y` sends OSC 52 and also writes to `clip.exe`, so the text reaches the Windows clipboard even when the terminal ignores OSC 52. `KURA_CLIPBOARD=osc52` or `native` uses only one of the two.

`C` ([copying files to other apps](@/docs/basics.md#copy-files)) puts the files on the Windows clipboard with Windows PowerShell (`powershell.exe`, not `pwsh`: `Set-Clipboard -LiteralPath` is only in Windows PowerShell), after turning the paths into Windows paths with `wslpath -w`. Both must be reachable from WSL (Windows interop, on by default; `[interop] enabled` in `/etc/wsl.conf`). Files under `/mnt/c` become `C:\…` paths. Files of the distribution itself become `\\wsl.localhost\<distro>\…` paths; whether Explorer or another app pastes those has not been checked yet — if it does not, copy the files to a Windows drive first. PowerShell takes a moment to start, so the status line may take a second or two to report.

## herdr

With the [herdr plugin](@/docs/agents.md#the-herdr-plugin), kura panes are started by the **herdr server**, not by your shell. Two things follow:

- `kura` must be on the server's `PATH` (if the plugin cannot find it, it says `kura is not on the herdr server's PATH`).
- Environment variables such as `KURA_WATCH=poll` must be in the environment the herdr server was started with. Setting them in an interactive shell after the server is running does not reach the kura panes.

## The `A` hook

The Claude Code hook for `A` needs `jq` and a POSIX shell (inside WSL: `sudo apt install jq`; on Windows: `winget install jqlang.jq`). The hook and kura must write and read the same log file (`KURA_AGENT_LOG`), and `A` lists only files under the directory kura was started in.
