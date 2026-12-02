+++
title = "kura"
template = "index.html"

[extra]
eyebrow = "ターミナルの 2 画面ファイラ · コーディングエージェントの隣に"
h1_a = "エージェントが書く。"
h1_b_pre = ""
h1_pen = "赤ペン"
h1_b_post = "は、あなたが持つ。"
tagline = "エージェントが触るファイルを、2 画面で。"
lede = "kura（蔵）は、Claude Code などの隣のペインに置くファイラです。変更されたファイルを見て、画像や PDF のページに朱を入れて返し、計画は確かめてから実行し、あとから取り消せます。"
hero_binaries = "ビルド済みバイナリ"
stage_note = "実機の画面を録画したもの（赤ペン）。このページの画面は、すべて kura そのものです。"
chip_pen = "赤ペン"
chip_path = "エージェントへ @path"
chip_changes = "エージェントの変更"
chip_undo = "計画を取り消す"

agents_label = "エージェントの隣で"
agents_title = "エージェントの、隣のペインに。"
agents_caption = "herdr の中の kura（実機の録画）：Y でエージェントの入力欄に @path を入れる。"
agents_md = """
- **`Y`** は、選んだファイルを `@path` 形式でエージェントへ送ります。[herdr](https://herdr.dev) や Herdr.app の中ではエージェントのペインへ直接入力し、それ以外ではコピーします。
- **`A`** は、エージェントが編集したファイルを新しい順に一覧にします（Claude Code のフックを使います）。
- **`W`** は、リポジトリの git worktree と、それぞれで作業しているエージェントを一覧にし、開けます。
- **`kura msg reveal <file>`** で、エージェントやエディタから、動いている kura にファイルを指させます。

詳しくは [エージェント用ターミナルとの連携](@/docs/agents.ja.md)。
"""
tracks = "**忍びの足跡は残ります。** 直近 10 秒以内に変わった名前は強調されるので、編集が入った瞬間が見えます。`D` を押せば、手元のチェックアウトとエージェントの worktree にある同じファイルの差分が出ます。"

guard_label = "ガードと取り消し"
guard_title = "エージェントは提案する。決めるのはあなた。あとで戻せる。"
guard_md = """
- **計画。** エージェントにファイルを直接動かさせる代わりに、作業を計画として kura に送らせます（`kura msg plan`）。kura は手順と、実行後にフォルダがどうなるかを出します。`y` で残した手順を実行し、`u` で計画をまとめて取り消します。
- **AI ガード。** エージェントが kura に頼めるのは、kura を起動したフォルダ、その worktree、許可したフォルダの中だけです。`[ai] deny` と Claude Code の `Read(...)` の禁止ルールに当たるものは、symlink の先も含めて断ります。
- **完全には消しません。** 計画でできるのはゴミ箱への移動までで、完全に消す操作は入れられません。

kura はエージェント自身のサンドボックスの代わりにはなりません。[AI と安全](@/docs/ai-safety.ja.md)、[AI の計画を承認する](@/docs/ai-plans.ja.md) を読んでください。
"""

demo_label = "まずはファイラとして"
demo_title = "動かして見る"
demo_lede = "作りものではなく、kura そのものです。疑似端末で動かし、画面を 1 文字ずつ読み取って記録しました（site/tools/record.py）。画面の下に出るのは、そのとき押したキーです。"
features_label = "できること"
features_title = "2 画面、Vim 風のキー、何でもプレビュー"
install_label_num = "インストール"
install_title = "バイナリ 1 つ。macOS・Linux・WSL2。"
install_label = "Cargo で入れる"
install_cargo_note = "Rust のツールチェーンでソースからビルドします。Windows ネイティブには対応していないので、WSL2 を使ってください。詳しくは [インストール](@/docs/install.ja.md)。"
install_plugin_label = "herdr のペインとして"
install_plugin_note = "先に kura 本体を入れてから、プラグインを入れます（herdr 0.9.5 以降）。エージェントの隣に kura を開けます。[エージェント用ターミナルとの連携](@/docs/agents.ja.md) を参照してください。"
install_bin_label = "ビルド済みバイナリ"
docs_title = "ドキュメント"
docs_lede = "はじめかた、すべてのキー、プレビュー、エージェント用ターミナルとの連携、WSL2、困ったときの対処。"
docs_cta = "ドキュメントを読む"
adventure_lede = "Vim 風のキーに慣れていなくても大丈夫です。左右の棚が鏡合わせになった蔵を整理整頓するゲームで、キーを覚えられます。忍びが見ています。"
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
'''
+++



{% <feature id="readme" name="README.md"> %}
左のペインは git リポジトリの一覧で、`?` は未追跡、`+` は中に変更あり、`!` は無視されたもの。右のペインは 2 つ目のフォルダか、カーソル下のエントリのプレビューです。

- **2 画面。** `h` / `l` で左右のペインと親フォルダを行き来し、`c` / `m`（`F5` / `F6`）で反対のペインへコピー・移動し、`y` / `p` でコピーと貼り付けをします。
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

{% <feature id="keys" name="keys.toml"> %}
| キー | 動作 |
| --- | --- |
| `j` `k` `gg` `G` | 移動（回数付き: `4j`） |
| `h` `l` | 親フォルダ／反対側のペイン |
| `Ctrl-o` `Tab` `H` | 戻る／進む／フォルダの履歴 |
| `b` `B` | お気に入りに登録・解除／お気に入りの一覧 |
| `<` `>` | 反対のペインのフォルダを取り込む／このフォルダを送る |
| `Enter` | 開く（フォルダ・テキストビューア・画像プレビュー） |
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
