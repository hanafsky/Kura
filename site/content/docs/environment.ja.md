+++
title = "環境変数"
description = "kura が読む環境変数のすべて。KURA_*、エディタ、端末から判定するもの。"
weight = 6
+++

値は kura の起動時に読みます。特に書いていなければ、知らない値は既定の動作になります。

`KURA_*` の多くは [設定ファイル](@/docs/config.ja.md) にも書けます。環境変数が設定されていれば（空でなければ）、ファイルより環境変数が優先します。

## kura 自身の変数

| 変数 | 値 | 効果 |
| --- | --- | --- |
| `KURA_WATCH` | 未設定 · `poll` · `off`（`0`、`false`、`no`、`none` も可） | ペインが変更に気づく方法。OS のイベント、1 秒ごとの読み直し、監視なし（`R` で読み直す）。[ファイル監視](@/docs/shell.ja.md#huairujian-shi) を参照。 |
| `KURA_LANG` | `ja` · `en` · `auto` | 画面の言語。未設定か `auto` なら `[general] lang`、それも無ければ `LC_ALL` / `LC_MESSAGES` / `LANG`（`ja` で始まれば日本語）で決めます。[`lang`](@/docs/config.ja.md#general) を参照。 |
| `KURA_IMAGE_PROTOCOL` | `kitty` · `sixel` · `iterm2`（`iterm`） · `halfblocks`（`halfblock`、`none`） | プレビューの画像プロトコルを、判定せずに固定します。 |
| `KURA_CELL_SIZE` | ピクセル単位の `幅x高さ`（例 `12x32`） | 画像のプレビューに使う文字のセルの大きさ。端末が教えてくれないとき（最初のリサイズ前の herdr のプラグインのペインなど）に指定します。それ以外の herdr の中では、まず外して試してください（[くっきり表示](@/docs/preview.ja.md#sharper) を参照）。 |
| `KURA_OPENER` | コマンド（例: `code -r`） | `o` で使うプログラム。空白で区切り、`<program> <args...> <path>` の形で実行します。 |
| `KURA_CLIPBOARD` | `auto`（既定） · `osc52` · `native` | `Y` のコピー方法。OSC 52 とネイティブのツールの両方（`auto`。ssh 越しでは OSC 52 だけ）、OSC 52 だけ、ネイティブのツールだけ。`native` なら ssh 越しでも `C` が手元のツールを使う。 |
| `KURA_AT_PATH` | `absolute`（`abs`） | `Y` で、kura を起動したフォルダからの相対パスではなく絶対パスを書きます。 |
| `KURA_SEND_CONFIRM` | `always` | herdr・tmux・Rex の中で、エージェントが 1 つでも `Y` で送り先を尋ねます。 |
| `KURA_MOUSE` | `on`（`true`・`1`・`yes`） · それ以外は無効 | `on` で kura がマウスを使います（クリック・ホイール・ペイン境界のドラッグ）。無効なら端末のドラッグで文字を選べます。未設定なら `[general] mouse`（既定は無効）。[マウス](@/docs/keys.ja.md#mouse)を参照。 |
| `KURA_ZOXIDE_ADD` | `true`（`1`・`yes`・`on`） · `false` | 移動したローカルのフォルダを `zoxide add` に渡します。[`zoxide_add`](@/docs/config.ja.md#general) を参照。 |
| `KURA_MIGEMO` | `auto`（既定） · `kana` · `off` | `/`・`z`・`f` でローマ字で日本語の名前を探す。かなと、cmigemo があれば漢字も・かなだけ・使わない。[`[search]`](@/docs/config.ja.md#search) を参照。 |
| `KURA_MIGEMO_DICT` | ファイルのパス | cmigemo の辞書。[`migemo_dict`](@/docs/config.ja.md#search) を参照。 |
| `KURA_AGENT_LOG` | ファイルのパス | `A` が読む（フックが書く）、エージェントが編集したファイルのログ。既定は `$XDG_STATE_HOME/kura/agent-changes.log`、つまり `~/.local/state/kura/agent-changes.log`。 |
| `KURA_LOG` | `off`（`false`、`0`、`no` も可） | プライベートモード：あなたの操作を何もログに書きません（`kura --private` と同じ）。[`kura log`](@/docs/agents.ja.md#what-you-did-kura-log) を参照。 |
| `KURA_CONFIG` | ファイルのパス | `$XDG_CONFIG_HOME/kura/config.toml`（`~/.config/kura/config.toml`）の代わりに読む [設定ファイル](@/docs/config.ja.md)。 |
| `KURA_SOCKET` | ソケットのパス | `kura msg` の送り先（`--socket`・`--pane`・`--terminal` がないとき）。kura は自分が起動するプログラム（`e` で開くエディタなど）にこれを設定するので、それらは自分の kura に届きます。 |

## エディタ

| 変数 | 効果 |
| --- | --- |
| `VISUAL`、次に `EDITOR` | `e` で使うエディタ（既定は `vi`）。`KURA_OPENER` と同じく空白で区切ります（例: `EDITOR="code -w"`）。 |

## フォルダ

| 変数 | 効果 |
| --- | --- |
| `XDG_CONFIG_HOME` | [設定ファイル](@/docs/config.ja.md) を置くフォルダの基点（`$XDG_CONFIG_HOME/kura/config.toml`）。未設定なら `~/.config`。 |
| `XDG_STATE_HOME` | kura が状態を置くフォルダの基点。どれも `$XDG_STATE_HOME/kura/` に置きます：既定のエージェントのログ（`agent-changes.log`）、自分の操作のログ（`human-changes.log`。`kura log` が読む）、AI から頼まれた操作のログ（[`ai-actions.log`](@/docs/ai-safety.ja.md)）、お気に入り（`bookmarks`）、フォルダの履歴（`history`）。未設定なら `~/.local/state`。 |
| `HOME`（なければ `USERPROFILE`） | 既定のエージェントのログの場所に使います。`HOME` は `W` の一覧でパスを `~` に縮めるのにも使います。 |
| `XDG_RUNTIME_DIR` | `kura msg` のソケットの置き場所：`$XDG_RUNTIME_DIR/kura/kura-<pid>.sock`。未設定なら `<一時フォルダ>/kura-<uid>/kura-<pid>.sock`（一時フォルダは `$TMPDIR`、なければ `/tmp`）。 |

## 環境から判定するもの

自分で設定する必要はありません。kura が読んで動きを合わせます。

| 変数 | 読む目的 |
| --- | --- |
| `HERDR_ENV`、`HERDR_SOCKET_PATH` | herdr の中かどうか。`HERDR_ENV=1` でソケットがあれば、`Y` はエージェントのペインへ送り、`W` はエージェントを表示します。 |
| `HERDR_PANE_ID`、`HERDR_WORKSPACE_ID`、`HERDR_TAB_ID` | kura がいる herdr のペイン・ワークスペース・タブ（kura 自身のペインは送り先になりません）。 |
| `HC_TERMINAL_ID` | Herdr.app（herdr-core）の中かどうか。`W` は `hc ls` からエージェントを表示し、`Y` はクリップボードを使います。両方設定されていれば herdr を優先します。 |
| `TMUX`、`TMUX_PANE` | tmux の中かどうか（両方が要ります。`TMUX_PANE` は kura 自身のペインで、送り先になりません）。`Y` は kura のいる tmux のセッションのエージェントのペインへ送り、`W` はエージェントを表示します。herdr は tmux より優先します。Herdr.app も、kura の端末がその tmux のペインでない限り優先します（[エージェント用ターミナルとの連携](@/docs/agents.ja.md)）。 |
| `REX_BLOCK`、`REX_SERVER`、`REX_BIN_DIR` | Rex の中かどうか。`REX_BLOCK` は kura 自身のブロック（必須で、送り先になりません）、`REX_SERVER` は問い合わせるサーバー、`REX_BIN_DIR` は `rex` コマンドのあるフォルダ（絶対パス。なければ `PATH`）です。`Y` は kura のいる Rex のセッションのエージェントのブロックへ送り、`W` はエージェントを表示します。herdr・Herdr.app・tmux は Rex より優先します。`TERM_PROGRAM` がほかのターミナル（Rex のブロックから起動したもの）を指しているときは、Rex として扱いません。 |
| `SSH_CONNECTION`、`SSH_TTY`、`SSH_CLIENT` | ssh 越しでは、`Y`（`KURA_CLIPBOARD=auto` のとき）は OSC 52 だけを使い、`C` は断ります（`KURA_CLIPBOARD=native` なら使う）。 |
| `WSL_DISTRO_NAME` | WSL の判定（`/proc/sys/kernel/osrelease` も見ます）。`o` は `explorer.exe` を、`Y` は `clip.exe` を使います。 |
| `WEZTERM_EXECUTABLE`、`KONSOLE_VERSION` | WezTerm と Konsole では、画像に Kitty / Sixel ではなく iTerm2 のプロトコルを使います。 |
| `TERM`、`TERM_PROGRAM`、`LC_TERMINAL` | 画像のライブラリ（ratatui-image）が、tmux の検出と iTerm2 対応の推測に使います。 |
| `PATH` | `git`、`ffmpeg` / `ffprobe`、`pdftoppm` / `pdfinfo` / `mutool` / `soffice`、`hc`、`tmux`、`ps`、`rex`、クリップボードのツール、エディタを探す場所。 |

## herdr プラグイン

プラグインの起動スクリプト（`herdr/open.sh`）は、herdr が渡す `HERDR_BIN_PATH`、`HERDR_PLUGIN_CONTEXT_JSON`（フォーカスしているペインのフォルダ）、`HERDR_PLUGIN_CONFIG_DIR`（[opt-in のファイル](@/docs/agents.ja.md#worktree-wozuo-tutatokini-kura-wokai-ku)）を読みます。プラグインが開く kura のペインは herdr のサーバが起動するので、受け継ぐのはシェルではなく**サーバの**環境です。`KURA_WATCH` などは、herdr のサーバを起動する環境に設定してください。
