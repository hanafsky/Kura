+++
title = "Installation"
description = "Homebrew, the install script, servers without internet or sudo, Cargo, and the supported platforms."
weight = 1
+++

## Supported platforms

| OS | Architecture | Release asset target |
| --- | --- | --- |
| macOS | Apple Silicon (arm64) | `aarch64-apple-darwin` |
| macOS | Intel (x86_64) | `x86_64-apple-darwin` |
| Linux / WSL2 | x86_64 | `x86_64-unknown-linux-musl` |
| Linux / WSL2 | aarch64 | `aarch64-unknown-linux-musl` |

The Linux binaries are statically linked against musl, so they run on any distribution, whatever its glibc, and under WSL2. Native Windows is **not supported**; on Windows, run kura inside WSL2 (see [WSL](@/docs/wsl.md)).

## Ways to install

The tabs put the ways in the order for your system (read in your browser only; nothing is sent).

{{ <install_ways lang="en" /> }}

## Homebrew

On macOS, and on Linux with [Homebrew on Linux](https://docs.brew.sh/Homebrew-on-Linux):

```sh
brew install hanafsky/tap/kura
brew upgrade kura      # later, for a new release
```

The formula lives in [hanafsky/homebrew-tap](https://github.com/hanafsky/homebrew-tap) and installs the same release archives as below (on Linux, the static musl build).

## The install script {#install-script}

```sh
curl -fsSL https://hanafsky.com/Kura/install.sh | sh
# or
wget -qO- https://hanafsky.com/Kura/install.sh | sh
```

[install.sh](https://github.com/hanafsky/Kura/blob/main/install.sh) is a POSIX `sh` script. It picks the archive for your OS and CPU (`uname`), downloads it with curl or wget, checks it against its `.sha256` (with `sha256sum`, `shasum -a 256` or `openssl`) and stops if they differ, checks that the binary runs, and puts `kura` in `~/.local/bin`. It never uses sudo. If `~/.local/bin` is not on your `PATH`, it says how to add it. Running it again updates kura.

| Variable or option | Does |
| --- | --- |
| `KURA_VERSION=v1.5.0` | a given release instead of the latest (`1.5.0` without the `v` works too) |
| `KURA_INSTALL_DIR=DIR` | where to put `kura` (default `~/.local/bin`) |
| `KURA_DOWNLOAD_URL=URL` | a mirror of the release files (`URL/latest/download/…`, `URL/download/v1.5.0/…`) |
| `--file ARCHIVE` | install from an archive you downloaded yourself (below) |

```sh
curl -fsSL https://hanafsky.com/Kura/install.sh | KURA_VERSION=v1.5.0 KURA_INSTALL_DIR="$HOME/bin" sh
```

To read it before running it: `curl -fsSLO https://hanafsky.com/Kura/install.sh`, read `install.sh`, then `sh install.sh`.

## A server without internet {#offline}

On a PC that can reach GitHub, download the archive for the server (`x86_64-unknown-linux-musl`, or `aarch64-unknown-linux-musl` for arm), its checksum and the script, copy them over, and install from the file:

```sh
# on a PC with internet
curl -LO https://github.com/hanafsky/Kura/releases/latest/download/kura-x86_64-unknown-linux-musl.tar.gz
curl -LO https://github.com/hanafsky/Kura/releases/latest/download/kura-x86_64-unknown-linux-musl.tar.gz.sha256
curl -LO https://hanafsky.com/Kura/install.sh
scp install.sh kura-x86_64-unknown-linux-musl.tar.gz* server:

# on the server
sh install.sh --file kura-x86_64-unknown-linux-musl.tar.gz
```

With `kura-…tar.gz.sha256` next to the archive, the checksum is checked; without it, the script says so and installs anyway. An archive for the wrong CPU is refused before anything is replaced. `uname -m` on the server tells you which one you need (`x86_64` or `aarch64`).

## On a company server {#company-servers}

kura is made to be installed where you have no admin rights:

- **No sudo.** The script installs into your home (`~/.local/bin`, or `KURA_INSTALL_DIR`). Homebrew is not needed.
- **Any distribution, any glibc.** The Linux builds are statically linked against musl (the release checks this), so they need no shared library: old CentOS / RHEL, Debian or Ubuntu are fine.
- **A proxy.** curl and wget read the usual variables. Set them in lowercase (curl reads `http_proxy` only in lowercase):

  ```sh
  export https_proxy=http://proxy.example.com:8080
  export http_proxy=http://proxy.example.com:8080
  export no_proxy=localhost,127.0.0.1,.example.com
  curl -fsSL https://hanafsky.com/Kura/install.sh | sh
  ```

  If the proxy replaces TLS certificates with the company's own, point curl at that CA (`export CURL_CA_BUNDLE=/path/to/company-ca.pem`; for wget, `ca_certificate = /path/to/company-ca.pem` in `~/.wgetrc`). The hosts to allow are `hanafsky.com` (the script), `github.com` and `release-assets.githubusercontent.com` (the archives, which GitHub redirects to).
- **No internet.** See [A server without internet](#offline), or keep the release files on an internal server and set `KURA_DOWNLOAD_URL`.
- **Images.** Image previews depend on the terminal you connect from (Kitty, Sixel or iTerm2 graphics; half blocks elsewhere), not on the server; through tmux or screen they may fall back to half blocks. Video, PDF and Office previews need ffmpeg, poppler and LibreOffice on the server; everything else works without them.

## cargo binstall

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall), the prebuilt binary of the release, without compiling:

```sh
cargo binstall --git https://github.com/hanafsky/Kura kura
```

The `--git` is needed: the crate named `kura` on crates.io is a different project.

## Build from source with Cargo

With a Rust toolchain (for example from [rustup](https://rustup.rs/)):

```sh
cargo install --git https://github.com/hanafsky/Kura
```

This installs `kura` into `~/.cargo/bin`.

## Prebuilt binaries by hand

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

Files downloaded with `curl` or Homebrew are not quarantined, so the ways above need nothing more. If you downloaded the archive with a web browser, Gatekeeper may refuse to run `kura` because it is unsigned. A dialog titled **“kura” Not Opened** says that Apple could not verify “kura” is free of malware, with the buttons **Move to Trash** and **Done**. Press **Done** (not Move to Trash), then remove the quarantine attribute from the extracted binary and run it again:

```sh
xattr -d com.apple.quarantine ~/.local/bin/kura
```

If it prints `No such xattr`, the attribute was not set and you can ignore it.

If `xattr` is not allowed (e.g. on a managed Mac), open System Settings → Privacy & Security and press **Open Anyway** next to “kura” was blocked, then run it again.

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
