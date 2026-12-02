+++
title = "kura"
template = "index.html"

[extra]
eyebrow = "ターミナルの 2 画面ファイラ · AI エージェントの隣のペインで"
h1_a = "書くのは、エージェント。"
h1_b_pre = ""
h1_pen = "朱"
h1_pen_ring = false
h1_b_post = "を入れるのは、あなた。"
tagline = "エージェントの仕事を、2 画面で見届ける。"
lede = "kura（蔵）は、Claude Code などの隣のペインに置くファイラです。エージェントが変えたファイルを確かめ、画像や PDF のページに朱を入れて返す。計画は目を通してから実行し、あとから取り消すこともできます。"
hero_binaries = "ビルド済みバイナリ"
stage_note = "赤ペンを使うところを、実機で録画しました。このページの画面は、どれも本物の kura です。"
chip_pen = "赤ペン"
chip_path = "@path で渡す"
chip_changes = "変わったファイル"
chip_undo = "計画を取り消す"

agents_label = "エージェントの隣で"
agents_title = "隣のペインに、蔵をひとつ。"
agents_caption = "herdr で動かした kura の実機録画。Y を押すと、エージェントの入力欄に @path が入ります。"
agents_md = """
- **`Y`** は、選んだファイルを `@path` 形式でエージェントへ送ります。[herdr](https://herdr.dev) や Herdr.app の中ではエージェントのペインへ直接入力し、それ以外ではコピーします。
- **`A`** は、エージェントが編集したファイルを、新しい順に並べます（Claude Code のフックを使います）。
- **`W`** は、リポジトリの git worktree と、そこで作業しているエージェントを一覧で見せ、選んだ worktree を開けます。
- **`kura msg reveal <file>`** で、エージェントやエディタから、起動中の kura にファイルの場所を知らせます。

詳しくは [エージェント用ターミナルとの連携](@/docs/agents.ja.md)。
"""
tracks = "**忍びも、足跡は消せない。** この 10 秒のあいだに変わったファイルは名前が目立つので、編集が入る瞬間を見逃しません。`D` を押せば、手元のチェックアウトとエージェントの worktree で、同じファイルを見比べられます。"

guard_label = "ガードと取り消し"
guard_title = "案はエージェント、\n判はあなた。\n押したあとでも戻せる。"
guard_md = """
- **計画。** エージェントにはファイルを直接動かさせず、作業の計画を kura に送らせます（`kura msg plan`）。kura は手順と、実行したあとのフォルダの姿を見せます。残したい手順だけを `y` で実行し、`u` で計画ごと取り消せます。
- **AI ガード。** エージェントが kura に頼めるのは、kura を起動したフォルダ、その worktree、許可したフォルダの中だけです。`[ai] deny` と Claude Code の `Read(...)` の禁止ルールに当たる場所は、symlink をたどった先でも断ります。
- **消すのは、ゴミ箱まで。** 計画で削除できるのはゴミ箱への移動だけで、完全に消す手順は入れられません。

kura は、エージェントそのものを閉じ込めるサンドボックスではありません。詳しくは [AI と安全](@/docs/ai-safety.ja.md)、[AI の計画を承認する](@/docs/ai-plans.ja.md) をお読みください。
"""

demo_label = "まずはファイラとして"
demo_title = "動くところを、そのまま。"
demo_lede = "作りものではありません。kura を疑似端末で動かし、画面を 1 マスずつ読み取って記録しました（site/tools/record.py）。画面の下に出るのは、そのとき打ったキーです。"
features_label = "できること"
features_title = "2 画面、Vim 風のキー、その場でプレビュー"
install_label_num = "インストール"
install_title = "バイナリひとつで、macOS・Linux・WSL2。"
install_label = "Cargo で入れる"
install_cargo_note = "Rust のツールチェーンで、ソースからビルドします。Windows ではネイティブに動かないため、WSL2 をお使いください。詳しくは [インストール](@/docs/install.ja.md)。"
install_plugin_label = "herdr のペインとして"
install_plugin_note = "kura 本体を入れてから、プラグインを入れます（herdr 0.9.5 以降）。エージェントの隣のペインで kura を開けるようになります。詳しくは [エージェント用ターミナルとの連携](@/docs/agents.ja.md) へ。"
install_bin_label = "ビルド済みバイナリ"
docs_title = "ドキュメント"
docs_lede = "はじめかた、すべてのキー、プレビュー、エージェント用ターミナルとの連携、WSL2、困ったときの対処。"
docs_cta = "ドキュメントを読む"
adventure_lede = "Vim 風のキーは、遊びながら覚えられます。左右の棚が鏡合わせになった蔵を片付けるゲームです。忍びが見ています。"
adventure_cta = "kura adventure で遊ぶ"
install_md = '''
macOS（Apple Silicon・Intel）と Linux / WSL2（x86_64・aarch64）向けのビルド済みバイナリを [GitHub Releases](https://github.com/hanafsky/Kura/releases) に置いています。どれも SHA-256 のチェックサム付きです。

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

- **2 画面。** `h` / `l` で親フォルダと反対のペインを行き来します。`c` / `m`（`F5` / `F6`）は反対のペインへのコピーと移動、`y` / `p` はコピーと貼り付けです。
- **Vim 風のキー。** 回数付きの `j` / `k`（`4j`）、`gg` / `G`、`/` で検索、`V` で範囲選択。
- **バイナリひとつ。** Rust・ratatui・crossterm 製。macOS・Linux・WSL2 で動きます。
{% </feature> %}

{% <feature id="preview" name="preview.rs"> %}
`P` を押すと、反対側のペインがプレビューに変わり、カーソルを動かすたびに中身が切り替わります。

- **コード**はシンタックスハイライト付き。言語はファイル名やシバンから判定します。
- **Markdown** は整えて表示します（見出し・リスト・表・コードブロック）。`T`（ビューアでは `m`）で元のテキストに戻せます。
- **画像**は Kitty・Sixel・iTerm2 の画像プロトコルで表示（使えない端末ではハーフブロック）。
- **動画**はサムネイルと再生時間・コーデック・解像度（`ffmpeg` が必要）。
- **PDF と Office 文書**はページ送り付きで（poppler と、Office 文書には LibreOffice が必要）。

詳しくは [ビューアとプレビュー](@/docs/preview.ja.md)。
{% </feature> %}

{% <feature id="diff" name="diff/"> %}
`D` は左右のカーソル下のファイルの差分を出します。たとえば main のチェックアウトとエージェントの worktree にある同じファイルを比べられます。git リポジトリ内のファイルが 1 つだけなら、そのファイルの `HEAD` との差分を出します。

名前の前には git の状態が付きます。この 10 秒で変わったファイルは、kura が動かしたものもエージェントが書いたものも名前が目立ち、編集が入った瞬間がわかります。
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
