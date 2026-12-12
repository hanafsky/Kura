+++
title = "Viewer and preview"
description = "Text viewer, Markdown rendering, the P preview, images, video and diffs."
weight = 4
+++

{{ <screen name="preview-code" caption="P: main.rs, highlighted, in the right pane while the left pane keeps its keys." /> }}

## Text viewer

`Enter` on a text file opens it over the whole screen.

- Source code is highlighted. The language is detected from the file name / extension or the first line (a shebang such as `#!/usr/bin/env python3`) and shown at the bottom left of the frame.
- Only the first 2000 lines are highlighted (the rest is plain), so large files open without a pause.
- The file is read and highlighted in the background. A file that takes longer than a moment (a large file, an ssh host, a slow network drive) shows "Loading…" until it is ready; keys keep working, and `Esc` / `q` goes back without waiting.
- Relative line numbers are shown beside each line: they tell you the count to type before `j` / `k`.
- Files that are not valid UTF-8 cannot be opened; text containing NUL bytes is shown without highlighting.
- Control characters are shown as marks in red instead of reaching the terminal: `^[` for ESC (and `^@`, `^M`, `^?` … for the others), `⟨U+009B⟩` for the C1 ones. Characters that change the writing direction, which could make the text look different from what it is (Trojan Source), are shown as marks too: `⟨U+202E⟩`, `⟨U+2066⟩`, …. So are characters that take no room and could hide in the text: the zero width space `⟨U+200B⟩`, the soft hyphen `⟨U+00AD⟩`, U+2060–2064, U+206A–206F, and U+FEFF anywhere but at the very start of the file (there it is the byte order mark, and is not marked; rendered Markdown leaves it out). The zero width joiner and non-joiner (U+200D, U+200C) get no mark, as emoji and some scripts are written with them. Tabs are the exception: they get no mark (and are not shown for now). Text chosen with the mouse copies the characters themselves, not the marks. The same goes for the `P` preview and the diff (`D`). In the diff, the byte order mark is marked too: a line of a diff is not the start of a file.
- Scroll with `j` / `k`, `PageDown` / `PageUp`, `Ctrl-f` / `Ctrl-b` (one screen), `Ctrl-d` / `Ctrl-u` (half a screen), all with counts, and `gg` / `G`. Scrolling stops at the last line. After `G` (or scrolling to the end) the last line stays on the bottom row when the terminal is resized.
- `Enter`, `Esc` or `q` goes back to the file list.

## Markdown

`.md` and `.markdown` files open rendered, in the viewer and in the `P` preview. `m` in the viewer, `T` in the file list for the `P` preview, switches between the rendered view and the highlighted source; the frame's bottom left shows which one is on. In the preview the choice is kept as the cursor moves to other files; with nothing to switch the status line says `No Markdown shown`.

The rendered view:

- keeps the `#` marks of headings (levels 1–3 are coloured);
- shows list items with `•` / `◦` / `▪` or their number and indents nested lists;
- prefixes quotes with `│`;
- draws tables with box lines, columns aligned by display width (a table wider than the pane wraps);
- shows links as underlined text followed by the URL, and images as `[image: alt]`;
- highlights fenced code blocks by their language;
- wraps long lines between words (Japanese between characters, never starting a row with `、` or `。`), keeping list indents and quote bars.

## The `P` preview

`P` in the file list shows the entry under the cursor in the other pane and follows the cursor as you move (`j` / `k`, search, …). All file-list keys keep working; `P` again closes it.

- Text files are highlighted; only the first 256 KiB is read. They are read in the background like images: moving the cursor quickly over large files or files on an ssh host never blocks keys, and only the file the cursor stops on is shown ("Loading…" while it takes longer than a moment). A file changed on disk keeps showing its old contents until the new ones are read.
- Directories and binary files show a short note. A FIFO, a device or anything else that is not a regular file is not read: it shows `Not a regular file` (and `Enter` does not open it).
- Images and videos are shown in place (a video as its thumbnail and info), PDF / Office documents as their first page (see [PDF and Office documents](#pdf-and-office-documents)), and HTML files drawn by a browser (see [HTML files](#html); `T` switches to the text).
- Images load in the background ("Loading…" meanwhile), so moving quickly never blocks keys. The images / videos before and after the cursor are loaded ahead, and up to 5 previews (about 128 MB, shared with the `Enter` preview) are kept until `P` is closed.
- `Enter` on an image switches to the `Enter` preview below; closing it returns to the `P` preview.
- While the preview is open, `D` only says `Close the preview first`, because the other pane's cursor is hidden.

{{ <clip name="preview" lang="en" /> }}

## Archives {#archives}

`P` on a zip, tar, tar.gz (`.tgz`), tar.bz2 (`.tbz2`), tar.xz (`.txz`) or tar.zst (`.tzst`) file shows what is in it, without unpacking anything (`Enter` goes [into it](#inside-archives)):

```
zip archive: 3 item(s), 1.2M packed, 4.0M unpacked

      -  2025-03-14 09:56  docs/
   3.9M  2025-03-14 09:56  docs/report.pdf
    12K  2025-03-14 09:57  notes.txt
```

- The first line gives the number of items, the size of the archive and the size of everything unpacked. Then one line per item: its size, its modified time and its path inside the archive (folders end in `/`, links show their target after `->`, hard links after `=>`).
- Only the file name tells an archive: `.docx`, `.xlsx`, `.epub` and other files that are zip files inside keep their own previews.
- A name or link target longer than 4 KiB is cut and ends in `…` (whether it points outside the folder is told from all of it). The names kept take at most 16 MiB; past that, as past 10,000 items, the rest are only counted.
- At most 10,000 items are listed; past that the first line still counts all of them, and a line says how many were left out. A compressed tar stops reading there (the first line then says `10000+`).
- Limits against archives made to exhaust memory or time:
  - A zip whose table of contents is over 64 MiB or has over 1,000,000 items says `The table of contents is too large to list` and is not read. Only about as much as its end record says the table of contents takes is read (on an ssh host too); a zip that turns out to need more stops there with the same message.
  - A compressed tar stops after 2 GiB has been decompressed and lists what it found until then (`Partial: …`). An xz file is not decompressed when it needs more than 256 MiB of memory.
  - A long name or link over 64 KiB, a pax header over 1 MiB, a pax size that differs from the tar header, or a sparse file with extension headers ends the listing there (`Partial: …`).
- A tar that ends early (cut in the middle, or without the blocks that end a tar) lists what was read (`Partial: …`). A zstd file cut short often shows nothing: a frame whose size is known is given out only at its end.
- Reading happens in the background like for text ("Loading…" while it takes longer than a moment).
- Zip names that are not UTF-8 (zip files made on Japanese Windows) are read as Shift_JIS.
- Encrypted zip items are marked `[encrypted]`; their names and sizes are listed, their contents are not read.
- Items whose path leads out of the folder they would be unpacked into (`../`, an absolute path such as `/etc/passwd`, `C:\`) are shown as they are, marked with `!` at the start of the line, with a warning on top.
- Control characters in names (escape sequences, line breaks) and characters that turn the writing direction around are shown as `?`.
- A file that is not a readable archive (not the format its name says, or broken before its first item) says so in the preview.
- On an ssh host, a zip is listed from its table of contents at the end of the file, so even a large zip costs only a few round trips. A tar, compressed (tar.gz, tar.bz2, tar.xz, tar.zst) or not, has to be read through: only up to `[preview] remote_max_size` (64 MiB by default); a larger one says it is too large.
- 7z and rar are not listed.

### Inside an archive {#inside-archives}

`Enter` on an archive goes into it like into a folder. Until v1.7 `Enter` showed the list above; `P` still does. The pane title goes on through the archive and says so: ` ~/Downloads/photos.zip/2024 [zip, read-only] `. Leaving its top (`h` in the left pane, `l` in the right one) goes back to the folder it is in, with the cursor on the archive.

- The table of contents is read in the background, with the limits of the list above: `Reading photos.zip…  Esc: cancel` in the status line meanwhile, and `Esc` stops it. If a dialog or a preview was opened meanwhile, the pane stays where it is and the status line says `photos.zip was read: Enter goes into it`. It is kept for the next time (the last 4 archives) and read again when the archive's time or size changed. When not every item was read (over 10,000, or a compressed tar stopped early), the status line says only the first ones are shown.
- Read-only: `x`, `X`, `r`, `E`, `F`, `m` and pasting or copying into it say `Read-only: inside an archive`. The archive file itself is never written.
- The preview works as for any file (`P`, `Enter` on a text file, images, videos and documents): what is shown is read out of the archive, within the same limits as on an ssh host (`[preview] remote_max_size` for images, videos and documents; the text viewer up to 8 MiB).
- The red pen (`a`) works; a copy of an image in an archive in a folder the AI guard denies is asked about like the archive.
- `o`, `e`, `w`, `Y`, `W` and the `:` commands say `Not available inside an archive; copy the file out first`: they need a file on the disk.
- `c` (and `p` of what `y` took inside, or dragging to the other pane) copies out of the archive, unpacking only what is copied, folders with what is in them. It runs in the background like any copy: progress in the status line, `Esc` cancels (what was copied in part is removed), name collisions ask as usual, and `u` undoes it. Before it starts, what it unpacks to (the sizes the archive states) is compared with the free space where it goes; `Not enough free space for what the archive unpacks to` when it would not fit.
- `I` adds up the sizes the archive states (nothing is unpacked); the free space is not shown inside.
- Names are made safe in the tree, so that nothing can be written outside the folder a copy goes to ("zip slip"): a part of only dots and spaces (`..`, or `.. `, which Windows takes for `..`) is shown as `!..`, a `:` (a drive `C:`, or an alternate data stream on Windows) as a full-width `：` with `!` in front (`!C：`), an absolute path under the folder `!root` (`/etc/passwd` is `!root/etc/passwd`), backslashes separate folders, empty and `.` parts are dropped, and control characters are `?`. A name that starts with `!` itself gets another one (`!!…`), so it is never taken for one of these.
- Links (symbolic and hard) are listed, but never followed or copied: copying a folder copies the rest and lists each link left out with `Links inside an archive are not followed or copied`, as copying one link does. Devices and FIFOs are left out.
- Two items with the same name: the later one is shown, as unpacking them in order would leave it. A folder wins over a file of the same name.
- When the archive file changed after its table of contents was read (its time or size), files in it are not read any more (`The archive changed since it was read; leave it and enter it again`): a tar has no checksum that would tell other bytes.
- A zip is read from its table of contents at its end (the central directory), as most tools do; a zip made to show other names to tools that read it from the start may look different from `unzip -l`.
- Each file is checked as it is read: it may not unpack to more than its stated size (a "zip bomb" stops one byte past it: `Unpacks to more than its stated size; stopped`) or less, and a zip item's CRC-32 must match (`Damaged: the checksum does not match`).
- Zip items stored or compressed with deflate or bzip2 are read (most zip files); others (deflate64, LZMA, zstd, ...) say `Compressed with a method kura cannot read`, encrypted ones `Encrypted: cannot be read without the password`.
- A compressed tar has to be decompressed from its start to reach an item: kura goes on from where the last read stopped when it can, so copying a folder in the order of the archive decompresses it once. Only as far as it was listed (2 GiB decompressed).
- An archive inside an archive is not entered (and not listed by `P`): copy it out first.
- Folders inside an archive are not kept in the folder history (`Ctrl-o`, `H`), in bookmarks (`b`), in zoxide or as the folder kura leaves the shell in.
- On an ssh host, a zip reads only the parts of the file needed (its table of contents, then each item copied or previewed); a tar is read only up to `[preview] remote_max_size`, as for the list.

## Image and video preview

`Enter` on an image or video shows it in the other pane.

- Images: png, jpeg, gif, bmp, tiff, webp; heic and avif through `ffmpeg`. Photos are shown upright as their EXIF orientation says (a phone photo taken sideways is not shown lying down), in the `P` preview too.
- Videos: a thumbnail plus duration, codec and resolution (needs `ffmpeg` and `ffprobe`).
- `j` / `k` (with counts, `3j`) show the next / previous image or video in the list, skipping folders and other files; the cursor moves along and the status line tells you when there is no more.
- Loading happens in the background as in the `P` preview.
- `o` opens the file with the default application; `w` plays a video in the terminal with mpv (see [Playing a video](#play)); `Enter`, `Esc` or `q` returns to the file list.

### Playing a video {#play}

`w` on a video, in the file list, the preview or the full screen (`f`), plays it in the terminal with [mpv](https://mpv.io/), sound included. kura steps aside while it plays; `q` in mpv comes back to kura, which redraws its screen. mpv's own keys work meanwhile (`Space` pauses, `←` / `→` seek, `9` / `0` change the volume). At the end the video stops on its last frame instead of coming back (`--keep-open=yes`): `←` goes back into it, `q` comes back to kura. Ctrl-C and Ctrl-\ stop mpv, not kura.

- mpv draws with the graphics protocol kura uses for its previews (see [Graphics protocols](#graphics-protocols)): Kitty → `mpv --vo=kitty --vo-kitty-use-shm=no` (no shared memory, which herdr and ssh do not pass on), Sixel → `--vo=sixel`, otherwise (iTerm2, half blocks) → `mpv --vo=tct --really-quiet`, drawn with coloured characters. `--keep-open=yes` is added to each. While the cell size is not known (`no cell size` or `cell size guessed` in the preview footer), mpv draws with characters too: its Kitty output needs the window size in pixels. The path comes after `--`, so a name starting with `-` is not read as an option, and is never handed to a shell.
- Inside tmux, Kitty adds `--vo-kitty-auto-multiplexer-passthrough=yes`, which needs mpv 0.41 or later.
- Inside the TUI herdr, kura's pane is zoomed while the video plays, from the file list and the half-screen preview too, and put back afterwards (still zoomed when you started from the full-screen preview, or when it was zoomed before). `[preview] pane_zoom = false` turns this off. Herdr.app cannot be asked to zoom a pane: zoom it yourself (`Cmd-Shift-Enter`).
- mpv is not installed with kura, and `--vo=kitty` needs **mpv 0.36 or later** (Debian 12 and Ubuntu 22.04 ship older ones). Without mpv the status line says `mpv not found: install it to play videos (brew install mpv / sudo apt install mpv)`. When mpv cannot start (status 1, e.g. too old for `--vo=kitty`), the status line says that `[preview] video_player` can use `--vo=tct`; mpv's own message is on the screen kura left, which is not shown again.
- When mpv ends with an error (e.g. a file it cannot play), the status line says so: `mpv exited with status 2`. Stopping it with Ctrl-C is not an error.
- `[preview] video_player` in the [config file](@/docs/config.md#preview) replaces the whole command, e.g. `video_player = "mpv --vo=tct --volume=50 -- {path}"`. It is split into words like `run` of an external command (no shell), `{path}` is the video, put at the end when no word is `{path}`, and kura adds no `--vo` or `--keep-open` of its own (write `--keep-open=yes` yourself to stop on the last frame). `~` is not expanded; a program written with a `/` is relative to the folder kura was started in, others are looked up in `PATH`.
- On an ssh host `w` says `Videos on an ssh host cannot be played yet`: mpv runs on this machine and the file is on the host. With herdr --remote, kura itself runs on the host, so `w` plays the video there with that host's mpv (install mpv on the host).
- On something else than a video the status line says `Only videos can be played`. Videos are the same files as for the preview (mp4, m4v, mov, mkv, webm, avi, wmv, flv, mts, m2ts, 3gp, mpg, mpeg).
- `w` is `play_video` in `[keys.filer]` and `[keys.preview]`.

### Rotating {#rotate}

`r` in the preview turns the shown image 90° clockwise, `R` 90° counterclockwise; the title shows the angle (`↻90°`) and the info line the size as turned. Only what you see turns: the file is never written.

- Turning is for the `Enter` preview and the full screen (`f`), for local files and files on an ssh host. The `P` preview only follows the EXIF orientation (`r` / `R` there stay rename and refresh).
- The image stays turned until you move to another file or close the preview.
- Only images turn: on a video or a document page the status line says `Only images can be rotated`.
- The red pen (`a`) marks up the image as it is turned, and the image it saves is turned too.
- `r` / `R` are `rotate_right` / `rotate_left` in `[keys.preview]`.

### Zoom {#zoom}

`+` in the preview zooms the shown image in (×1.5, ×2, ×3, ×4, ×6, ×8), `-` zooms it out, `=` shows the whole image again. While zoomed, `H` / `J` / `K` / `L` move the view left / down / up / right by a quarter of what is shown; it stops at the edges of the image. `j` / `k` and the arrow keys still go to the next / previous file. The title and the status line show the zoom (`×2`).

- The zoomed part is made again for the pane, not just enlarged: a PDF or Office page is drawn again with poppler (only the part shown), and a photo larger than 2048 pixels is decoded again from the file. Other images, video thumbnails, HTML pages and PDF pages drawn with MuPDF or Quick Look are cut out of the preview image (at most 2048 pixels on the longest edge) and made with no more pixels than it has, so they blur when zoomed far.
- This happens in the background: the image shown before stays until the new one is ready. Keys pressed in a row make one image, once they stop (about 0.1 s), and moving on stops the drawing of the old one.
- Going to another file or page, turning the image, or closing the preview shows the whole image again.
- Zoom is for the `Enter` preview and the full screen (`f`), with every graphics protocol. In the `P` preview `+` / `-` / `=` / `H` / `J` / `K` / `L` keep their file list meanings.
- The keys are `zoom_in`, `zoom_out`, `zoom_reset`, `pan_left`, `pan_down`, `pan_up` and `pan_right` in `[keys.preview]`.

### Full screen {#full-screen}

`f` in the preview shows it over the whole screen: the file lists are hidden, the header, the key hints and the status line stay. `f` again puts it back in the pane.

- `j` / `k`, `]` / `[`, `r` / `R`, the red pen (`a`) and the mouse wheel work as in the pane; the red pen draws on the larger image and its marks land on the same pixels of the original.
- The next preview opens the way the last one was left (over the whole screen or in the pane). `[preview] fullscreen = true` starts kura with full-screen previews (see [Configuration](@/docs/config.md#preview)).
- Inside herdr, kura's own pane is zoomed too while the preview covers the screen (like herdr's pane zoom), and unzoomed when the preview goes back to the pane or is closed. A pane that was zoomed before stays zoomed. `[preview] pane_zoom = false` turns this off.
- Herdr.app cannot be asked to zoom a pane from outside: zoom kura's pane yourself (`Cmd-Shift-Enter`). Outside herdr nothing else happens.
- `f` is `toggle_fullscreen` in `[keys.preview]`.

{{ <clip name="image-preview" lang="en" /> }}

## Red pen {#red-pen}

`a` in the preview (`Enter`) marks up the shown image, or the shown page of a PDF, an Office document or an [HTML file](#html), and hands it to a coding agent with numbered notes. The original file is never written.

| Key | Action |
| --- | --- |
| `h` / `j` / `k` / `l`, arrows | Move the red frame |
| `H` / `J` / `K` / `L` | Make it narrower / taller / shorter / wider |
| `o` | Switch between a box and an ellipse |
| `Enter` | Put the frame down with the next number (①②③…), then type a short note for it (`Enter` ends it; it may be empty, `Esc` leaves it empty) |
| `h` / `j` / `k` / `l` after a note | Bring the next frame out where the last one was |
| `u` / `U` | Take back the last mark / every mark |
| `s`, or `Enter` with no frame out | Save and send |
| `Esc` / `q` | Leave (asks first when something was drawn: `y` throws it away) |

With the mouse on (`[general] mouse = true` or `KURA_MOUSE=on`), a left drag that starts on the image draws a free line. The position is taken in cells, so lines are as fine as the terminal's cells.

**Saving.** The marked-up image is written as a PNG next to the file: `shot.annotated.png`, or `deck.p3.annotated.png` for page 3 of a document; an existing name gets `-2`, `-3`, …. When that folder cannot be written, or the file is on an ssh host, it goes to `.kura/annotations/` in the folder kura was started in. The image is the one the preview decoded (at most 2048 pixels on its longest side).

**Sending.** Like `Y` ([Agent terminals](@/docs/agents.md#y-send-path-to-an-agent)): inside herdr, tmux or Rex the request is typed into the agent pane without pressing Enter, with the same target dialog, `KURA_SEND_CONFIRM` and AI guard checks; elsewhere it is copied to the clipboard. The request is in the language of the screen, e.g. `Look at @shot.annotated.png and fix the parts marked in red. ① make it lighter ② delete this line`. Frames without a note keep their number on the image but are not listed.

{{ <clip name="red-pen" lang="en" /> }}

## HTML files {#html}

`Enter` on an HTML file (`.html`, `.htm`, `.xhtml`) shows it drawn as an image, as a browser would show it, so that you can check how a slide deck made in HTML looks and mark it up with the [red pen](#red-pen). The `P` preview shows it the same way. kura draws it with the Chrome, Chromium or Edge already on the machine (none comes with kura):

- **macOS**: `Google Chrome`, `Chromium` or `Microsoft Edge` in `/Applications` or `~/Applications`.
- **Linux**: `google-chrome`, `google-chrome-stable`, `chromium`, `chromium-browser`, `microsoft-edge` or `microsoft-edge-stable` on `PATH` (also looked for on macOS, after the apps). The snap Chromium of Ubuntu may draw nothing (a snap has a `/tmp` of its own); Google Chrome's `.deb` works.
- **WSL**: a browser on the Linux side; Edge or Chrome of Windows is not used. Install Google Chrome's `.deb` on the Linux side (`wget https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb` then `sudo apt install ./google-chrome-stable_current_amd64.deb`). On Ubuntu, `apt install chromium-browser` / `chromium` installs a snap, which has a `/tmp` of its own: it has not been tried and may not work.
- Without a browser, HTML files are shown as text, highlighted, as before; `Enter` says `No Chrome / Chromium / Edge found: HTML is shown as text` (in WSL, a message saying to install Chrome on the Linux side: see [WSL](@/docs/wsl.md#html)).

How it is drawn:

- The browser runs headless (`--headless=new`) with a view of `[preview] html_size` (`1920x1080`, a 16:9 screen, by default), with a fresh profile in a temporary folder, removed afterwards. kura drives it over the DevTools protocol on a pipe (`--remote-debugging-pipe`): no port is opened, so nothing but kura (no page, no other program) can reach the browser's DevTools.
- **No network**: kura lets the page fetch from its own server only; any other request (the web, other ports of the machine) fails at once, so a page asking for the web is not slower to draw. Behind that, every request goes to a proxy address that closes every connection at once (a port kura holds; loopback addresses too), host names do not resolve, and WebRTC sends nothing but through the proxy (set in the fresh profile). Fonts and libraries loaded from the web (a CDN) are missing. A dialog the page opens (`alert()`, …) is dismissed at once.
- **Only the page's folder**: the page is opened from a small server of kura's own on `127.0.0.1` (a free port, the one address the proxy lets through, stopped when the drawing is done). It answers only under a random path made for each drawing (sent to the browser over the pipe, not on its command line, which other users of the machine can see) and only for the host `127.0.0.1`. It hands out the files in the page's folder and the folders below it: CSS, scripts, images and fonts there show as they would when linked by relative paths (`css/deck.css`, not `/css/deck.css`). It does not hand out, so the page cannot show (nor put into the image the red pen sends):
  - anything outside the folder: `file:///…` addresses, `../`, links leading out;
  - files and folders whose name starts with `.` (`.env`, `.git/…`);
  - what the [AI guard](@/docs/ai-config.md) denies, what `[log] private` lists and the usual key folders (`~/.ssh`, `~/.aws`, `~/.gnupg`, …), even inside the folder;
  - anything but the page itself when the page is right in a folder that holds far more than a page needs: the home folder, its `Downloads`, `Desktop` or `Documents`, `/`, `/Users` or `/home`, the root of a volume (`/Volumes/X`, `/mnt/x`, `/media/x`), a temporary folder (`/tmp`, `/var/tmp`, `/dev/shm`, `$XDG_RUNTIME_DIR`, …); and when the guard's rules cannot be read.

  Anywhere else the page's folder and the folders below it are handed out, but for the files above. The page itself is always shown. A hard link in the folder is a file of the folder and is handed out. Put what the page needs in its folder.
- Scripts run (slide frameworks need them; `[preview] html = false` never runs them), and get about 3 seconds of the page's time (timers, animations) before it is drawn.
- **Pages**: `]` / `[` turn them like PDF pages, and the title shows `3/12`.
  - A page longer than the screen is cut into screens: kura scrolls it down a screen at a time and draws each (the last one holds what is left), so a `100vh` block stays a screen, a header fixed to the top shows on every page as it does when you scroll, and pictures loaded lazily or shown on scrolling are there (each scroll gets a second of the page's time). At most 50 screens, drawn in one run of the browser; a longer page shows its first 50, and the info line says `Only the first 50 screens of the page are drawn`. A page that scrolls inside a box (not the window) is one screen.
  - A [reveal.js](https://revealjs.com/) deck gets a page per slide (vertical slides included), each drawn with all its fragments shown.
  - A [Marp](https://marp.app/) deck made by marp-cli (or Marp for VS Code) gets a page per slide: the default template (bespoke) with all its fragments shown and without its on-screen controls, and `--template bare` too. Other slide frameworks (impress.js, …) are drawn as pages.
- Drawing runs in the background ("Drawing…" meanwhile), one browser at a time; each run of the browser is stopped after 15 seconds (for the screens of a long page, those drawn by then are shown, and the info line says so). Moving the cursor to another file, closing the preview (`Esc`) or ending kura (`q`, the terminal closed, `SIGTERM`) stops it, with every process it started. Drawn pages are kept like converted documents (per file path, time and size, and the page size) and removed when kura exits; HTML files are drawn only when shown, never ahead.
- `T` switches to the text: in the preview (`Enter`) it opens the text viewer, where `m` goes back to the image; in the `P` preview `T` switches between the image and the text, and the choice is kept as the cursor moves to other files (like Markdown).
- The red pen (`a`) marks up the drawn page (once it is shown: it never draws it itself) and saves `deck.annotated.png`, or `deck.p3.annotated.png` for slide 3 of a deck or the third screen of a long page.
- On an ssh host or inside an archive, the HTML file alone is copied out and drawn (within `[preview] remote_max_size`); the CSS, scripts and images next to it are not there, which the info line says, so it may look broken.
- `[preview] html = false` shows HTML files as text again. `[preview] html_renderer` draws them with another command, e.g. `html_renderer = "wkhtmltoimage --width {width} {path} {out}"`: it gets `{path}`, `{url}` (the `file://` URL), `{out}` (the PNG to write, needed), `{width}` and `{height}`, is split into words like an external command's `run` (no shell), and its image is cut into pages as tall as the page size. kura does not cut the network for such a command, nor keep it to the page's folder. See [Configuration](@/docs/config.md#preview).

## PDF and Office documents

`Enter` on a PDF or an Office document (pptx, ppt, docx, doc, xlsx, xls, odp, odt, ods, …) shows its pages in the other pane, using commands found on `PATH`:

- **PDF**: `pdftoppm` and `pdfinfo` (poppler), or `mutool` (MuPDF).
- **Office documents**: LibreOffice (`soffice`, also looked up at `/Applications/LibreOffice.app/Contents/MacOS/soffice` on macOS) converts them to PDF, then poppler or MuPDF shows the pages. LibreOffice runs with its own profile in a temporary directory, so it does not touch the settings of a LibreOffice you have open.
- **macOS without those**: Quick Look (`qlmanage -t`) shows a thumbnail of the first page, without page turning.
- With none of them, `Enter` (and the `P` preview) says what to install.

Turning pages:

- `]` / `[` or `PageDown` / `PageUp` show the next / previous page (with a count: `3]`); the frame's title shows the page, e.g. `3/12`, and the status line tells you at the first / last page.
- `j` / `k` still step to the next / previous file (images, videos and documents); a document opens on its first page.
- The `P` preview shows the first page.

Converting runs in the background ("Converting…" meanwhile), so keys keep working while LibreOffice starts, which can take a few seconds; a conversion is stopped after 60 seconds and the reason is shown. The pages are kept in a temporary directory for each file path and modification time, so opening the same file again does not convert it again; the directory is removed when kura exits. Office documents are converted only when shown, never ahead.

Images, videos and documents on an ssh host are previewed too: they are fetched into the temporary directory first (up to 64 MiB by default, `[preview] remote_max_size`) and then shown the same way; see [ssh hosts](@/docs/ssh.md#what-works-on-a-host).

### Graphics protocols {#graphics-protocols}

kura asks the terminal at start-up which graphics protocol it supports and uses Kitty, Sixel or iTerm2 when it can, otherwise half blocks (coloured character cells). The protocol in use is shown in the preview footer, with `no reply` when the terminal did not answer. WezTerm and Konsole get iTerm2, because their Kitty / Sixel support is incomplete. To force a protocol, set `KURA_IMAGE_PROTOCOL` to `kitty`, `sixel`, `iterm2` or `halfblocks`. Windows Terminal draws Sixel images on a fixed 10x20 virtual cell, so they are coarser there than in terminals with the Kitty protocol.

Images are scaled with the cell size in pixels, which kura asks the terminal for (or reads from the window size). herdr 0.9.5 gives panes opened by a plugin (splits and popups) no pixel size until their first resize. When the terminal answers the Kitty query but not the cell size, as there, kura uses Kitty at once with a guessed cell size of 8x16 (also when Kitty is forced and the terminal does not answer at all), and the footer says `cell size guessed`: Kitty is told how many cells an image takes (see [Sharper images](#sharper)), so a wrong guess does not cut the image off, it only makes it a little less sharp (herdr stretches the image to its cells, so it may also be slightly out of proportion). With any other protocol kura stays with half blocks, even when one is forced, and the footer says `no cell size`: a made-up size would blur the image and cut it off. Resizing the pane brings the real size, and kura then switches to it; or set `KURA_CELL_SIZE`, e.g. `12x32`. Plugin panes inherit the environment of the herdr server, so export `KURA_CELL_SIZE` in your shell profile and restart the server (`herdr server stop`, then `herdr`). A popup cannot be resized on its own: resize the terminal window, or use `KURA_CELL_SIZE`.

### Sharper images {#sharper}

With the Kitty protocol kura tells the terminal how many cells an image takes (`c=` / `r=` of its placement), so the terminal fits the image to those cells, whatever cell size it assumes itself. A multiplexer that cannot know the real cell size (herdr on WSL assumes 8x16) no longer shows the top left corner of the image enlarged.

That also lets kura send more pixels than the cells hold, for the terminal to shrink: images are made with the cells times the cell size times `[preview] image_scale` (`auto` by default: 2 for 8x16 cells, 3 for 6x12, 1 for 12x32 and larger; or 1 to 4), never with more pixels than the image has, and at most about 3 million pixels per image (fewer when the pane is very large). Resizing and encoding happen in the background.

- Inside herdr, try without `cell_size` / `KURA_CELL_SIZE` first: the multiplexer's cell size and `image_scale = "auto"` usually give the sharpest result, and a `cell_size` other than the one it reports only makes the image coarser or heavier to send.
- A PDF or Office page that needs more pixels than the 2048 it was first drawn at is drawn again with poppler at the size wanted, also when shown whole.
- The red pen (`a`) makes its image with the cells' own pixels (scale 1): it sends the image again on every stroke.
- Sixel, iTerm2 and half blocks are drawn as before, with the cell size only.

{{ <clip name="pdf-preview" lang="en" /> }}

## Diffs (`D`)

{{ <screen name="diff" caption="D with one changed file in a git repository: its changes against HEAD." /> }}

`D` shows the diff between the files under the cursors of the left and right panes (`git diff --no-index`), for example the same file in the main checkout and in an agent's worktree. Removed lines are red, added lines green, hunk headers (`@@`) cyan. It scrolls like the text viewer; `Enter`, `q` or `Esc` closes it.

- If only the active pane's cursor is on a file inside a git repository (the other is on a directory, say), or both panes point to the same file inside a repository (as right after starting kura), that file's changes against `HEAD` (`git diff HEAD`) are shown.
- When there is nothing to diff — the active cursor is on a directory, both panes point to the same file outside a repository, or there are no differences — the reason is shown in the status line.

{{ <clip name="diff" lang="en" /> }}
