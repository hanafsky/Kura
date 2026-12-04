+++
title = "インストール"
description = "Homebrew、インストールスクリプト、インターネットや sudo の無いサーバー、Cargo と対応環境。"
weight = 1
+++

## 対応環境

| OS | アーキテクチャ | Release のターゲット |
| --- | --- | --- |
| macOS | Apple Silicon (arm64) | `aarch64-apple-darwin` |
| macOS | Intel (x86_64) | `x86_64-apple-darwin` |
| Linux / WSL2 | x86_64 | `x86_64-unknown-linux-musl` |
| Linux / WSL2 | aarch64 | `aarch64-unknown-linux-musl` |

Linux 版は musl で静的リンクしているので、glibc の版を問わずどのディストリビューションでも、WSL2 でも動きます。Windows ネイティブには**対応していません**。Windows では WSL2 の中で kura を使ってください（[WSL](@/docs/wsl.ja.md) を参照）。

## 入れ方

タブは、見ている人の OS に合わせて入れ方を並べ替えます（判定はブラウザの中だけで行い、どこにも送りません）。

{{ <install_ways lang="ja" /> }}

## Homebrew

macOS と、Linux では [Linux 版の Homebrew](https://docs.brew.sh/Homebrew-on-Linux) で：

```sh
brew install hanafsky/tap/kura
brew upgrade kura      # 新しいリリースが出たら
```

Formula は [hanafsky/homebrew-tap](https://github.com/hanafsky/homebrew-tap) にあり、下と同じリリースのアーカイブを入れます（Linux では musl で静的リンクした版）。

## インストールスクリプト {#install-script}

```sh
curl -fsSL https://hanafsky.com/Kura/install.sh | sh
# または
wget -qO- https://hanafsky.com/Kura/install.sh | sh
```

[install.sh](https://github.com/hanafsky/Kura/blob/main/install.sh) は POSIX の `sh` スクリプトです。OS と CPU（`uname`）に合うアーカイブを選んで curl か wget で落とし、`.sha256` と照らし合わせ（`sha256sum`・`shasum -a 256`・`openssl` のどれか）、違えば中止します。バイナリが動くことを確かめてから `~/.local/bin` に `kura` を置きます。sudo は使いません。`~/.local/bin` が `PATH` に無ければ、足し方を案内します。もう一度実行すると kura を更新します。

| 変数・オプション | 働き |
| --- | --- |
| `KURA_VERSION=v1.5.0` | 最新ではなく、この版を入れる（`v` を付けない `1.5.0` でも可） |
| `KURA_INSTALL_DIR=DIR` | `kura` を置くフォルダ（既定は `~/.local/bin`） |
| `KURA_DOWNLOAD_URL=URL` | リリースのファイルのミラー（`URL/latest/download/…`、`URL/download/v1.5.0/…`） |
| `--file ARCHIVE` | 自分で落としたアーカイブから入れる（下を参照） |

```sh
curl -fsSL https://hanafsky.com/Kura/install.sh | KURA_VERSION=v1.5.0 KURA_INSTALL_DIR="$HOME/bin" sh
```

実行する前に中を読むなら：`curl -fsSLO https://hanafsky.com/Kura/install.sh` で落として `install.sh` を読み、`sh install.sh`。

## インターネットに出られないサーバー {#offline}

GitHub につながる PC で、サーバー用のアーカイブ（`x86_64-unknown-linux-musl`、arm なら `aarch64-unknown-linux-musl`）とチェックサムとスクリプトを落としてサーバーに運び、ファイルから入れます。

```sh
# インターネットにつながる PC で
curl -LO https://github.com/hanafsky/Kura/releases/latest/download/kura-x86_64-unknown-linux-musl.tar.gz
curl -LO https://github.com/hanafsky/Kura/releases/latest/download/kura-x86_64-unknown-linux-musl.tar.gz.sha256
curl -LO https://hanafsky.com/Kura/install.sh
scp install.sh kura-x86_64-unknown-linux-musl.tar.gz* server:

# サーバーで
sh install.sh --file kura-x86_64-unknown-linux-musl.tar.gz
```

アーカイブの隣に `kura-…tar.gz.sha256` があればチェックサムを確かめます。無ければそう伝えてから入れます。CPU の違うアーカイブは、何も置き換える前に断ります。どちらが要るかはサーバーの `uname -m`（`x86_64` か `aarch64`）で分かります。

## 会社のサーバーで使う {#company-servers}

kura は管理者の権限が無いところでも入れられるようにしてあります。

- **sudo が無い。** スクリプトはホームの中（`~/.local/bin`、または `KURA_INSTALL_DIR`）に入れます。Homebrew も要りません。
- **ディストリや glibc の版を問わない。** Linux 版は musl で静的リンクしていて（リリースのときに確かめています）、共有ライブラリを何も使いません。古い CentOS / RHEL、Debian、Ubuntu でも動きます。
- **プロキシ越し。** curl と wget はいつもの環境変数を読みます。小文字で設定してください（curl は `http_proxy` を小文字でしか読みません）。

  ```sh
  export https_proxy=http://proxy.example.com:8080
  export http_proxy=http://proxy.example.com:8080
  export no_proxy=localhost,127.0.0.1,.example.com
  curl -fsSL https://hanafsky.com/Kura/install.sh | sh
  ```

  プロキシが TLS の証明書を会社のものに差し替える場合は、その CA を curl に教えます（`export CURL_CA_BUNDLE=/path/to/company-ca.pem`。wget なら `~/.wgetrc` に `ca_certificate = /path/to/company-ca.pem`）。許可が要るホストは `hanafsky.com`（スクリプト）、`github.com` と `release-assets.githubusercontent.com`（アーカイブ。GitHub がここへ転送します）です。
- **インターネットに出られない。** [インターネットに出られないサーバー](#offline) の手順か、リリースのファイルを社内のサーバーに置いて `KURA_DOWNLOAD_URL` を指定します。
- **画像。** 画像のプレビューはサーバーではなく、つないでいる端末しだいです（Kitty・Sixel・iTerm2 のグラフィックス。ほかではハーフブロック）。tmux や screen を挟むとハーフブロックになることがあります。動画・PDF・Office のプレビューにはサーバーに ffmpeg・poppler・LibreOffice が要ります。それ以外はそれらが無くても動きます。

## cargo binstall

[cargo-binstall](https://github.com/cargo-bins/cargo-binstall) があれば、リリースのビルド済みバイナリをコンパイルせずに入れられます。

```sh
cargo binstall --git https://github.com/hanafsky/Kura kura
```

`--git` が要ります。crates.io の `kura` という crate は別のプロジェクトです。

## Cargo でソースからビルドする

Rust のツールチェーン（[rustup](https://rustup.rs/) など）があれば：

```sh
cargo install --git https://github.com/hanafsky/Kura
```

`kura` は `~/.cargo/bin` に入ります。

## ビルド済みバイナリを手で入れる

各 [Release](https://github.com/hanafsky/Kura/releases) には、上の表のターゲットごとに `kura-<target>.tar.gz` と、対応するチェックサム `kura-<target>.tar.gz.sha256` があります。両方を落とし、確かめてから展開し、`PATH` の通った場所に置きます。

```sh
# 上の表からターゲットを選ぶ
TARGET=aarch64-apple-darwin

curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz"
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz.sha256"

# チェックサムを確かめる（"kura-<target>.tar.gz: OK" と出れば正常）
shasum -a 256 -c "kura-${TARGET}.tar.gz.sha256"    # macOS
# sha256sum -c "kura-${TARGET}.tar.gz.sha256"      # Linux / WSL2

# 展開する（中身は kura-<target>/ フォルダ）
tar -xzf "kura-${TARGET}.tar.gz"

mkdir -p ~/.local/bin
mv "kura-${TARGET}/kura" ~/.local/bin/
```

`~/.local/bin`（または選んだフォルダ）が `PATH` に入っていることを確かめ、`kura --version` を実行してみてください。

### macOS：ブラウザで落としたアーカイブ

`curl` や Homebrew で落としたファイルには quarantine 属性が付かないので、上の方法のままで動きます。ブラウザで落とした場合は、署名がないため Gatekeeper が `kura` の実行を拒むことがあります。このとき「**“kura”は開いていません** — Apple は、“kura”に Mac に損害を与えたり、プライバシーを侵害する可能性のあるマルウェアが含まれていないことを検証できませんでした。」というダイアログに「ゴミ箱に入れる」と「完了」が出ます。**「完了」を押し**（「ゴミ箱に入れる」は押さない）、展開したバイナリから quarantine 属性を外してから、もう一度実行してください。

```sh
xattr -d com.apple.quarantine ~/.local/bin/kura
```

`No such xattr` と出た場合は属性が付いていないので、そのままで構いません。

`xattr` が使えない場合（会社の管理下の Mac など）は、システム設定 →「プライバシーとセキュリティ」で「“kura”はブロックされました」の横の「このまま開く」を押してから、もう一度実行してください。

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
