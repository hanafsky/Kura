+++
title = "kura"
template = "index.html"

[extra]
tagline = "エージェントが触るファイルを、2 画面で。"
lede = "kura（蔵）は、Vim 風のキーで操作するターミナルの 2 画面ファイラです。コード・Markdown・画像・動画を一覧の隣でプレビューし、左右のファイルの差分を出し、コーディングエージェントの隣で働きます。エージェントへ @path を送り、エージェントが変更したファイルを一覧にし、git の worktree を行き来できます。"
scroll_hint = "スクロールで扉が開きます"
gate_alt = "ターミナルで動く kura。左に一覧、右のペインに README.md を整形して表示"
demo_title = "動かして見る"
demo_lede = "作りものではなく、kura そのものです。疑似端末で動かし、画面を 1 文字ずつ読み取って記録しました（site/tools/record.py）。画面の下に出るのは、そのとき押したキーです。"
features_title = "できること"
install_title = "インストール"
install_label = "Cargo で入れる"
install_alt = "macOS・Linux・WSL2 向けのビルド済みバイナリは [GitHub Releases](https://github.com/hanafsky/Kura/releases) にあります。[インストール](@/docs/install.ja.md) を参照してください。"
docs_title = "ドキュメント"
docs_lede = "はじめかた、すべてのキー、プレビュー、エージェント用ターミナルとの連携、WSL2、困ったときの対処。"
docs_cta = "ドキュメントを読む"
adventure_lede = "Vim 風のキーに慣れていなくても大丈夫です。左右の棚が鏡合わせになった蔵を整理整頓するゲームで、キーを覚えられます。"
adventure_cta = "kura adventure で遊ぶ"
install_md = '''
macOS（Apple Silicon・Intel）と Linux / WSL2（x86_64・aarch64）向けのビルド済みバイナリが、SHA-256 のチェックサム付きで [GitHub Releases](https://github.com/hanafsky/Kura/releases) にあります。

```sh
TARGET=aarch64-apple-darwin   # または x86_64-apple-darwin,
                              # x86_64-unknown-linux-musl, aarch64-unknown-linux-musl
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz"
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz.sha256"
shasum -a 256 -c "kura-${TARGET}.tar.gz.sha256"   # Linux: sha256sum -c
tar -xzf "kura-${TARGET}.tar.gz"
mv "kura-${TARGET}/kura" ~/.local/bin/
```

ソースからビルドするなら `cargo install --git https://github.com/hanafsky/Kura`。Windows ネイティブには対応していないので、WSL2 を使ってください。詳しくは [インストール](@/docs/install.ja.md)。
'''
+++


{% <feature id="readme" name="README.md"> %}
左のペインは git リポジトリの一覧で、`?` は未追跡、`+` は中に変更あり、`!` は無視されたもの。右のペインは 2 つ目のディレクトリか、カーソル下のエントリのプレビューです。

- **2 画面。** `h` / `l` で左右のペインと親ディレクトリを行き来し、`c` / `m`（`F5` / `F6`）で反対のペインへコピー・移動し、`y` / `p` でコピーと貼り付けをします。
- **Vim 風のキー。** 回数付きの `j` / `k`（`4j`）、`gg` / `G`、`/` で検索、`V` で範囲選択。
- **バイナリ 1 つ。** Rust・ratatui・crossterm 製。macOS・Linux・WSL2 で動きます。
{% </feature> %}

{% <feature id="preview" name="preview.rs"> %}
`P` を押すと、カーソル下のエントリのプレビューを反対側のペインに出し続け、カーソルの移動に付いていきます。

- **コード**はシンタックスハイライト付き。言語はファイル名やシバンから判定します。
- **Markdown** は整形して表示（見出し・リスト・表・コードブロック）。`T`（ビューアでは `m`）で元のテキストに切り替え。
- **画像**は Kitty・Sixel・iTerm2 の画像プロトコルで表示（使えない端末ではハーフブロック）。
- **動画**はサムネイルと再生時間・コーデック・解像度（`ffmpeg` が必要）。
- **PDF と Office 文書**はページ送り付きで（poppler と、Office 文書には LibreOffice が必要）。

詳しくは [ビューアとプレビュー](@/docs/preview.ja.md)。
{% </feature> %}

{% <feature id="diff" name="diff/"> %}
`D` は左右のカーソル下のファイルの差分を出します。たとえば main のチェックアウトとエージェントの worktree にある同じファイルを比べられます。git リポジトリ内のファイルが 1 つだけなら、そのファイルの `HEAD` との差分を出します。

名前の前には git の状態が付き、直近 10 秒以内に変わったもの（kura でもエージェントでも）は強調されるので、編集が入った瞬間が見えます。
{% </feature> %}

{% <feature id="agents" name="agents/"> %}
kura はコーディングエージェントの隣に置くために作っています。

- **`Y`** は選んだファイルを `@path` 形式（`@src/main.rs`）でコピーします。[herdr](https://herdr.dev) の中では、エージェントのペインへ直接入力します。
- **`A`** は、エージェントが編集したファイルを新しい順に一覧にします（Claude Code のフックを使います）。
- **`W`** は、リポジトリの git worktree と、それぞれで作業しているエージェントを一覧にし、開けます。
- **`kura msg reveal <file>`** で、エージェントやエディタから動いている kura にファイルを指させます。
- **herdr のプラグイン**で、エージェントの隣のペインに kura を開けます。worktree を作るたびに開くこともできます。

[エージェント用ターミナルとの連携](@/docs/agents.ja.md) を参照してください。
{% </feature> %}

{% <feature id="keys" name="keys.toml"> %}
| キー | 動作 |
| --- | --- |
| `j` `k` `gg` `G` | 移動（回数付き: `4j`） |
| `h` `l` | 親ディレクトリ／反対側のペイン |
| `Ctrl-o` `Tab` `H` | 戻る／進む／フォルダの履歴 |
| `b` `B` | お気に入りに登録・解除／お気に入りの一覧 |
| `<` `>` | 反対のペインのフォルダを取り込む／このフォルダを送る |
| `Enter` | 開く（ディレクトリ・テキストビューア・画像プレビュー） |
| `P` | 一覧の隣にプレビュー |
| `v` `V` | マーク／範囲でマーク |
| `c` `m` | 反対のペインへコピー／移動（`F5` `F6`） |
| `y` `p` | コピー／貼り付け |
| `x` `X` | ゴミ箱へ／完全に削除 |
| `/` `n` `N` | 検索 |
| `D` | 左右の差分 |
| `Y` `A` `W` | エージェントへ `@path`、変更されたファイル、worktree |
| `q` | 終了 |

すべてのキーは [キー操作の一覧](@/docs/keys.ja.md) にあります。
{% </feature> %}
