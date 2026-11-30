+++
title = "Installation"
description = "Prebuilt binaries, checksums, Cargo, ffmpeg and the supported platforms."
weight = 1
+++

## Supported platforms

| OS | Architecture | Release asset target |
| --- | --- | --- |
| macOS | Apple Silicon (arm64) | `aarch64-apple-darwin` |
| macOS | Intel (x86_64) | `x86_64-apple-darwin` |
| Linux / WSL2 | x86_64 | `x86_64-unknown-linux-musl` |
| Linux / WSL2 | aarch64 | `aarch64-unknown-linux-musl` |

The Linux binaries are statically linked against musl, so they run on any distribution and under WSL2. Native Windows is **not supported**; on Windows, run kura inside WSL2 (see [WSL](@/docs/wsl.md)).

## Prebuilt binaries (GitHub Releases)

Every [release](https://github.com/hanafsky/Kura/releases) has a `kura-<target>.tar.gz` archive and a matching `kura-<target>.tar.gz.sha256` checksum for each target above. Download both, verify, extract and put the binary on your `PATH`:

```sh
# Pick your target from the table above
TARGET=aarch64-apple-darwin

curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz"
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz.sha256"

# Verify the checksum (should print "kura-<target>.tar.gz: OK")
shasum -a 256 -c "kura-${TARGET}.tar.gz.sha256"    # macOS
# sha256sum -c "kura-${TARGET}.tar.gz.sha256"      # Linux / WSL2

# Extract; the archive contains a kura-<target>/ directory
tar -xzf "kura-${TARGET}.tar.gz"

mkdir -p ~/.local/bin
mv "kura-${TARGET}/kura" ~/.local/bin/
```

Make sure `~/.local/bin` (or the directory you chose) is on your `PATH`, then run `kura --version`.

### macOS: archives downloaded with a browser

Files downloaded with `curl` are not quarantined, so the steps above need nothing more. If you downloaded the archive with a web browser, Gatekeeper may refuse to run `kura` because it is unsigned. A dialog titled **“kura” Not Opened** says that Apple could not verify “kura” is free of malware, with the buttons **Move to Trash** and **Done**. Press **Done** (not Move to Trash), then remove the quarantine attribute from the extracted binary and run it again:

```sh
xattr -d com.apple.quarantine ~/.local/bin/kura
```

If it prints `No such xattr`, the attribute was not set and you can ignore it.

If `xattr` is not allowed (e.g. on a managed Mac), open System Settings → Privacy & Security and press **Open Anyway** next to “kura” was blocked, then run it again.

## Build from source with Cargo

With a Rust toolchain (for example from [rustup](https://rustup.rs/)):

```sh
cargo install --git https://github.com/hanafsky/Kura
```

This installs `kura` into `~/.cargo/bin`.

## ffmpeg (optional)

Video previews and HEIC / AVIF images need `ffmpeg` and `ffprobe`; both come with the `ffmpeg` package. Everything else works without them.

```sh
# macOS (Homebrew)
brew install ffmpeg

# Debian / Ubuntu / WSL2
sudo apt install ffmpeg
```

## PDF and Office documents (optional)

PDF previews need poppler (`pdftoppm`, `pdfinfo`) or MuPDF (`mutool`); Office documents need LibreOffice as well. On macOS without them, Quick Look shows the first page. See [PDF and Office documents](@/docs/preview.md#pdf-and-office-documents).

```sh
# macOS (Homebrew)
brew install poppler
brew install --cask libreoffice

# Debian / Ubuntu / WSL2
sudo apt install poppler-utils
sudo apt install libreoffice    # or libreoffice-impress / -writer / -calc
```

## Optional tools kura can use

- `git` — status marks, `M` / `i` filters, `D` (diff) and `W` (worktrees).
- `jq` and a POSIX shell — for the Claude Code hook behind `A` (see [Agent terminals](@/docs/agents.md#files-changed-by-the-agent)).
- A clipboard tool for `Y`: `pbcopy` (macOS), `wl-copy` or `xclip` (Linux), `clip.exe` (WSL). kura also sends OSC 52, see [Environment variables](@/docs/environment.md).
