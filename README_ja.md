# kura

Rust 製の、ターミナルで動く 2 画面のファイルマネージャーです。コーディングエージェントの隣で使うことを考えて作っています。Vim ライクなキー、画像・動画・PDF・Office 文書のプレビュー、ssh の接続先をペインで開く機能に加えて、エージェントにファイルを渡し、エージェントが変更したものを見る仕組みを備えています。

[English](README.md) · **ドキュメント:** <https://hanafsky.com/Kura/ja/docs/> · **ゲームでキーを覚える:** [kura adventure](https://hanafsky.com/Kura/ja/adventure/)

<p align="center">
  <img src="docs/assets/kura-preview.gif" width="720" alt="ターミナルの kura。左のペインに ~/photos の一覧があり、j でカーソルを下げるたびに右のペインに画像が順に表示され、最後に動画のサムネイルと再生時間・コーデックが出る">
</p>

## 特徴

- **2 画面と Vim ライクなキー:** `j` / `k` / `h` / `l`、回数付き（`4j`）、ローマ字で日本語の名前も探せる検索（migemo）、パターンでのマーク、履歴、お気に入り、zoxide — [基本操作](https://hanafsky.com/Kura/ja/docs/basics/)、[キー一覧](https://hanafsky.com/Kura/ja/docs/keys/)
- **反対のペインへ 1 キーでコピー・移動**（`c` / `m`）。バックグラウンドで動き、取り消し（`u`）もできる。エディタでの一括リネーム（`E`）、ドラッグ＆ドロップ — [キー一覧](https://hanafsky.com/Kura/ja/docs/keys/)
- **プレビュー:** ハイライト付きのソース、整形した Markdown、画像（Kitty / Sixel / iTerm2 の画像プロトコル）、動画、ページ送り付きの PDF と Office 文書、全画面表示（`f`）、画像に印を付けてエージェントに渡す赤ペン（`a`） — [ビューアとプレビュー](https://hanafsky.com/Kura/ja/docs/preview/)
- **git:** 状態の記号、変更のあるものだけ表示（`M`）、差分（`D`）、worktree（`W`）
- **ssh の接続先をペインで開く**（`S`）。SFTP で、手元の `ssh` と `~/.ssh/config` を使う — [ssh の接続先](https://hanafsky.com/Kura/ja/docs/ssh/)
- **コーディングエージェントと使う:** `@path` の参照（`Y`）、エージェントが変更したファイル（`A`）、自分が動かしたファイルをエージェントに伝える `kura log`、承認してから実行する計画。herdr・tmux・Rex では `Y` がエージェントのペインへ入力し、Herdr.app・Orca・T3 Code やそれ以外では `kura mcp`・`kura msg` とクリップボードで使える — [エージェント用ターミナルとの連携](https://hanafsky.com/Kura/ja/docs/agents/#supported-ades)
- **安全:** AI ガードが、AI からの依頼で触れてよい範囲を絞る — [AI と安全](https://hanafsky.com/Kura/ja/docs/ai-safety/)
- **設定ファイル:** キー、起動時の状態、自分の外部コマンド。AI に書いてもらうこともできる — [設定ファイル](https://hanafsky.com/Kura/ja/docs/config/)
- **画面は英語か日本語**。ロケールから選ぶ

## インストール

**Homebrew**（macOS、Linux）:

```bash
brew install hanafsky/tap/kura
```

**インストールスクリプト**（macOS、Linux、WSL2。sudo 不要で、`kura` を `~/.local/bin` に置く）:

```bash
curl -fsSL https://hanafsky.com/Kura/install.sh | sh
```

**cargo binstall**（`--git` が必要。crates.io の `kura` クレートは別のプロジェクト）:

```bash
cargo binstall --git https://github.com/hanafsky/Kura kura
```

Cargo でのビルド、手でのダウンロード、インターネットや sudo の無いサーバー、macOS の Gatekeeper の注意、プレビューに使う任意のツール（ffmpeg、poppler、LibreOffice）は[インストール](https://hanafsky.com/Kura/ja/docs/install/)のページにあります。

## 最初の使い方

```bash
kura                 # 両方のペインを今のフォルダで開く
kura ~/src ~/Downloads
```

| キー | 動作 |
| --- | --- |
| `j` / `k` | 下 / 上へ（`4j` で 4 行） |
| `h` / `l` | 親フォルダへ、または反対のペインへ |
| `Enter` | フォルダや圧縮ファイル（zip・tar など。読み取り専用）に入る、ファイルを見る、画像・動画・文書をプレビュー |
| `P` | カーソルの項目を反対のペインでプレビュー |
| `v` | マークを付ける / 外す |
| `c` / `m` | 反対のペインのフォルダへコピー / 移動 |
| `r` | 名前の変更 |
| `x` | ゴミ箱へ（確認あり） |
| `u` | 直前のファイル操作を取り消す |
| `/` | 検索 |
| `Y` | `@path` としてコーディングエージェントのペインへ送る（herdr・tmux・Rex）。それ以外ではコピー |
| `?` | 今のモードのキーの一覧 |
| `q` | 終了 |

すべてのキーは[キー一覧](https://hanafsky.com/Kura/ja/docs/keys/)にあります。終了したときのフォルダへシェルを `cd` させるには[終了時の cd](https://hanafsky.com/Kura/ja/docs/shell/#zhong-liao-shi-no-cd) を見てください。

## ドキュメント

| ページ | 内容 |
| --- | --- |
| [インストール](https://hanafsky.com/Kura/ja/docs/install/) | すべての入れ方、対応環境、任意のツール |
| [基本操作](https://hanafsky.com/Kura/ja/docs/basics/) | ペイン、移動、マーク、コピー、フィルタ、ソート、色、お気に入り |
| [キー一覧](https://hanafsky.com/Kura/ja/docs/keys/) | モードごとのすべてのキー、マウス、ドラッグ＆ドロップ |
| [ビューアとプレビュー](https://hanafsky.com/Kura/ja/docs/preview/) | テキスト、Markdown、画像、動画、PDF と Office、赤ペン |
| [設定ファイル](https://hanafsky.com/Kura/ja/docs/config/) | すべての設定、キーの割り当て、外部コマンド |
| [AI に設定を書いてもらう](https://hanafsky.com/Kura/ja/docs/ai-config/) | `kura agent-guide`、`kura config check` |
| [コマンドラインとシェル](https://hanafsky.com/Kura/ja/docs/shell/) | 引数、終了時の cd、ファイル監視 |
| [環境変数](https://hanafsky.com/Kura/ja/docs/environment/) | kura が読むすべての変数 |
| [ssh の接続先](https://hanafsky.com/Kura/ja/docs/ssh/) | SFTP での一覧・プレビュー・コピー |
| [エージェント用ターミナルとの連携](https://hanafsky.com/Kura/ja/docs/agents/) | 対応している ADE（herdr・Herdr.app・tmux・Rex・Orca・T3 Code）、`Y`、herdr プラグイン、`A` のための Claude Code のフック（[エージェントが変更したファイル](https://hanafsky.com/Kura/ja/docs/agents/#ezientogabian-geng-sitahuairu)）、`kura log`、`kura msg`、`kura mcp` |
| [AI の計画を承認する](https://hanafsky.com/Kura/ja/docs/ai-plans/) | `kura msg plan` と承認画面 |
| [AI と安全](https://hanafsky.com/Kura/ja/docs/ai-safety/) | kura を通して AI が触れてよい範囲 |
| [WSL](https://hanafsky.com/Kura/ja/docs/wsl/) | Windows で使う |
| [トラブルシューティング](https://hanafsky.com/Kura/ja/docs/troubleshooting/) | よくある問題とステータスラインのメッセージ |

各ページのソースはこのリポジトリの [`site/content/docs/`](site/content/docs/) にあります（日本語は `*.ja.md`、英語は `*.md`）。

## 対応環境

macOS（Apple Silicon、Intel）と Linux / WSL2（x86_64、aarch64。静的リンクの musl ビルドなので、どのディストリビューションでも動く）。Windows のネイティブ環境には対応していないので、WSL2 の中で使ってください。画像のプレビューは、ターミナルが対応していれば Kitty・Sixel・iTerm2 の画像プロトコルで、それ以外では半ブロックで表示します。

## ライセンス

[Apache License, Version 2.0](LICENSE-APACHE) と [MIT license](LICENSE-MIT) のどちらか、好きな方の条件で使えます。

特に断りがない限り、kura に取り込むために送られた貢献（Apache-2.0 の定義による）は、追加の条件なしに上と同じ 2 つのライセンスで提供されるものとします。
