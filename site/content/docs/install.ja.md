+++
title = "インストール"
description = "ビルド済みバイナリ、チェックサム、Cargo、ffmpeg と対応環境。"
weight = 1
+++

## 対応環境

| OS | アーキテクチャ | Release のターゲット |
| --- | --- | --- |
| macOS | Apple Silicon (arm64) | `aarch64-apple-darwin` |
| macOS | Intel (x86_64) | `x86_64-apple-darwin` |
| Linux / WSL2 | x86_64 | `x86_64-unknown-linux-musl` |
| Linux / WSL2 | aarch64 | `aarch64-unknown-linux-musl` |

Linux 版は musl で静的リンクしているので、どのディストリビューションでも、WSL2 でも動きます。Windows ネイティブには**対応していません**。Windows では WSL2 の中で kura を使ってください（[WSL](@/docs/wsl.ja.md) を参照）。

## ビルド済みバイナリ（GitHub Releases）

各 [Release](https://github.com/hanafsky/Kura/releases) には、上の表のターゲットごとに `kura-<target>.tar.gz` と、対応するチェックサム `kura-<target>.tar.gz.sha256` があります。両方を落とし、確かめてから展開し、`PATH` の通った場所に置きます。

```sh
# 上の表からターゲットを選ぶ
TARGET=aarch64-apple-darwin

curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz"
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz.sha256"

# チェックサムを確かめる（"kura-<target>.tar.gz: OK" と出れば正常）
shasum -a 256 -c "kura-${TARGET}.tar.gz.sha256"    # macOS
# sha256sum -c "kura-${TARGET}.tar.gz.sha256"      # Linux / WSL2

# 展開する（中身は kura-<target>/ ディレクトリ）
tar -xzf "kura-${TARGET}.tar.gz"

mkdir -p ~/.local/bin
mv "kura-${TARGET}/kura" ~/.local/bin/
```

`~/.local/bin`（または選んだディレクトリ）が `PATH` に入っていることを確かめ、`kura --version` を実行してみてください。

### macOS：ブラウザで落としたアーカイブ

`curl` で落としたファイルには quarantine 属性が付かないので、上の手順のままで動きます。ブラウザで落とした場合は、署名がないため Gatekeeper が `kura` の実行を拒むことがあります。このとき「**“kura”は開いていません** — Apple は、“kura”に Mac に損害を与えたり、プライバシーを侵害する可能性のあるマルウェアが含まれていないことを検証できませんでした。」というダイアログに「ゴミ箱に入れる」と「完了」が出ます。**「完了」を押し**（「ゴミ箱に入れる」は押さない）、展開したバイナリから quarantine 属性を外してから、もう一度実行してください。

```sh
xattr -d com.apple.quarantine ~/.local/bin/kura
```

`No such xattr` と出た場合は属性が付いていないので、そのままで構いません。

`xattr` が使えない場合（会社の管理下の Mac など）は、システム設定 →「プライバシーとセキュリティ」で「“kura”はブロックされました」の横の「このまま開く」を押してから、もう一度実行してください。

## Cargo でソースからビルドする

Rust のツールチェーン（[rustup](https://rustup.rs/) など）があれば：

```sh
cargo install --git https://github.com/hanafsky/Kura
```

`kura` は `~/.cargo/bin` に入ります。

## ffmpeg（任意）

動画のプレビューと HEIC / AVIF の画像には `ffmpeg` と `ffprobe` が必要です（どちらも `ffmpeg` パッケージに入っています）。それ以外の機能は無くても動きます。

```sh
# macOS (Homebrew)
brew install ffmpeg

# Debian / Ubuntu / WSL2
sudo apt install ffmpeg
```

## PDF と Office 文書（任意）

PDF のプレビューには poppler（`pdftoppm`、`pdfinfo`）か MuPDF（`mutool`）が、Office 文書にはさらに LibreOffice が必要です。macOS でこれらが無いときは、Quick Look で 1 ページ目を表示します。[PDF と Office 文書](@/docs/preview.ja.md#pdf-to-office-wen-shu) を参照してください。

```sh
# macOS (Homebrew)
brew install poppler
brew install --cask libreoffice

# Debian / Ubuntu / WSL2
sudo apt install poppler-utils
sudo apt install libreoffice    # または libreoffice-impress / -writer / -calc
```

## kura が使う任意のツール

- `git` — 状態の記号、`M` / `i` のフィルタ、`D`（差分）、`W`（worktree）。
- `jq` と POSIX シェル — `A` のための Claude Code のフック（[エージェント用ターミナルとの連携](@/docs/agents.ja.md#ezientogabian-geng-sitahuairu) を参照）。
- `Y` のクリップボード用のツール：`pbcopy`（macOS）、`wl-copy` か `xclip`（Linux）、`clip.exe`（WSL）。kura は OSC 52 も送ります（[環境変数](@/docs/environment.ja.md) を参照）。
