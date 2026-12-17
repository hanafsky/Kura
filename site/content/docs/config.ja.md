+++
title = "設定ファイル"
description = "config.toml：設定、起動時の表示、キー割り当て、外部コマンド。操作名の一覧つき。"
weight = 11
+++

kura は設定ファイルが無くても動きます。設定ファイルがあれば、今は環境変数で変えている設定、起動時のペインの表示、キー割り当てを変えられ、[外部コマンド](#external-commands)を登録できます。

## 置き場所

次のうち最初に見つかったものを読みます。

1. `KURA_CONFIG` で指定したファイル
2. `$XDG_CONFIG_HOME/kura/config.toml`
3. `~/.config/kura/config.toml`

ファイルは kura の起動時に読みます。書き換えたら、ファイル一覧で `Ctrl-r`（操作名 `reload_config`）を押して読み直すか、kura を起動し直してください。既定の場所にファイルが無いのは誤りではありません。`KURA_CONFIG` で指定したファイルが無いときは誤りとして知らせます。どのファイルを読むかは `kura config path` で出せます。

### 読み直し {#reading-it-again}

`Ctrl-r` で、再起動せずにファイルを読み直します。

- 誤りのあるファイルは**まったく使いません**。最初の誤りをステータスラインに出し、今の設定のままにします。直して（`kura config check` で全部の誤りを出せます）もう一度 `Ctrl-r` を押してください。
- キーと設定はすぐ変わります。`[startup]`・`[preview]`（`pane_zoom`・`video_player`・`html` の設定を除く）・`watch`・`input_source`・`mouse`・`history_persist`・`send_confirm`・`claude_ide` は起動時に読むので、kura の再起動が要ります。
- `[ai]` が変わる（`allow`・`deny` の項目の追加・削除、`claude_settings`）か、`[log] private` の項目が消える・`[log] human_changes` が有効になるか、外部コマンドが追加・変更される（`name` と `run`）か `opener`（`o` で起動するプログラム）・`video_player`（`w` で起動するプログラム）・`html_renderer`（HTML を描くプログラム）が変わるときは、先に変更点を出します。`y` で新しいファイルを使い、それ以外のキーでは今の設定のままです。ファイルを書き換えた AI が、自分の範囲を広げたりコマンドを気づかれずに足したりできないようにするためです。AI ガード（Claude Code の設定を含む）を読み直すのもこのときだけです。
- 読み直せるのはあなたのキーだけです。AI から届いた操作（`kura msg`）では読み直せません。

## 誤りの扱い

誤りがあっても kura は止まりません。そのまま起動し、誤りのある項目だけ既定値になります。最初の誤りを行番号付きでステータスラインに出します。例（英語の画面では `config.toml:12: keys.filer.c: unknown action "copy_everything" (+2 more)`）：

```
config.toml:12: keys.filer.c: 知らない操作 "copy_everything" (ほか 2 件)
```

`kura config check` は、kura を起動せずにファイルを検証し、すべての誤りを `ファイル:行: 項目: 理由` の形で 1 行ずつ出します。誤りがあれば終了コードは 1 です（スクリプト向けに `--json`、別のファイルは `kura config check other.toml`）。`kura config schema` はファイルの JSON Schema を出します。[AI に設定を書いてもらう](@/docs/ai-config.ja.md)も参照してください。

誤りになるのは、TOML の文法の誤り、知らないセクション・設定・モード・キー・操作名、型の違いや一覧に無い値、そのモードでは何もしない操作の割り当て、[外部コマンド](#external-commands)の知らない置き換え記号・閉じていない引用符・`[keys.filer]` や別のコマンドがもう使っているキーです。誤りのあるコマンドは登録しません。

## 例

```toml
[general]
opener = "code -r"
watch = "poll"
input_source = "off"

[preview]
image_protocol = "kitty"

[agent]
send_confirm = "always"

[ai]
allow = ["~/notes"]
deny = ["~/.ssh", "*.pem", ".env"]

[startup]
sort = "mtime"
reverse = true
hidden = false
columns = false
hide = ["*:Zone.Identifier", ".DS_Store"]

[keys.filer]
"Q" = "quit"          # ファイル一覧では Q で終了し……
"q" = "none"          # ……q では終了しない
"ctrl-n" = "move_down"
"F2" = "rename_start"

[keys.viewer]
"space" = "page_down"
```

## 設定

環境変数のある設定は、**環境変数が優先** します。環境変数が設定されていれば（空でなければ）、ファイルの値は使いません。[環境変数](@/docs/environment.ja.md) を参照。

### `[general]` {#general}

| 設定 | 値 | 環境変数 | 効果 |
| --- | --- | --- | --- |
| `opener` | コマンド（例 `"code -r"`） | `KURA_OPENER` | `o` で使うプログラム。空白で区切り、`<program> <args...> <path>` の形で実行します。 |
| `watch` | `"native"`（既定） · `"poll"` · `"off"` | `KURA_WATCH` | ペインが変更に気づく方法。OS のイベント、1 秒ごとの読み直し、監視なし（`R` で読み直す）。 |
| `free_space` | `true`（既定） · `false` | — | ペインの下の枠に、そのディスクの空き容量を出す（[サイズと更新日時の列](@/docs/basics.ja.md#size-and-date-columns)を参照）。`false` で出さなくなり、枠のためのディスクや ssh の接続先への問い合わせもしません。圧縮ファイルから取り出すときの容量の確認は、そのまま行います。`Ctrl-r` で変更が効きます。 |
| `history_persist` | `true`（既定） · `false` | — | ペインごとの[フォルダの履歴](@/docs/basics.ja.md#moving)（`H`・`Ctrl-o`）を、次の起動のために `$XDG_STATE_HOME/kura/history` に残す。`false` ではファイルを読みも書きもしません（すでにあるファイルはそのまま）。起動時に読みます。 |
| `input_source` | 入力ソースの ID、または `"off"` | — | macOS のみ。kura の起動時に選ぶ入力ソース（Vim 風のキーがすぐ効くように）。既定は `"com.apple.keylayout.ABC"`（英数）。`"off"` で切り替えません。 |
| `lang` | `"auto"`（既定） · `"en"` · `"ja"` | `KURA_LANG` | 画面の言語（ステータスライン、ダイアログ、一覧のタイトル、下端のキーの案内、キーの一覧 `?`）。`auto` は `LC_ALL`・`LC_MESSAGES`・`LANG` のうち最初に設定されているものが `ja` で始まれば日本語、それ以外は英語。キー名・ファイル名・OS のエラー・操作名・設定の項目名はそのまま、プログラムが読むもの（`kura msg`・`kura config check`・agent-guide）は英語のままです。`Ctrl-r` で変更が効きます。 |
| `wheel_rows` | `1` から `20` までの整数（既定 `1`） | — | マウスのホイール 1 回で一覧のカーソルが動く行数、テキストビューアと差分がスクロールする行数（[マウス](@/docs/keys.ja.md#mouse)を参照）。プレビューのファイル送り・ページ送りはこの値によらず 1 枚ずつです。`Ctrl-r` で変更が効きます。 |
| `zoxide_add` | `false`（既定） · `true` | `KURA_ZOXIDE_ADD` | 移動したローカルのフォルダを `zoxide add` に渡し、zoxide（と kura の `z`）に覚えさせます。自分で移動したときだけで、`kura msg` で頼まれた移動は渡しません。環境変数は `true` / `false`（`1` / `0` も可）。すぐ効き、`Ctrl-r` の後も同じです。 |
| `line_numbers` | `"relative"`（既定） · `"absolute"` · `"off"` | — | ファイル一覧の左の番号（[移動](@/docs/basics.ja.md#moving)を参照）。`relative`：カーソル行は自分の位置（1 から）、ほかの行はカーソルから何行離れているか（`j` / `k` の前に付ける数）。`absolute`：1 から数えた行の番号。`off`：番号なし。欄の幅は件数の桁数（最低 2 桁）。番号の分は名前が狭くなり、サイズと日時の列はずれません。狭いペインではその分だけ列が早く消えます。`Ctrl-r` で変更が効きます。 |
| `mouse` | `false`（既定） · `true` | `KURA_MOUSE` | マウスを使う：ペインや行のクリック、ダブルクリックで開く、ホイールでスクロール、ペインの境界のドラッグ、`P` のプレビュー・テキストビューア・差分の文字をなぞってコピー（[マウス](@/docs/keys.ja.md#mouse)・[文字を選んでコピーする](@/docs/keys.ja.md#select-text)を参照）。既定では使わず、端末のドラッグで文字を選べます。環境変数は `on` / `true` / `1` / `yes` で有効、それ以外は無効。起動時に読みます。 |

{{ <clip name="language" lang="ja" /> }}

### `[preview]`

| 設定 | 値 | 環境変数 | 効果 |
| --- | --- | --- | --- |
| `image_protocol` | `"auto"`（既定） · `"kitty"` · `"sixel"` · `"iterm2"` · `"halfblocks"` | `KURA_IMAGE_PROTOCOL` | プレビューの画像プロトコル。`auto` は判定します。 |
| `cell_size` | ピクセル単位の `"幅x高さ"`（例 `"12x32"`） | `KURA_CELL_SIZE` | 画像のプレビューに使う文字のセルの大きさ。端末が教えてくれないときに指定します。herdr などのマルチプレクサの中では、まず外して試してください。Kitty では画像が何セル分かを kura が端末に伝えるので、マルチプレクサが仮定するセルの大きさで画像が切れることはもうありません。マルチプレクサが知らせる値と違う `cell_size` は、画像を粗く（または重く）するだけです（[くっきり表示](@/docs/preview.ja.md#sharper) を参照）。 |
| `image_scale` | `"auto"`（既定） · `1`〜`4` | — | Kitty のプロトコルで、画像を、占めるセルのピクセル数のこの倍で作ります。端末がセルに合わせて縮めるので、セルが小さい（または 8x16 と仮定された）画面でくっきりします。`auto` は 8x16 のセルで 2、6x12 で 3、12x32 以上で 1。元の画像より多いピクセルにはしません。Sixel・iTerm2・ハーフブロックでは効きません。`Ctrl-r` で読み直すと、その後に作る画像から効きます（[くっきり表示](@/docs/preview.ja.md#sharper) を参照）。 |
| `remote_max_size` | 大きさ：`"64MiB"`（既定）、`"200MB"` など（単位は `B`・`KB`・`MB`・`GB`・`KiB`・`MiB`・`GiB`。`MB` は 1000²、`MiB` は 1024²）、またはバイト数の整数 | — | 画像・動画・文書のプレビューのために ssh の接続先から取ってくるファイルの上限（[ssh の接続先](@/docs/ssh.ja.md) を参照）。0 より大きい値にします。「無制限」の書き方はないので、大きな値を書いてください。 |
| `fullscreen` | `false`（既定） · `true` | — | 画像・動画・文書のプレビューを全画面で開く。kura の実行中は `f` で切り替えられ、次のプレビューは前回の状態で開きます（[全画面](@/docs/preview.ja.md#full-screen) を参照）。起動時に読みます。 |
| `pane_zoom` | `true`（既定） · `false` | — | herdr の中で、全画面のプレビューの間と動画の再生中（`w`）は kura のペインを拡大し、終わったら元に戻す（もともと拡大していたらそのまま）。Herdr.app・tmux・Rex・herdr の外では何もしません。`Ctrl-r` で反映します。古い名前の `herdr_zoom` は kura 2.0 で外しました。書いてあっても読まず、ステータスラインと `kura config check` が「`pane_zoom` を使う」と警告します。 |
| `video_player` | コマンド。例 `"mpv --vo=tct -- {path}"`。`run` と同じく単語のリストでもよい | — | `w` で動画を再生するコマンド（[動画の再生](@/docs/preview.ja.md#play) を参照）。指定しないと、端末に合った `--vo` と `--keep-open=yes` を付けた `mpv` で再生します。[外部コマンド](#external-commands) の `run` と同じように単語に分け、シェルは通しません。`{path}` が動画のパスになり、`{path}` だけの単語が無いときはパスを最後に足します。kura はほかに何も足さないので、`{path}` の前の `--` は自分で書いてください。`~` は展開せず、`/` を含むプログラムは kura を起動したフォルダからの相対パスです。`Ctrl-r` で反映します（先に変更点を出して確かめます）。 |
| `html` | `true`（既定） · `false` | — | HTML ファイルを、このマシンの Chrome・Chromium・Edge でネットに出ずに、スクリプトも動かして描いた画像で表示する（[HTML ファイル](@/docs/preview.ja.md#html) を参照）。`false` なら今まで通りテキストで表示し、スクリプトは動かしません。`Ctrl-r` で反映します。 |
| `html_size` | ピクセルの `"幅x高さ"`。それぞれ 100 から 8192 まで（既定 `"1920x1080"`） | — | HTML を描くウィンドウの大きさ。既定は 16:9 の画面です。`Ctrl-r` で、そのあと開くプレビューに反映します。 |
| `html_renderer` | コマンド。例 `"wkhtmltoimage --width {width} {path} {out}"`。`run` と同じく単語のリストでもよい | — | ブラウザの代わりにこのコマンドで HTML を描く。[外部コマンド](#external-commands) の `run` と同じように単語に分け、シェルは通しません。`{path}` がファイル、`{url}` がその `file://` の URL、`{out}` が書き出す PNG（必須）、`{width}` / `{height}` がページの大きさです。`{path}` も `{url}` も無いときはパスを最後に足します。ページより縦に長い画像はページに分けます。このコマンドについては kura はネットを止めません。`Ctrl-r` で反映します（先に変更点を出して確かめます）。 |

### `[agent]` {#agent}

| 設定 | 値 | 環境変数 | 効果 |
| --- | --- | --- | --- |
| `clipboard` | `"auto"`（既定） · `"osc52"` · `"native"` | `KURA_CLIPBOARD` | `Y` のコピー方法。OSC 52 とネイティブのツールの両方（ssh 越しでは OSC 52 だけ）、OSC 52 だけ、ネイティブのツールだけ。`native` なら ssh 越しでも `C` が手元のツールを使う。 |
| `at_path` | `"relative"`（既定） · `"absolute"` | `KURA_AT_PATH` | `Y` で書くパス。kura を起動したフォルダからの相対パスか、絶対パスか。 |
| `send_confirm` | `"auto"`（既定） · `"always"` | `KURA_SEND_CONFIRM` | herdr・tmux・Rex の中で `always` にすると、エージェントが 1 つでも `Y` で送り先を尋ねます。[`/ide`](@/docs/agents.ja.md#claude-ide) で Claude Code が接続しているときも、`Y` は送る前に尋ねます。 |
| `log` | パス（`~/` はホームフォルダ） | `KURA_AGENT_LOG` | `A` が読む、エージェントが編集したファイルのログ。ログを書くフックはこのファイルを読まないので、フックにも同じパスを渡してください（[エージェント](@/docs/agents.ja.md) を参照）。 |
| `claude_ide` | `false`（既定） · `true` | — | **実験的・非公式のプロトコル。** Claude Code が `/ide` で kura に接続できるようにし、接続している間は `Y` でマークしたエントリを `@` の参照として送ります。Claude Code の編集は kura に差分として出て、Yes / No は Claude Code で答えます。差分が出るのは Claude Code が編集の前に尋ねるときだけで、auto mode や accept edits では出ません（[Claude Code の `/ide`](@/docs/agents.ja.md#claude-ide) を参照）。起動時に読みます。 |
| `on_done` | `"notify"`（既定） · `"open_changes"` · `"off"` | — | herdr や Herdr.app のエージェントが作業を終えたとき、ペイン（と開いていれば `A` の一覧）を読み直し、ステータスラインで知らせます。`open_changes` はファイル一覧だけが出ているときに `A` の一覧も開きます。`off` は何もしません。すぐ効き、`Ctrl-r` の後も同じです。[エージェント](@/docs/agents.ja.md#when-an-agent-finishes) を参照。 |

### `[search]` {#search}

migemo：`/`（と `z`・`f` の一覧）で、ローマ字で日本語の名前も探せます。`kaigi` で `かいぎ.txt` や `カイギ.md` に当たり、[cmigemo](https://github.com/koron/cmigemo) が入っていれば（`brew install cmigemo`、`apt install cmigemo`）`会議資料.pptx` にも当たります。ヘボン式と訓令式のどちらでも打てます（`shi` / `si`、`chi` / `ti`、`tsu` / `tu`、`fu` / `hu`、`ji` / `zi`）。ん は `n` / `nn`（母音の前でも `n` 1 つで当たる。`konichiha` で こんにちは）、っ は子音を重ねて（`kekka`）、長音の ー は `-`・同じ母音・省略のどれでも（`ko-hi-`、`kouhii`、`kohi`）、最後の音は打ちかけでも（`kaig`）当たります。英数字だけの名前はこれまでどおりの検索です。

| 設定 | 値 | 環境変数 | 効果 |
| --- | --- | --- | --- |
| `migemo` | `"auto"`（既定） · `"kana"` · `"off"` | `KURA_MIGEMO` | `auto`：かなに加え、cmigemo と辞書が見つかれば漢字も（見つからなければ何も言わずにかなだけ）。`kana`：かなだけで、cmigemo は起動しない。`off`：これまでの検索だけ。 |
| `migemo_dict` | パス（`~/` はホームフォルダ） | `KURA_MIGEMO_DICT` | cmigemo の辞書（UTF-8 版）。未設定なら `/opt/homebrew` か `/usr/local` の下の `share/migemo/utf-8/migemo-dict`、または `/usr/share/cmigemo/utf-8/migemo-dict` を探します。指定したパスに無ければステータスラインに出します。 |

cmigemo は、日本語の名前があるフォルダで初めて検索したときに 1 つだけ起動して使い回します。変更はすぐ効き、`Ctrl-r` の後も同じです。

### `[ai]`

AI から届いた操作（`kura msg`）が触れてよい範囲です。[AI と安全](@/docs/ai-safety.ja.md)を参照してください。

| 設定 | 値 | 効果 |
| --- | --- | --- |
| `allow` | フォルダのリスト：絶対パス、`~/…`、起動フォルダからの相対パス、ssh の接続先は `"host:/path"`（パターンは不可） | 起動フォルダとその git worktree のほかに、AI が使ってよいフォルダ。 |
| `deny` | パターンのリスト（例：`["~/.ssh", "*.pem", ".env"]`）、ssh の接続先は `"host:/path"` | 許可するフォルダの中でも、AI が触れてはいけない場所。 |
| `claude_settings` | `true`（既定） · `false` | Claude Code の `permissions.deny` の `Read(...)` で禁止された場所も禁止にする。 |

### `[log]`

ファイルへの自分の操作を AI 向けに残す記録（`kura log`）です。[エージェント](@/docs/agents.ja.md#what-you-did-kura-log)を参照してください。

| 設定 | 値 | 効果 |
| --- | --- | --- |
| `human_changes` | `true`（既定） · `false` | kura でファイルにしたこと（コピー・移動・名前変更・新しいフォルダ・ゴミ箱・削除・取り消し・承認した計画）を記録する。 |
| `private` | 場所のリスト。`[ai] deny` と同じ書き方（`"~/Documents/人事"`、`"*.key"`、`"host:/path"`） | 記録に書かない場所。`[ai] deny`、Claude Code の `Read(...)`、`~/.ssh`・`~/.gnupg`・`~/.aws`・`~/.config/gh` などに加えて。 |
| `keep_days` | 0 より大きい整数（既定 `7`） | これより古い行は捨てる。 |
| `keep_lines` | 0 より大きい整数（既定 `10000`） | 残す行の上限。 |

### `[startup]`

起動時の両ペインの表示です。起動した後はキー（`s`、`.`、`L`）でいつもどおり変えられます。

| 設定 | 値 | 効果 |
| --- | --- | --- |
| `sort` | `"name"` · `"ext"` · `"size"` · `"mtime"` · `"ctime"` | 並べ替えの順（ペインのタイトルに出る名前）。未設定なら名前のバイト順。 |
| `reverse` | `true` · `false`（既定） | 並べ替えを逆順にする。 |
| `dirs_first` | `true`（既定） · `false` | フォルダをファイルより先に並べる。 |
| `hidden` | `true`（既定） · `false` | 隠しファイル（`.` で始まる名前）を表示する。`false` なら、`.` を 2 回押した後と同じく、隠しファイルと `hide` の名前を隠して始める。 |
| `hide` | 名前のパターンのリスト（既定 `["*:Zone.Identifier"]`） | 一覧に出さない名前。`.` で出せる（[フィルタ](@/docs/basics.ja.md#filters) を参照）。書き方は `+` のパターンと同じ：`*`、`?`、`[abc]`、`;` で区切って複数、末尾の `/` でフォルダ（`"__MACOSX/"`）。手元のフォルダ・ssh の接続先・圧縮ファイルの中のどのペインでも効く。`[]` なら何も隠さない。`Ctrl-r` で読み直す。 |
| `columns` | `true`（既定） · `false` | サイズと日時の列を表示する。 |
| `pane_ratio` | `10` から `90` までの整数（既定 `50`） | 左ペインの幅（画面の何パーセントか）。起動中は `{` / `}` / `_` と境界のドラッグで変えられる（保存はしない）。 |

## 外部コマンド {#external-commands}

`[[commands]]` で自分のコマンドを登録し、ファイル一覧のキーか、コマンドのメニュー（`:`）から実行できます。圧縮・変換などの処理は、手元のツールにペインのファイルを渡してこなします。

```toml
[[commands]]
name = "Zip the selection"
run = "zip -r archive.zip {files}"
key = "Z"
mode = "background"

[[commands]]
name = "Shrink the image into the other pane"
run = "magick {file} -resize 50% {other_dir}/{stem}-small.{ext}"
mode = "background"

[[commands]]
name = "Edit in Neovim"
run = "nvim {file}"
key = "O"

[[commands]]
name = "Diff with the other pane"
run = "nvim -d {file} {other_file}"
```

| 項目 | 値 | 効果 |
| --- | --- | --- |
| `name` | 文字列（必須） | メニュー（`:`）、キーのヘルプ（`?`）、ステータスラインに出す名前。 |
| `run` | 文字列か文字列の配列（必須） | 実行するプログラムと引数。下を参照。 |
| `key` | キー。`[keys.filer]` と同じ書き方（下の「キーの書き方」） | ファイル一覧でこのキーを押すと実行します。既定のキーは上書きします。`[keys.filer]` や別のコマンドがもう使っているキーは誤りです。 |
| `mode` | `"terminal"`（既定）・`"background"` | `terminal`：画面をコマンドに渡し、終わったら kura に戻ります（`wait` を参照）。`background`：入力なしで裏で実行し、その間も操作できます。終わるとステータスラインに結果（出力の最後の行、または終了コードとエラー出力の最後の行）を出します。出力は最後の 64 KB だけを残します。 |
| `wait` | `"on_error"`（既定）・`"always"`・`"never"` | `terminal` のとき、kura に戻る前に Enter を待つか。出力を読めるようにするためです。`on_error`：失敗したとき（終了コードが 0 でない、シグナルで終わった、起動できなかった）だけ待ちます。`never`：失敗してもステータスラインに出すだけです。 |
| `remote` | `"refuse"`（既定） | ssh の接続先のペインでは実行しません。 |
| `ai` | `false`（既定）・`true` | `true` にすると、AI が [`kura msg run <名前>`](@/docs/agents.ja.md#kura-msg) で実行できます。`mode = "background"` のときだけ書けます（`terminal` なら設定の誤り）。AI が画面を使うことはありません。AI から実行するときは `run` で使うパス（とその `KURA_*` 変数）だけを渡し、[AI ガード](@/docs/ai-safety.ja.md)で検査します。エージェントに起動させてよいコマンドにだけ付けてください。 |

### 引数と置き換え記号

`run` は **シェルに渡しません**。文字列は空白で区切って引数にします。`'...'` の中はそのまま、`"..."` の中は空白を含められ（`\"` は `"`）、`\` は次の 1 文字をそのまま残します。配列なら要素がそのまま 1 つずつの引数になります。`$`、`*`、`|`、`;`、`>` はただの文字です。

置き換え記号は引数ごとに置き換えるので、空白や引用符や `$` の入ったファイル名でも 1 つの引数のままです。

| 記号 | 置き換わるもの |
| --- | --- |
| `{file}` | カーソルのエントリ（絶対パス） |
| `{files}` | 印を付けたエントリ全部（無ければカーソルのエントリ）。1 つずつ別の引数になります。引数の一部には書けません。 |
| `{dir}` | 今のペインのフォルダ |
| `{other_dir}` | 反対のペインのフォルダ |
| `{other_file}` | 反対のペインのカーソルのエントリ |
| `{name}` | カーソルのエントリの名前（`photo.jpg`） |
| `{stem}` | 名前から拡張子を除いたもの（`photo`） |
| `{ext}` | 拡張子。ドットは付けません（`jpg`。無ければ空） |

`{{` と `}}` は波括弧そのものです。知らない記号は誤りです。記号に当てはまるものが無いとき（空のフォルダ、反対のペインが ssh の接続先）は実行せず、ステータスラインに理由を出します。

同じパスを環境変数でも渡します：`KURA_FILE`、`KURA_FILES`（1 行に 1 つ）、`KURA_DIR`、`KURA_OTHER_DIR`、`KURA_OTHER_FILE`。シェルが要るときは、シェルを実行してそこで読みます。

```toml
[[commands]]
name = "Make it executable"
run = ["sh", "-c", 'chmod +x "$KURA_FILE" && ls -l "$KURA_FILE"']
mode = "background"
```

コマンドは今のペインのフォルダで実行します。終わったら両方のペインを読み直し、終了コードが 0 でなければエラーとして出します。実行できるのはローカルのディスクだけです。ssh の接続先のペインでは断ります。反対のペインが接続先のときに `{other_dir}` か `{other_file}` を使うコマンドも断ります。

### コマンドのメニュー

`:` で、設定ファイルのコマンドを今のペインに一覧で出します。その後に kura 自身のコマンド（名前・パスをコピー、`t`。[名前とパスのコピー](@/docs/keys.ja.md#copy-names)）が続きます。コマンドがないときは、足し方を薄い色の 1 行で出します。`j` / `k` で動き、`Enter` で実行、`:`・`q`・`Esc` で閉じます。このキーはモード `commands` で変えられます。

裏で動いているコマンドがあるときに終了（`q`）しようとすると、`N 個のコマンドが実行中。それでも終了? (y/n)`（英語の画面では `N command(s) still running. Quit anyway? (y/n)`）と確かめます。`y` で終了します（コマンドは止めずに残します）。それ以外のキーで中止します。

コマンドを実行するのは、あなたのキーとメニューだけです。AI からの依頼（`kura msg`）で実行できるのは、`ai = true` を付けたコマンドだけです（`kura msg run <名前>`。上の項目 `ai` を参照）。

## キー

`[keys.<モード>]` で、そのモードのキーを変えます。1 行ごとに、キーを[操作](#actions)に割り当てるか、`"none"` で割り当てを外します。書いていないキーは既定のままです（[キー操作の一覧](@/docs/keys.ja.md)）。

```toml
[keys.filer]
"c" = "copy_to_other"
"x" = "none"
```

`?` で、今のモードで効くキーを、設定ファイルの変更を反映して一覧で出します。

### モード

| モード | 場面 |
| --- | --- |
| `filer` | ファイル一覧（`P` のプレビューを出している時も） |
| `visual` | 範囲選択（`V`） |
| `viewer` | テキストビューア |
| `diff` | 差分ビューア（`D`） |
| `preview` | 画像・動画・文書の全画面のプレビュー（`Enter`） |
| `changes` | エージェントが変更したファイル（`A`） |
| `my_changes` | 自分がファイルにしたこと（`A` の一覧で `Tab`） |
| `worktrees` | worktree の一覧（`W`） |
| `hosts` | ssh の接続先の一覧（`S`） |
| `history` | フォルダの履歴（`H`） |
| `bookmarks` | お気に入りの一覧（`B`） |
| `commands` | 外部コマンドのメニュー（`:`） |
| `sort` | 並べ替えのメニュー（`s`） |
| `compare` | 比較のメニュー（`=`） |

ダイアログ（削除の確認・同名の衝突・送り先の選択）、文字の入力中（検索・リネーム・フォルダ作成・zoxide の一覧 `z`・`f` の一覧）、キーのヘルプ自身のキーは変えられません。

### キーの書き方

| キー | 書き方 |
| --- | --- |
| 1 文字 | `"a"`、`"A"`、`"<"`、`"?"`、`"5"`（大文字と小文字は区別。`"A"` は Shift-a） |
| Ctrl + キー | `"ctrl-o"`、`"ctrl-d"` |
| ファンクションキー | `"F1"` 〜 `"F12"` |
| 名前のあるキー | `"enter"`、`"esc"`、`"tab"`、`"backtab"`、`"backspace"`、`"space"`、`"up"`、`"down"`、`"left"`、`"right"`、`"home"`、`"end"`、`"pageup"`、`"pagedown"`、`"insert"`、`"delete"` |

名前の大文字と小文字は区別しません（`"Enter"`、`"CTRL-O"`）。端末は `Ctrl-i` を `Tab` として送るので、`"tab"` に割り当ててください。

### 変えたキーの効き方

- ファイルに書いたキーは、そのモードの既定より優先します。`q`、`G`、`gg` の `g`、回数の数字よりも優先します。`"g"` を別の操作に割り当てるとそのモードでは `gg` が効かなくなり、`"5"` を割り当てるとそのモードでは `5` は回数になりません。
- 回数をとる操作（`move_down`、`page_down`、`history_back` など）に割り当てたキーには、回数が掛かります。`"J" = "move_down"` なら `3J` で 3 行動きます。
- モードごとに独立です。`[keys.filer]` で `x` を変えても、ビューアの `x` は変わりません。`[keys.filer]` に `"q" = "none"` と書いても、`visual` と `sort` では `q` で終了します。
- 自分の Ctrl の割り当てが無いキーは、Ctrl を押しても Ctrl 無しのキーとして働きます（設定が無いときと同じ）。そのためキーの変更にも従います。`"x" = "none"` なら `Ctrl-x` も何もしません。
- 割り当てられるのは、そのモードで何かをする操作だけです（下の表）。`[keys.viewer]` に `paste` を書くと誤りになります。
- 一覧やプレビューの下端に出るキーの案内も、キーのヘルプ（`?`）と同じく変更に従います。割り当てを外した操作は案内から消え、別のキーに移した操作はそのキーで出ます。

### 操作の名前 {#actions}

| 操作 | 動作 | モード |
| --- | --- | --- |
| `quit` | kura を終了 | すべて |
| `move_down` | 下へ | すべて |
| `move_up` | 上へ | すべて |
| `page_down` | 1 画面下へ | filer, viewer, diff, preview, changes, my_changes |
| `page_up` | 1 画面上へ | filer, viewer, diff, preview, changes, my_changes |
| `half_page_down` | 半画面下へ | viewer, diff |
| `half_page_up` | 半画面上へ | viewer, diff |
| `go_top` | 先頭へ | visual, sort 以外 |
| `go_bottom` | 末尾へ | visual, sort 以外 |
| `move_left` | 左ペイン／親フォルダ | filer |
| `move_right` | 右ペイン／親フォルダ | filer |
| `open` | 開く（コマンドのメニューでは実行、比較のメニューでは比べる） | filer, changes, my_changes, worktrees, hosts, history, bookmarks, commands, compare |
| `open_external` | 既定のアプリで開く | filer, preview |
| `open_editor` | エディタで開く | filer, changes |
| `play_video` | 動画を端末の中で mpv で再生（q で戻る） | filer, preview |
| `toggle_mark` | マーク／解除 | filer |
| `mark_pattern` | パターンでファイルに印を付ける（末尾に / でフォルダ） | filer |
| `unmark_pattern` | パターンでファイルの印を外す（末尾に / でフォルダ） | filer |
| `invert_marks` | 印を反転 | filer |
| `mask` | パターンに合う名前だけ表示 | filer |
| `compare_dirs` | 左右のフォルダを比べて違うものに印を付ける（`=`） | filer, compare |
| `compare_names` | 左右のフォルダを名前で比べる | compare |
| `compare_times` | 左右のフォルダを更新日時で比べる | compare |
| `compare_sizes` | 左右のフォルダを大きさで比べる | compare |
| `compare_contents` | 左右のフォルダを中身で比べる | compare |
| `visual_start` | 範囲選択を始める | filer |
| `yank` | kura のクリップボードにコピー | filer |
| `paste` | ここに貼り付け | filer |
| `copy_to_other` | 反対のペインへコピー | filer |
| `move_to_other` | 反対のペインへ移動 | filer |
| `sync_from_other` | 反対のペインのフォルダをここで開く | filer |
| `sync_to_other` | このフォルダを反対のペインで開く | filer |
| `copy_at_paths` | `@path` をエージェントへ送る／クリップボードへ | filer, changes |
| `copy_files` | ファイルとしてシステムのクリップボードへ | filer |
| `copy_names` | 名前やパスを文字としてコピー（メニュー） | filer |
| `delete` | ゴミ箱へ（確認あり） | filer |
| `delete_permanent` | 完全に削除（確認あり） | filer |
| `rename_start` | 名前を変える | filer |
| `bulk_rename` | 印を付けた項目（無ければ全部）の名前をエディタで変える（確認あり） | filer |
| `search_start` | 検索 | filer |
| `search_next` | 次の一致 | filer |
| `search_prev` | 前の一致 | filer |
| `sort_menu` | 並べ替えのメニュー | filer |
| `toggle_git_filter` | git の変更だけ表示 | filer |
| `toggle_hidden` | 隠しファイルの表示／非表示 | filer |
| `toggle_ignored` | git が無視するファイルの表示／非表示 | filer |
| `toggle_columns` | サイズと日時の列 | filer |
| `count_sizes` | フォルダ（印があれば印の付いたフォルダ）の中身の合計を計算（`I`） | filer |
| `diff` | 差分 | filer |
| `toggle_text_preview` | 反対のペインにプレビュー（圧縮ファイルは中身の一覧） | filer |
| `toggle_markdown` | Markdown の整形表示／ソース、HTML の画像／テキスト | filer, viewer, preview |
| `refresh` | 読み直す | filer, changes, my_changes, worktrees |
| `toggle_agent_changes` | エージェントが変更したファイル | filer, changes, my_changes |
| `toggle_my_changes` | 自分がファイルにしたこと（AI 向けの記録） | changes, my_changes |
| `toggle_private` | プライベートモード：操作の記録を止める／戻す | my_changes |
| `toggle_worktrees` | git の worktree | filer, worktrees |
| `toggle_hosts` | ssh の接続先 | filer, hosts |
| `history_back` | フォルダの履歴を戻る | filer |
| `history_forward` | フォルダの履歴を進む | filer |
| `toggle_history` | フォルダの履歴 | filer, history |
| `toggle_bookmark` | このフォルダをお気に入りに登録／解除 | filer |
| `toggle_bookmarks` | お気に入り | filer, bookmarks |
| `remove_bookmark` | お気に入りから外す | bookmarks |
| `zoxide` | zoxide が覚えているフォルダ（`z`） | filer |
| `find` | このフォルダ以下のファイルを名前で探す（`f`） | filer |
| `make_dir_start` | 新しいフォルダ | filer |
| `undo` | 直前のファイル操作を取り消す（`u`） | filer |
| `command_menu` | [外部コマンド](#external-commands)のメニュー（`:`） | filer, commands |
| `reload_config` | [設定ファイルを読み直す](#reading-it-again)（`Ctrl-r`） | filer |
| `sort_confirm` | 選んだ順で並べ替え | sort |
| `sort_reverse` | 逆順にする | sort |
| `annotate` | 赤ペン: 画像に書き込んでエージェントに送る（`a`） | preview |
| `toggle_fullscreen` | プレビューを全画面／反対のペインで見る（`f`） | preview |
| `rotate_right` | 画像を右に 90° 回して見る。ファイルは変えない（`r`） | preview |
| `rotate_left` | 画像を左に 90° 回して見る。ファイルは変えない（`R`） | preview |
| `zoom_in` | 画像を拡大する。細かく作り直す（`+`） | preview |
| `zoom_out` | 画像を縮小する（`-`） | preview |
| `zoom_reset` | 画像の全体に戻す（`=`） | preview |
| `pan_left` | 拡大した表示を左へ動かす（`H`） | preview |
| `pan_down` | 拡大した表示を下へ動かす（`J`） | preview |
| `pan_up` | 拡大した表示を上へ動かす（`K`） | preview |
| `pan_right` | 拡大した表示を右へ動かす（`L`） | preview |
| `narrow_pane` | このペインを狭める（`{`） | filer, preview |
| `widen_pane` | このペインを広げる（`}`） | filer, preview |
| `equal_panes` | 左右のペインを同じ幅に戻す（`_`） | filer, preview |
| `cancel_task` | バックグラウンドの作業（フォルダの合計・コピー・移動・削除・ゴミ箱・比較）を止める（`Esc`） | filer |
| `back` | 閉じる／戻る | filer 以外 |
| `help` | キーのヘルプ（`?`） | すべて |

名前は [`src/command.rs`](https://github.com/hanafsky/Kura/blob/main/src/command.rs) のコマンドを snake_case にしたものです（`delete_permanent` は完全削除の `Delete`）。
