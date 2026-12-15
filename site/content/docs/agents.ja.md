+++
title = "エージェント用ターミナルとの連携"
description = "対応しているエージェント用ターミナル（herdr・Herdr.app・tmux・Rex。Orca と T3 Code は kura mcp で）、herdr プラグイン、Herdr.app と Rex のキー、Y（エージェントへ @path）、A（エージェントが変更したファイル）、W（worktree）、kura msg、kura mcp。"
weight = 7
+++

kura は Claude Code などのコーディングエージェントの隣で使うことを考えて作っています。動いているエージェント用ターミナル（ADE）やターミナルマルチプレクサを環境から判定し、使えるものを使います。

## 対応している ADE {#supported-ades}

| | herdr | Herdr.app / herdr-core | tmux | Rex | Orca / T3 Code | それ以外 |
| --- | --- | --- | --- | --- | --- | --- |
| 判定に使うもの | `HERDR_ENV=1` と `HERDR_SOCKET_PATH` | `HC_TERMINAL_ID` | `TMUX` と `TMUX_PANE` | `REX_BLOCK` | `TERM_PROGRAM=Orca` / `TERM_PROGRAM=t3code`（最初に見る） | — |
| kura が使うもの | herdr のソケット | `hc` コマンド | `tmux` コマンド | `rex` コマンド | — | — |
| [`Y`](#y-send-path-to-an-agent)：エージェントに `@path` を入力 | ○ | ×（クリップボード） | ○ | ○ | ×（クリップボード） | クリップボード |
| [エージェントが作業を終えたとき](#when-an-agent-finishes) | ○ | ○ | × | × | × | × |
| [`W`](#w-worktrees)：worktree ごとのエージェント | ○ | ○ | ○ | ○ | × | × |
| kura のペインの拡大（`[preview] pane_zoom`） | ○ | × | × | × | × | × |
| [`kura msg`](#kura-msg) の送り先 | 送った側と同じワークスペースの kura | 指定した kura | 最後に起動した kura | 最後に起動した kura | 最後に起動した kura | 最後に起動した kura |
| [`kura mcp`](#kura-mcp) が選ぶ kura | エージェントと同じワークスペース・タブの kura、なければ起動フォルダで | 起動フォルダで | 起動フォルダで | 起動フォルダで | 起動フォルダで。herdr のペインから起動した T3 Code は[設定](#orca-and-t3-code)を参照 | 起動フォルダで |

**Orca と T3 Code を最初に見ます。** この 2 つのターミナルは herdr・Herdr.app・tmux・Rex のペインではありませんが、そうしたペインから起動したアプリは `HERDR_*`・`HC_TERMINAL_ID`・`TMUX`・`REX_BLOCK` を自分のターミナルに引き継ぎます。そこで `TERM_PROGRAM` が `Orca` か `t3code` のときは、それらを kura 自身のものとして扱いません。`Y` はアプリの外のペインに入力せずクリップボードにコピーし、そのターミナルで動かした `kura msg` と `kura mcp` は herdr のワークスペースを探しません。T3 Code のエージェントはターミナルの外で動くので、その `kura mcp` には `TERM_PROGRAM=t3code` が見えません。herdr のペインから T3 Code を起動した場合は、その herdr のワークスペース・タブに kura が開いていれば、そちらを先に選びます。そのターミナルの中で自分で起動した tmux は `TERM_PROGRAM=tmux` を設定するので（tmux 3.2 以降）、tmux として扱います。防げない場合が 1 つあります。herdr のペインからアプリを起動し、**さらに**そのアプリのターミナルの中で tmux を使うと、kura には `TERM_PROGRAM=tmux` と herdr の変数が両方見えるので、herdr の中の tmux と同じく herdr として扱います。kura はこれらのアプリのエージェントに文字を入力できません。エージェントの側から [`kura mcp`](#orca-and-t3-code) で kura を使います。

それ以外で複数に当てはまるときは、**herdr、Herdr.app、tmux、Rex** の順で先のものを使います。Rex が最後なのは、いちばん外側のターミナルだからです。Rex のブロックの中で起動した herdr・Herdr.app・tmux は `REX_BLOCK` を受け継ぎますが、そちらを優先します。Rex のブロックから起動したほかのターミナル（エディタの内蔵ターミナルや別の ADE。Orca と T3 Code は上のとおり先に見分けます）も `REX_BLOCK` を受け継ぐので、`TERM_PROGRAM` が `rex` 以外に設定されているときは、Rex の中とはみなしません。ただし `TERM_PROGRAM` を書き換えないターミナル（Rex のブロックから起動した kitty や Alacritty など）は、この方法では見分けられず、kura は Rex のブロックの中にいるものとして動きます。`hc` のターミナルの中の herdr は herdr として、tmux のペインから起動した herdr や Herdr.app（`TMUX` を受け継ぎます）も herdr・Herdr.app として扱います。herdr の中の tmux も herdr として扱い、`Y` は tmux ではなく herdr のエージェントのペインへ送ります。例外として、**Herdr.app の中の tmux** は、kura の端末が `TMUX_PANE` の tmux のペインであるときに tmux として扱います（起動時に一度、そのペインの tty を tmux に尋ねて kura 自身のものと比べます）。そうでないときや tmux が答えないときは、上のとおり Herdr.app を優先します。Herdr.app はもともとエージェントに文字を入力できないので、`Y` は tmux のエージェントのペインに届くようになります。その代わり、エージェントの状態を追うこと（`on_done`）と、`W` での `hc ls` は使いません。

## herdr プラグイン

プラグインを入れると、[herdr](https://herdr.dev/) のペインとして、エージェントの隣に、フォーカスしているペインのフォルダで kura を開けます。

先に `kura` 本体を入れてください（[インストール](@/docs/install.ja.md)）。プラグインは kura をビルドせず、herdr の**サーバ**の `PATH` にある `kura` を起動します（kura のあるフォルダが入っていることを確かめてください。インストールスクリプトなら `~/.local/bin`、Cargo なら `~/.cargo/bin`。Homebrew のものはたいてい入っています）。 macOS では、先にターミナルで一度 `kura --version` を実行してください。ブラウザで落とした kura は Gatekeeper に止められ、プラグインのペインからだと、ペインがすぐ閉じるだけに見えます（インストールの macOS の注意を参照）。そのうえで、herdr 0.9.5 以降で：

```sh
herdr plugin install hanafsky/Kura
```

アクションは 2 つです。

| アクション | kura を開く場所 |
| --- | --- |
| `kura.open` | フォーカスしているペインの右に分割して |
| `kura.open-popup` | レイアウトの上にポップアップ（端末の 90%）で |

`~/.config/herdr/config.toml` でキーに割り当てます。herdr は既定で多くの prefix のキーを使っており（たとえば `prefix+h`・`j`・`k`・`l` はペインの移動）、他のプラグインも独自のキーを勧めています（herdr-file-viewer は `prefix+f`）。設定にある `[[keys.command]]` を先に確かめ、空いているキーを選んでください。herdr の既定で空いている `prefix+u` にするなら次のとおりです。

```toml
[[keys.command]]
key = "prefix+u"
type = "plugin_action"
command = "kura.open"
description = "open kura"

[[keys.command]]
key = "prefix+shift+u"
type = "plugin_action"
command = "kura.open-popup"
description = "open kura (popup)"
```

シェルから `herdr plugin action invoke kura.open` で実行することもできます。kura を終了する（`q`）とそのペインも閉じます。手元のチェックアウトを試すには、`install` の代わりに `herdr plugin link /path/to/Kura` を使います。何も開かないときは `herdr plugin log list --plugin kura` を見てください（サーバの `PATH` に `kura` がないときは、そのことを herdr の通知でも知らせます）。

ポップアップについて：

- ポップアップは `Esc` や herdr のプレフィックスも含めてすべてのキーを受け取るので、開いている間はペインを切り替えられません。`Esc` では閉じないので、`q` で kura を終了してください。
- ポップアップにはペイン ID（`HERDR_PANE_ID`）がなく、レイアウトにも含まれません。エージェントの隣に kura を置いておくなら分割を使ってください。
- 他の herdr のポップアップやモーダル（Settings、Copy mode）が開いている間は開きません。

### worktree を作ったときに kura を開く

herdr が worktree を作ったとき（`herdr worktree create` か、ソケットの `worktree.create`）にも kura を開けます。新しい worktree のペインの右に、その worktree で kura を分割して開き、フォーカスは動かしません。その worktree のワークスペースがフォーカスされていなくても開きます。イベントのフックはプラグインを入れた全員で動くので、**既定では無効**です。有効にするには、プラグインの設定フォルダに空のファイルを作ります。

```sh
touch "$(herdr plugin config-dir kura)/open-on-worktree-created"
```

ファイルを消せば無効に戻ります。再起動はいりません。

{{ <clip name="herdr" lang="ja" /> }}

## Herdr.app：キー 1 つで kura を開く {#herdr-app}

Herdr.app にはプラグインの仕組みがありません。代わりに `~/.config/herdr-app/keys.json` のキーに `terminal.open` コマンドを割り当てると、フォーカスしているペインの隣で kura を起動できます。今ある `global` の中に 1 行足してください。ファイルごと置き換えると、Herdr.app のほかのキーが消えます。

```json
  "global": {
    …今ある行…,
    "cmd-shift-k": {"command": "terminal.open", "args": {"argv": ["kura"], "place": "right"}}
  },
```

保存するとすぐに効きます。ファイルが壊れているときは、前の正しい版のまま動き、理由を `~/.config/herdr-app/keys.error` に書きます。引数がおかしい割り当ては、キーを押したときにエラーの通知が出ます。

- **起動フォルダ**：フォーカスしているペインの、今いるフォルダで起動します（そのシェルが起動したフォルダではなく、`cd` で移った先）。エージェントのペインにフォーカスがある状態でキーを押してください。決まったフォルダで開くなら、`args` に `"folder": "/Users/you/src/app"` を足します（フルパスで。ここでは `~` は展開されません）。
- **開く場所**：`"place": "right"` はフォーカスしているペインの右、`"down"` は下に分割し、`"tab"`（省略時）は新しいタブで開きます。レイアウトのブロック（mod のパネル）の中のターミナルにフォーカスがあるときは、右と下には開けません。
- **全画面で開く**：右に開いて、そのペインをすぐ拡大する（既定で `cmd-shift-enter` の `pane.zoom` と同じ）には、`sh` を通して起動し、先に Herdr.app の `herdr-app` コマンドで新しいペインを拡大します。`herdr-app` コマンドが herdr-core の `PATH` にある必要があります。

  ```json
  "cmd-shift-k": {"command": "terminal.open", "args": {"argv": ["sh", "-c", "herdr-app do pane.zoom >/dev/null 2>&1; exec kura"], "place": "right"}}
  ```

  kura を終了するとペインが閉じるので、拡大も終わります。
- **閉じ方**：kura を終了すると、そのペインも閉じます。
- **`kura` が見つからないとき**：Herdr.app は `argv` をシェルを通さずに、herdr-core の `PATH`（macOS ではログインシェルのもの）で起動します。kura のあるフォルダがそこに無いときは、`"argv": ["/Users/you/.local/bin/kura"]` のようにフルパスで書いてください。エイリアスやシェル関数は使えません。macOS では herdr プラグインと同じく、先にターミナルで一度 `kura --version` を実行しておいてください。

キーの選び方：

- 空いている `cmd-` のキーを選びます。先に自分の `keys.json` の `global` と `terminal` を見て、使われていないか確かめてください。既定では `cmd-d` が右への分割、`cmd-p` がピッカーで、`cmd-shift-k` は空いています。
- `ctrl-` と英字だけの組み合わせは避けます。これはターミナルの中のプログラムが使うキーです（シェル・Claude Code・kura の `ctrl-c`、`ctrl-r`、`ctrl-a`、`ctrl-e` など）。Mac では、多くのキーボード配列で `alt-`（Option）と英字が文字の入力になります。
- **`keys.json` は一度でも編集すると、あなたのファイルとして扱われます**。それ以降のバージョンで増えた既定のキーは、自動では足されません（手を付けていないファイルなら、アップデートのときに足されます）。リリースノートを見て、新しいキーは手で足してください。

こうして開いた kura には、[`kura mcp`](#kura-mcp) の頼みごとも届きます。Herdr.app には照らし合わせるワークスペースやタブがないので、エージェントの `show` や `ask_edit` は、起動フォルダがエージェントの作業フォルダを含む kura に届きます。エージェントのペインから開けば、その条件に合う kura になります。もっと上のフォルダ（ホームなど）で起動した kura も、その下のエージェントすべてに当てはまります。当てはまる kura が複数あるときは、最後に操作したものが選ばれます。

任意ですが、`~/.config/herdr-app/programs.json` で kura のペインの名前や見た目を決められます（`icon` は `~/.config/herdr-app` の中のパス。省くと無地のタイルのまま）。ファイルが既にあるときは、その `programs` に `kura` の項目を足してください。

```json
{ "programs": { "kura": { "name": "kura", "tile": "#b33a2a" } } }
```

kura はターミナルで動くプログラムなので、Herdr の mod にする必要はありません。`terminal.open` で足ります。

## Rex：キー 1 つで kura を開く {#rex}

Rex は `~/.config/rex/init.lua` を読みます（無ければ作ります）。そこで定義したアクションはキーに割り当てられるので、フォーカスしているブロックの隣で kura を開くキーを作れます。次を書き足して、`rex config reload` を実行してください。

```lua
-- Open kura beside the focused block, in that block's working directory.
local function open_kura(ctx, zoom)
  local p = rex.block.call("com.superlogical.terminal", "process", { block_id = ctx.block_id })
  local cwd = p and p.foreground and p.foreground.cwd
  local r, err = rex.session.new_split{
    anchor_id = ctx.block_id, direction = "horizontal", side = "after", focus = true,
    layout = rex.layout.block{
      flavor = "com.superlogical.terminal.shell",
      options = { command = { "kura" }, cwd = cwd },
    },
  }
  if err ~= nil then error(err, 0) end
  if zoom then rex.session.zoom_block{ block_id = r.block_ids[1], zoomed = true } end
end

rex.action{ name = "kura", title = "Open kura", run = function(ctx) open_kura(ctx, false) end }
rex.action{ name = "kura_zoom", title = "Open kura (full screen)", run = function(ctx) open_kura(ctx, true) end }

rex.bind("cmd+shift+f", "kura")
rex.bind("cmd+shift+g", "kura_zoom")
```

- **起動フォルダ**：フォーカスしているブロックで動いているプログラムの作業フォルダ（シェルなら `cd` で移った先）で起動します。エージェントのブロックにフォーカスがある状態でキーを押してください。
- **全画面で開く**：`kura_zoom` は同じように開いてから、そのブロックを拡大します。
- **閉じ方**：kura を終了すると、そのブロックも閉じます。
- **ほかの開き方**：コマンドパレットで「Open kura」を探しても、シェルで `rex do kura` を実行しても開けます。
- **キーの選び方**：Rex アプリの中で設定したショートカットは `init.lua` より優先されます。キーを押しても何も起きないときは、アプリに同じキーのショートカットがあります。別のキーにしてください。`init.lua` で割り当てたキーは `rex keymap` で見られます。
- **`kura` が見つからないとき**：Rex は `command` をログインシェルの環境で起動するので、kura がその `PATH` にある必要があります。無いときは `command` にフルパスを書いてください。

## `Y`：エージェントに @path を送る {#y-send-path-to-an-agent}

`Y` はカーソル下のエントリ、またはマークしたすべてのエントリを、Claude Code などのコーディングエージェントが読む `@path` の形で書きます（`@src/main.rs @"docs/my notes.md"`）。パスは kura を起動したフォルダからの相対パスで（その外にあるものは絶対パス）、空白で区切ります。空白を含むパスは `@"..."` と引用符で囲みます。`KURA_AT_PATH=absolute` で常に絶対パスにします。

**herdr の中**では、`Y` は herdr のソケット経由でエージェントのペインに入力します。末尾に空白を付け、Enter は押しません。送り先は kura と同じワークスペースにある、kura 自身以外のエージェントで、パスはそのエージェントの作業フォルダからの相対パスになります。

- エージェントが 1 つなら、すぐに送ります。
- 複数あるときは、ダイアログで選びます（`j` / `k`、`Enter` で送る、`Esc` / `q` で取り消し）。
- `KURA_SEND_CONFIRM=always` にすると、1 つのときもダイアログを出します。キー 1 つでエージェントの入力欄にパスが入ることがなくなるので、外部の LLM に渡したくないパスがあるときに役立ちます。
- エージェントのペインがなければ、クリップボードにコピーします。

**tmux の中**でも、`Y` は `tmux send-keys -l` で同じように動きます（そのまま入力し、Enter は押しません）。送り先は、kura のいる tmux のセッションのうち kura 自身以外のペインで、tmux の `pane_current_command` に出るプログラムがコーディングエージェント（`claude`・`codex`・`gemini`・`opencode`・`aider`・`amp`・`goose`・`crush`・`cursor-agent`・`qwen`・`copilot`）のものです。Claude Code の版によっては版番号（`2.0.14` など）が出ますが、それも Claude Code とみなします。`node`・`bun`・`deno`・`python` で動くエージェントは、ペインの前面のプロセスのコマンドライン（`ps`）から見つけます。kura と同じウィンドウのエージェントが先に並び、パスはエージェントのペインの今のフォルダからの相対パスになります。tmux への問い合わせは裏で行うので、tmux が遅くても画面は止まりません。

次のときは入力せず、代わりにクリップボードにコピーして、理由をステータスラインに出します。

- エージェントのウィンドウか kura のウィンドウで `synchronize-panes` が有効なとき：キーがほかのペインにも届き、kura 自身のペインでは kura のキーとして読まれてしまいます。
- エージェントのペインがモードの中（コピーモードなど）にあるとき：文字がそのモードのキーとして使われてしまいます（kura はモードを抜けさせません）。
- パスに制御文字（改行・エスケープ）があるとき：キーとして働いてしまいます。

ペインの状態は、エージェントを一覧にするときと、入力する直前の 2 回確かめます。インタープリタで動くエージェントは、`ps` が出すコマンドライン（引数を空白でつないだもの）から見つけます。空白を含むパスもできるだけ読み取りますが（`node /Users/me/My Tools/codex` は見つかります）、インタープリタ自身のパスに空白があると見つけられません。

**Rex の中**でも、`Y` は `rex` コマンドで同じように動きます（`rex send`。そのまま入力し、Enter は押しません）。送り先は、kura のいる Rex のセッションのうち kura 自身以外のターミナルのブロック（ペイン）で、上に挙げたコーディングエージェントが動いているものです。kura は各ブロックの前面のプロセスを Rex に尋ね（`rex block call -b BLOCK process`）、その名前・起動に使われたパス・最初の引数、`node` や `python` などではそれが動かしているスクリプトで見分けます。見るのは前面のプロセスだけです（入力した文字はそこに入るため）。エージェントがエディタ・ページャ・シェルなどを前面に出している間、そのブロックは送り先にならず、入力する直前にももう一度確かめます。kura と同じタブのエージェントが先に並び、パスはエージェントの作業フォルダからの相対パスになります。`rex` コマンドは `REX_BIN_DIR`（Rex が設定します。絶対パスのときだけ使います）のものを使い、なければ `PATH` から探します。問い合わせるのは `REX_SERVER` のサーバーだけで、サーバーを新しく起動することはありません。`Y` と `W` の問い合わせは裏で行います。エージェントを探すのは全体で 4 秒までで、尋ねるブロックは 64 個までです。`W` では、調べきれなかったブロックがあれば、その数をステータスラインに出します（`R` で読み直せます）。制御文字を含むパスは、tmux と同じく入力しません。Rex にはエージェントが作業を終えたことを kura に知らせる手段がないので、[`on_done`](#when-an-agent-finishes) は何もしません。

プレビューの赤ペン（`a`、[赤ペン](@/docs/preview.ja.md#red-pen) を参照）も、書き込んだ画像を同じ仕組みで送ります。文面は、印を付けた所を直す依頼と番号付きの指示です。

**それ以外**（Herdr.app も含む）では、`Y` はシステムのクリップボードにコピーします。書き込みは OSC 52 のエスケープシーケンスで行うので、tmux・herdr・ssh 越しでも届きます。端末が受け付けたかは kura から分からないため、`pbcopy`（macOS）、`wl-copy` / `xclip`（Linux）、`clip.exe`（WSL）にも書き込みます。ただし ssh 越し（`SSH_CONNECTION`・`SSH_TTY`・`SSH_CLIENT` のどれかがある）では OSC 52 だけを使います。tmux の中では `~/.tmux.conf` に `set -g set-clipboard on` を設定してください。この動きは `KURA_CLIPBOARD` で変えられます：`auto`（既定。上のとおり）、`osc52`（OSC 52 だけ）、`native`（OS のコマンドだけ）。

### Claude Code の `/ide`（実験的） {#claude-ide}

設定ファイルの [`[agent]`](@/docs/config.ja.md#agent) に `claude_ide = true` と書くと、kura は Claude Code が接続できる「IDE」にもなり、`Y` で直接送れるようになります。使うのは **Anthropic が文書化していない、Claude Code の IDE 用のプロトコル**です。[claudecode.nvim](https://github.com/coder/claudecode.nvim) と [yazi-claude-ide](https://github.com/FunnyQ/yazi-claude-ide) が調べた内容に従っていて、新しい Claude Code で予告なく変わることがあります。既定では無効です。

1. プロジェクトで kura を起動します。kura は `127.0.0.1` だけで待ち受け、乱数のトークンを書いた鍵ファイルを `~/.claude/ide/`（`$CLAUDE_CONFIG_DIR` があれば `$CLAUDE_CONFIG_DIR/ide/`）に置きます。トークンのない接続は断ります。鍵ファイルには、kura を起動したフォルダと起動時の両ペインのローカルのフォルダが載り、kura を終えると消えます。`/` とホームフォルダは載せません（その下のどこで起動した Claude Code にも一致してしまうため）。`/ide` は、これらのフォルダで動いている Claude Code に kura を示します。
2. 同じフォルダで（別のペインで）`claude` を起動して `/ide` と打ち、kura を選びます。Claude Code が接続したとき・切れたときはステータスラインに出ます。
3. これで `Y` は、マークしたエントリ（なければカーソル下のエントリ）を `@` の参照として Claude Code の入力欄に入れます。1 件ずつ、ファイルやフォルダ全体を指します。中身はプロンプトを送ったときに Claude Code が読みます。kura が送るのはパスだけで、中身は送りません。送った件数はステータスラインに出ます。一度に送れるのは 100 件までで、それより多くマークしているときは何も送りません。

- Claude Code が接続していない間は、`Y` は上のとおり（herdr・tmux・Rex のエージェントのペインかクリップボード）に動き、ステータスラインに Claude Code が未接続であることを添えます。
- 送るのは手元のファイルだけです。ssh の接続先や圧縮ファイルの中にいるペインでは `Y` は断ります。AI に禁じられたエントリ（`[ai] deny`、Claude Code の設定）は送らず、そのことをステータスラインに出します。
- カーソルを動かしても Claude Code には何も伝わりません。送るのは `Y` だけです。
- `send_confirm = "always"`（`KURA_SEND_CONFIRM=always`）にすると、`Y` は herdr・tmux・Rex のときと同じダイアログで、送り先を Claude Code として先に尋ねます。`Enter` で送り、`Esc` / `q` でやめます。Claude Code が複数つながっているときは、すべてに送ります。
- **Claude Code の編集は kura に差分として出ます。** kura が接続している間、Claude Code は端末に差分を出す代わりに「Opened changes in kura」と表示します（どの IDE でもそうなります）。kura はその変更を差分のビューアに出し（消える行は赤、増える行は緑）、**Yes / No は今までどおり Claude Code で答えます**。kura が代わりに承認や却下をすることはありません。Claude Code で答えると差分は閉じます。差分が自動で開くのはファイル一覧のときだけです。ダイアログやビューアを開いている間はステータスラインで知らせ、ファイル一覧に戻ったときに開きます（`q` / `Esc` で閉じる）。比べるのはメモリの上だけで、ディスクには何も書きません。
- **差分が kura に出るのは、Claude Code が編集の前に Yes / No を尋ねるときだけです。** auto mode や accept edits（`Shift+Tab`）では尋ねずに編集するので、kura にも差分は出ません。
- AI に禁じられたパスでも差分は出します。差分はあなたの画面に出るだけで、AI には何も返らないためです。
- kura が持っておく差分は 8 つまでで、それを超えるといちばん古いものを捨てます（答えた差分は Claude Code が閉じるので、残っているのは置き去りになったものです）。
- 1 MiB や 20,000 行を超えるファイル、ファイルでないもの、作りかけの差分がすでに 4 つあるとき（応答しないネットワークのマウント上のファイルなど）のように kura が差分を出せないときは、ステータスラインに赤で出します。**そのときは Claude Code にも差分は出ません**。変更に確信がなければ No を選んでください。
- 改行コードだけの変更（CRLF → LF など）は、差分の先頭にそう出します。5,000 行を超える差分は途中で切り、タイトルにそう出します。
- サーバーの問題（ポート・鍵ファイル）はステータスラインに一度だけ出し、この機能を止めます。kura はこの機能がないときと同じように動き続けます。

## エージェントが変更したファイル

`A` は、Claude Code のセッションが編集したファイルを、現在のペインに新しい順で一覧にします。kura だけではこれを知れないので、`PostToolUse` のフックが、エージェントが編集したファイル（`Edit`・`Write`・`NotebookEdit`）の絶対パスを 1 行ずつログに追記し、kura がそのログを読みます。

フックは `~/.claude/settings.json`（すべてのプロジェクト）か、プロジェクトの `.claude/settings.json` に足します。[`jq`](https://jqlang.org/)（`brew install jq`、`apt install jq`、Windows は `winget install jqlang.jq`）と POSIX シェルが必要です。

```json
{
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Edit|Write|NotebookEdit",
        "hooks": [
          {
            "type": "command",
            "command": "f=\"${KURA_AGENT_LOG:-${XDG_STATE_HOME:-$HOME/.local/state}/kura/agent-changes.log}\"; mkdir -p \"$(dirname \"$f\")\" && jq -r '.tool_input.file_path // .tool_input.notebook_path // empty' >> \"$f\""
          }
        ]
      }
    ]
  }
}
```

- ログは `$XDG_STATE_HOME/kura/agent-changes.log`、既定では `~/.local/state/kura/agent-changes.log` です。すべてのプロジェクトで 1 つのファイルで、プロジェクトの外に置くので未追跡のファイルとして出てきません。`KURA_AGENT_LOG` で別のファイルを使えます。フックと kura が同じ値を見ている必要があります。
- フックを入れたエージェントはすべて同じログに追記します。扱いを分けたいエージェント（社内の LLM だけで動かすものなど）があるときは、そのエージェントと一緒に使う kura に専用の `KURA_AGENT_LOG` を設定してください。そうしないと、そのエージェントが触ったパスが共有のログに残り、他の誰からも読めます。
- kura は、起動したフォルダの下にあるファイルだけを、1 つずつ一覧にします。読むのはログの末尾 1 MiB だけです。最初からやり直すにはファイルを消してください。
- 一覧を開いている間はログを監視するので（`KURA_WATCH=off` のときは `R`）、新しい編集は自動で出てきます。ファイル一覧と同じように、10 秒以内に変わったファイルと、kura の起動後に変わったファイルを強調します。
- もう存在しないファイルは一覧に残り、薄く `(削除済み)` と表示されます。その上で `Enter` を押すと、あったフォルダへ移ります。
- 記録されるのはファイルのツールでの編集だけです。エージェントが実行したシェルのコマンド（`mv`、`rm`、`sed -i`、フォーマッタなど）による変更は記録されません。

一覧では、`j` / `k` か `↓` / `↑`（`5j` のように回数も付けられる）、`gg` / `G` か `Home` / `End`、`PageDown` / `PageUp` で移動し、`Enter` でそのファイルへ移り（一覧は閉じる）、`e` でエディタで開き（Office 文書と PDF は既定のアプリで開く）、`Y` で `@path` としてコピー／送り、`R` でログを読み直し、`Tab` で自分の操作（[`kura log`](#what-you-did-kura-log)）に切り替え、`A`・`q`・`Esc` で閉じます。

### エージェントが作業を終えたとき {#when-an-agent-finishes}

herdr と Herdr.app の中では、kura はエージェントの状態を追い、作業中から入力待ちに変わった（`working` → `idle` / `done`）ことに気づきます。そのとき両方のペイン（ssh の接続先のペインはそのまま）と、開いていれば `A` の一覧を読み直し、ステータスラインに `<エージェント> が作業を終えた（A で変更を見る）` と出します。何をするかは `[agent] on_done` で選びます。

- `"notify"`（既定）：上のとおり。
- `"open_changes"`：`A` の一覧も開きます。ただしファイル一覧が出ているときだけで、入力欄・ダイアログ・ほかの一覧が開いているときは知らせるだけです。
- `"off"`：何もしません。

対象のエージェント：herdr では kura と同じワークスペースのもの（kura 自身のペインを除く）で、herdr の `events.subscribe` を使います。ワークスペースのない Herdr.app では、作業フォルダが kura を起動したフォルダか、その中にある端末で、`hc events` を使います。起動フォルダより上（ホームなど）にいる端末は対象にしません。接続が切れたとき（herdr の再起動など）は、間を置いて自動でつなぎ直します。それ以外（エージェントが終わったことを知る手段のない tmux と Rex を含む）では何もしません。

## 自分の操作：`kura log` {#what-you-did-kura-log}

`A` の逆向きです。**あなた**が kura でファイルにしたことを記録し、エージェントが「人間が動かしたのに古いパスのまま作業を続ける」ことを防ぎます。エージェントに読ませるには、たとえばプロジェクトの `CLAUDE.md` に書きます。

```markdown
作業を始める前と、使っているパスが見つからないときは `kura log --since 10m --under .` を見る。
ユーザーが kura で移動・名前変更・コピー・削除したファイルが分かる。
```

```sh
kura log                          # すべて、古い順
kura log --since 10m --under .    # この 10 分の、このフォルダのことだけ
kura log --since 2026-11-30T12:00:00Z --json   # 1 行に 1 つの JSON
```

- `--since` は `30s`、`10m`、`2h`、`3d` か UTC の時刻です。テキストの出力は 1 行に 1 件で、時刻（ローカル時刻）、操作、`元 -> 先`、どの kura がしたか（`herdr w1 t2 p3`、`hc t5`、`pid 123`）を出します。kura の中の一覧もローカル時刻で、ファイルと `--json` は UTC のままです。`--under DIR` は、元のパスか新しいパスが `DIR`（ssh の接続先は `host:/path`）の下にあるものだけを残します。ほかのプロジェクトの操作は出ません。`log` という名前のフォルダを開くときは `kura ./log` と書きます。
- 1 行の項目：`time`（UTC、ミリ秒まで）、`seq`（kura ごとの通し番号）、`op`（`copy`、`move`、`rename`、`bulk_rename`、`mkdir`、`trash`、`delete`、`undo`、`plan_move`、`plan_copy` など）、`from` / `to`（実パス。ssh の接続先では `host:/path`。新しいフォルダや削除では `null`）、`result`（`ok`・`failed`・`undone`）、`group`（1 回のキーで動いたファイルをまとめる ID）、`undoes`（取り消しのとき、取り消したグループ）、`by`（`user`、または AI が `kura msg` で頼んだものは `agent`）、`instance`（どの kura か：pid・起動時刻・起動フォルダ・herdr のワークスペース／タブ／ペインか hc の端末）。書くのはパスだけで、中身は書きません。
- kura の中では、`A` の一覧で `Tab` を押すと、起動フォルダの下の同じ変更が新しい順に出ます。`Enter` でそのファイルへ、`p` でプライベートモードの切り替え、`Tab` でエージェントの変更に戻ります。

### kura を複数開いているとき

すべての kura が 1 本のログ `$XDG_STATE_HOME/kura/human-changes.log`（既定は `~/.local/state/kura/human-changes.log`。フォルダは `0700`、ファイルは `0600`）に書きます。herdr のあるタブの kura で動かしたファイルも、別のタブのエージェントに伝わります。読む側は「どの kura か」ではなく「どの場所か」（`--under`）で絞ります。書くたびに「開く → ロック → 書く → 閉じる」とするので、行が混ざることはありません。古い行（`[log] keep_days`（既定 7）より古いもの、`[log] keep_lines`（既定 10000）を超えた分）を捨てる kura は、同じロックの中で新しいファイルに書いてから名前を変えて入れ替えるので、ほかの kura の行は失われません。行は時刻で並べ、同じ kura の中は `seq` で順番が決まります。取り消しは、その操作をした kura の中でだけできます。`[log] human_changes = false` で記録をやめます。

### 機密の場所とプライベートモード {#private-places-and-private-mode}

機密の場所のパスは、ファイルに一度も書きません（ハッシュでも書きません）。エージェントはログのファイルを直接読めるので、読むときに隠すのでは足りないからです。機密の場所とは、`[ai] deny`、Claude Code の `permissions.deny` の `Read(...)`（ユーザーの設定と、パスから上へたどって見つけたそのパスのプロジェクトの設定。どの kura で操作したかは問いません）、`[log] private`、それに `~/.ssh`・`~/.gnupg`・`~/.aws`・`~/.config/gh` などの鍵の置き場所です。パスは書かれたままと実パス（リンクと `..` を解いたもの）の両方で調べます。kura が読めない設定ファイルがあると、そのプロジェクト全体を機密として扱います。

| 操作 | 記録 |
| --- | --- |
| 機密の場所の中だけ | 記録しない |
| 機密の場所から外へ | `to` だけ。`from` は `"<private>"` |
| 外から機密の場所へ | `from` だけ。`to` は `"<private>"` |
| 機密のファイルを消す | 記録しない |

**プライベートモード**：`kura --private` か `KURA_LOG=off` で起動したとき、または機密のフォルダで起動したとき、その kura は何も記録せず、ステータスラインに `🔒 記録しない` と出します。一覧の `p` で、その kura の中だけ解除（と再開）ができます。解除しても機密の場所は書きません。起動した後で機密のフォルダへ移っても、プライベートモードにはなりません（上の表に従います）。

## `W`：worktree {#w-worktrees}

`W` は現在のペインのリポジトリの git worktree を一覧にします（`git worktree list --porcelain`）。各行にはブランチ（または `(detached …)`）とパス、さらに herdr・Herdr.app・tmux・Rex の中では、作業フォルダがその worktree にあるエージェントを出します（エージェントが多いときは、先頭の名前と残りの数。例: `claude +6`）。ペインが今いる worktree には `*` が付きます。

一覧はすぐに開きます。エージェントは裏で問い合わせ、答えが届いたらそれぞれの行に出ます（届くまでは、タイトルに `エージェントを調べている…` と出ます。英語の画面では `looking for agents…`）。`R` はもう一度問い合わせ、新しい答えが届くまでは、出ていたエージェントを残します。ターミナルに問い合わせられなかったときは、一覧はそのままで、理由をステータスラインに出します。

`j` / `k` か `↓` / `↑`（回数も付けられる）、`gg` / `G` で移動し、`Enter` でその worktree を現在のペインで開き（一覧は閉じる）、`R` で読み直し、`W`・`q`・`Esc` で閉じます。git リポジトリの外では、ステータスラインに `git のリポジトリではない`（英語の画面では `Not a git repository`）と出ます。

Herdr.app では `hc ls` がエージェントを**起動した**フォルダを返すので、起動後に移動したエージェントは、起動したフォルダの worktree に表示されます（そこが worktree でなければ表示されません）。

## `kura msg` {#kura-msg}

動いている kura は、他のプログラム（コーディングエージェント、スクリプト、エディタ）からのコマンドを受け付けます。

```sh
kura msg reveal src/main.rs        # アクティブなペインにファイルを表示し、カーソルを合わせる
kura msg cd ~/project              # アクティブなペインをそのフォルダへ移す
kura msg do move_down --count 3    # 操作を実行する（一覧は下）
kura msg do copy_to_other          # c: 印を付けたエントリを反対のペインへコピーする
kura msg run "Zip into the other pane"   # ai = true の [[commands]] を実行する
kura msg state                     # ペインの状態を JSON で出す
kura msg plan plan.json            # ファイル操作の計画を送り、承認してもらう（AI の計画を承認する、を参照）
kura msg list                      # 動いている kura を JSON で出す
```

相対パスは送る側の作業フォルダから解決します。

### 送り先の kura

送り先は次の順に決まります。

1. `--socket <PATH>` で指定したソケット
2. `--pane <PANE_ID>` で指定した herdr のペイン、または `--terminal <TERMINAL_ID>` で指定した Herdr.app のターミナルで動いている kura
3. `$KURA_SOCKET` — kura は自分が起動するプログラム（`e` で開くエディタなど）にこれを設定するので、それらは自分の kura に届きます
4. herdr の中（`HERDR_ENV=1`）から送ったときは、送る側と同じ herdr のワークスペースにいる kura。ほかの kura には送りません
5. Herdr.app の中（`HC_TERMINAL_ID`）から送ったときは、ワークスペースがないので送りません。kura を指定してください
6. どちらの外から送ったときは、最後に起動し、まだ動いている kura

同じワークスペースに kura が複数あるとき（`ambiguous`）や、そこに kura が無いとき・Herdr.app から送ったとき（`not_here`）は、どれにも送りません。`kura msg` は候補を `candidates` に並べて終了ステータス 2 で終わるので、`--pane` か `--terminal` で選んでください。`kura msg list` は動いている kura を、プロセス ID、herdr のペインとワークスペース、Herdr.app のターミナル、起動フォルダ（AI ガードが許すときだけ）とともに一覧します。これらは kura が起動時に記録します。

kura はそれぞれ `$XDG_RUNTIME_DIR/kura/kura-<pid>.sock`（`XDG_RUNTIME_DIR` がないか絶対パスでなければ `<一時フォルダ>/kura-<uid>/kura-<pid>.sock`）で待ち受け、終了するとソケットを消します。

### 操作・外部コマンド・状態

- `kura msg do <操作> [--count N]` は[キー割り当て](@/docs/config.ja.md)の操作を実行します。使えるのは下の表の操作だけです。削除・名前の変更・移動・貼り付け・終了・設定の読み直し・他のプログラムで開く操作など、それ以外は断ります（`"reason":"not_exposed"`）。
- `kura msg run <名前>` は[外部コマンド](@/docs/config.ja.md)を実行します。実行できるのは `[[commands]]` で `ai = true` としたものだけで、`mode = "background"` でなければなりません（画面を使いません）。渡すのは `run` の置き換え記号で使っているパスだけで、環境変数も同じものだけです（`{file}` を使うときだけ `KURA_FILE` など）。それらを、ほかの操作と同じく検査します。
- `kura msg state` はモード、アクティブなペイン、プレビューが開いているか、各ペインのフォルダ・カーソルのエントリ・印を付けたエントリを出します: `{"ok":true,"state":{"mode":"filer","active":"left","preview":false,"left":{"hidden":false,"dir":"/home/me/project","host":null,"archive":null,"cursor":"a.txt","marked":["a.txt"]},"right":{"hidden":true},"tasks":[],"finished_tasks":[]}}`。圧縮ファイルの中では、`archive` が圧縮ファイルで、`dir` はそれを通ったパスです（`/home/me/a.zip/docs`。ディスク上のフォルダではありません）。AI ガードが AI に見せない場所にあるペインは `"hidden": true` だけになり、AI に見せないエントリは省きます。`tasks` はバックグラウンドで実行中・待ちのコピー・移動・削除・比較です（`job` は `copy`・`move`・`delete`・`trash`・`compare` のどれか）（`{"id":3,"job":"copy","items":2,"state":"running","item":1,"name":"a.txt"}`。AI に見せない場所に触れるコピーでは名前を省きます）。
- `kura msg do copy_to_other` はバックグラウンドでコピーします。2 秒以内に終われば、答えは今までどおりその結果です（`message` に英語の結果の文）。終わらなければ `{"ok":true,"task":{"id":3,"state":"running"},...}` と答え、コピーは続きます。終わるまで `state` の `tasks` に出て、終わると `finished_tasks`（最近の 8 件）にどう終わったかが出ます（`{"id":3,"job":"copy","items":2,"result":"ok","done":2,"failed":0,"skipped":0}`。`result` は `ok`・`failed`・`cancelled` のどれか）。

`kura msg do` で使える操作:

| 操作 | 内容 |
| --- | --- |
| `move_down` `move_up` `page_down` `page_up` `half_page_down` `half_page_up` `go_top` `go_bottom` | カーソルの移動（`--count` で繰り返し） |
| `move_left` `move_right` | ペインの切り替え／親フォルダへ（`h` / `l`） |
| `sync_from_other` `sync_to_other` | 反対のペインのフォルダをこちらで開く／このフォルダを反対で開く（`<` / `>`） |
| `history_back` `history_forward` | フォルダの履歴を戻る／進む。ローカルのフォルダは裏で読むので、返事が `Moving in the background` のときは、ペインの行き先を `state`（`"opening"`）と AI のログで確かめる。その間、ほかのファイル一覧の操作は `busy` で断られる |
| `toggle_mark` `invert_marks` | 印を付ける／外す、印を反転（`*`） |
| `compare_names` `compare_times` `compare_sizes` | 左右のフォルダを名前・更新日時・大きさで比べ、違うものに印を付ける（`=`。両方のフォルダが許可されていること。件数には AI に見せないものを数えない。中身の比較はできない） |
| `toggle_text_preview` `toggle_markdown` | 反対のペインのプレビュー／Markdown の表示と原文の切り替え |
| `sort_menu` `sort_confirm` `sort_reverse` | 並べ替えメニュー |
| `toggle_git_filter` `toggle_hidden` `toggle_ignored` `toggle_columns` `refresh` | 表示の切り替え |
| `copy_to_other` | 反対のペインへコピー（`c`） |
| `back` | ビューやメニューを閉じる |

`kura agent-guide` も同じ一覧を出します（kura 自身から作ったもの）。

### 答え

- kura はコマンドを実行してから答えます。`do`・`run`・`state`・`list` は 1 行の JSON を出します: `{"ok":true}`（ステータスラインに何か出たときは `"message"` 付き）、または `{"ok":false,"error":"...","reason":"..."}`。`reveal` と `cd` は成功すると何も出さず、失敗すると理由を標準エラーに出します。
- `reason` は `outside`（AI が使ってよいフォルダの外）、`denied`（`[ai] deny` か Claude Code の `Read` ルール）、`not_exposed`、`prompt`（プロンプトやダイアログが開いている）、`viewer`（テキストビューアかギャラリーが開いている。そこでは `back` だけ使えます）、`unknown`（そのコマンドがない）、`ambiguous`、`broken`（kura が AI のルールを読めなかった）、`busy`、`error` のどれかです。
- 終了ステータス: 0 は実行した、1 は断られたか失敗した、2 は kura に届かなかった（`no_kura`、候補 `candidates` 付きの `ambiguous` と `not_here`、`unreachable`）。
- `reveal` と `cd` はビュー（テキストビューア、プレビュー、ソートメニュー、エージェントの変更の一覧）を先に閉じます。プロンプトやダイアログ（検索、リネーム、削除の確認）が開いている間は、`state` 以外のコマンドを断ります。あなたへの質問に AI が答えることはありません。
- `kura msg` は AI から届いた操作として扱います。触れてよいのは起動フォルダ、その worktree、`[ai] allow` の中だけで、`[ai] deny` や Claude Code の `Read(...)` の禁止に当たる場所には触れません。ペインが移る先のフォルダと、`copy_to_other` ではコピーするエントリ（中身も）とコピー先を、先に検査します。画面は同じターミナルのエージェントから読めるので、プレビューを開いている間は、プレビューに出るエントリも検査します（断ったときは、描く前にプレビューを閉じます）。依頼に答えたあとでカーソルが動くこともあります。git の状態が届いて `M` や `i` が一覧を絞り込んだときや、フォルダを読み直してエントリが消えていたときです。カーソルが AI の依頼の置いた場所にある間は、描くたびにその前に同じ検査をし、断ったことはステータスラインと AI のログに出します。そのペインのカーソルやフォルダを自分で動かしたら、そこから先は検査しません。すべての操作を AI のログに書きます。[AI と安全](@/docs/ai-safety.ja.md)を参照してください。
- 3 秒以内に受け取れないコマンド（`e` で開いたエディタの実行中など）は捨て、タイムアウトとして報告します。
- プロトコルは 1 行に 1 つの JSON オブジェクトで（`{"cmd":"reveal","path":"/abs/path"}`、`{"cmd":"do","action":"move_down","count":3}`、`{"cmd":"run","name":"..."}`、`{"cmd":"state"}`）、答えは上のとおり 1 行です。

## `kura mcp`：エージェントから頼まれる {#kura-mcp}

`kura mcp` は [MCP](https://modelcontextprotocol.io/) のサーバー（stdio）です。コーディングエージェントはこれを通して、動いている kura の前にいる**あなた**に頼みごとをします。作ったものを見てもらう、エージェントが見てはいけない秘密を記入してもらう、赤ペンの書き込みを受け取る、などです。ファイルを書き換える道具は持ちません（エージェントは自分の道具を持っています）。どの要求も `kura msg` と同じく AI ガードを通ります。

| 道具 | 内容 |
| --- | --- |
| `show(path, page?, fullscreen?)` | ファイルにカーソルを合わせてプレビューします。画像・動画・文書はプレビューで（PDF は `page` を 1 から指定、`fullscreen` は `f` と同じ全画面。そのプレビューだけに効き、閉じると元の設定に戻る）、それ以外はペインのプレビューで見せます。フォルダは表示するだけです。AI が使えるフォルダの外や、AI に禁じられた場所は断ります。 |
| `ask_edit(path, message?, timeout_seconds?)` | ファイルをエディタで記入してもらいます（下を参照）。返すのは `saved`・`cancelled`・`timeout` だけです。 |
| `get_annotations()` | 前回の取得以降に赤ペン（プレビューで `a`、`s` で保存）で保存した依頼。書き込んだ画像（添付）、番号つきのコメント、元のファイルとページを返します。読むと取り出され、次は返しません。AI に禁じられたファイルや、`[ai] allow` に無い ssh の接続先のファイルについてのものは返さず、`withheld` に数だけ出します。 |
| `get_selection()` | 両ペインのフォルダ、カーソルのエントリ、印を付けたエントリ。`kura msg state` と同じです。 |
| `human_changes(since?, under?)` | あなたが kura でファイルに行った操作。`kura log --json` と同じ内容です。kura が動いていなくても使えます。 |

### `ask_edit`

kura が **「AI が &lt;path&gt; の記入を頼んでいます」** とエージェントのメッセージを出します。`y` で `$VISUAL` / `$EDITOR` / `vi` でファイルを開き（`e` と同じく kura のターミナルで）、ほかのキーで断ります。エディタを閉じると、エージェントには `saved`（ファイルが変わった）か `cancelled`（断った・変えなかった・エディタが失敗した）だけを伝えます。ファイルの中身や差分は伝えません。`.env` のような AI に禁じられたファイルも頼めます（そのための道具です）。そのときも返すのは同じ一語だけです。パスは AI が使えるフォルダの中でなければなりません。まだ無いファイルなら、エディタが作ります。エディタを開く直前にもう一度検査します（その間に別の場所へのリンクに差し替えられていたら、エディタを開かず `cancelled` を返します）。

`timeout_seconds`（既定 600）は、あなたが `y` か `n` を押すまで kura が待つ秒数です。過ぎるとダイアログを閉じ、エージェントには `timeout` を返します。エディタを開いた後は、閉じるまで待ちます。プロンプトやダイアログが開いている間は質問を待たせ（ステータスラインで知らせます）、閉じたときに出します。質問は一度に一つです。

### 届け先の kura

道具を呼ぶたびに kura を選び直します。

1. エージェントを kura のシェルから起動したときは `$KURA_SOCKET`
2. なければ、エージェントと同じ herdr のワークスペース・タブにある kura
3. なければ、起動フォルダがエージェントの作業フォルダを含む kura
4. 候補が複数あるときは、最後に操作した（キーを押した・クリックした）kura

プライベートモード（`🔒 private`）の kura は選ばず、これらの要求も断ります。kura が見つからないときは「kura が開いていない」と返すので、エージェントはあなたに kura の起動を頼めます。各 kura が自分について答える内容（`herdr_tab`、`private`、`last_input_ms` など）は `kura msg list` で見られます。

### 登録のしかた

Claude Code（自分の、このプロジェクトに登録。すべてのプロジェクトなら `--scope user`）:

```sh
claude mcp add kura -- kura mcp
claude mcp add --scope user kura -- kura mcp
```

Codex（`codex mcp add kura -- kura mcp`、または `~/.codex/config.toml` に）:

```toml
[mcp_servers.kura]
command = "kura"
args = ["mcp"]
```

エージェントから申し出てもらうには、プロジェクトの `CLAUDE.md`（または `AGENTS.md`）に次のように書きます。

```markdown
## kura
- 私に見せるためのファイル（PDF・画像・ページ）ができたら、kura で確認するか私に聞く。
  はいと言われたら kura の `show` を呼ぶ（PDF や画像は `fullscreen: true`）。
- 私が赤ペンで書き込んだと言ったら、`get_annotations` で読んで直す。
- 秘密をチャットに貼らせない。`ask_edit`（たとえば `.env`）で記入してもらい、
  `saved` が返ったら先へ進む。
- 私が動かしたかもしれないファイルを扱う前に `human_changes`（since: "1h"）を読む。
```

### Orca と T3 Code {#orca-and-t3-code}

[Orca](https://github.com/stablyai/orca) と [T3 Code](https://github.com/pingdotgg/t3code) では、kura をアプリのターミナルで動かし、エージェントは `kura mcp` を通して kura を使います。`Y` はクリップボードにコピーするので、エージェントの入力欄に貼ってください。以下の手順は、2 つのプロジェクトの文書（2026 年 12 月時点）に沿って書いたものです。**動いている Orca・T3 Code では確かめていません**。お使いの版と合わないときは、上の登録（エージェント自身の設定に書く方法）を使ってください。

**Orca**

- **Settings → MCP servers → Custom server** に、コマンド `kura mcp`（または `claude mcp add kura -- kura mcp` の行）を貼って登録します。Orca は新しく始めるエージェントのセッションに渡します。すでに動いているターミナルのエージェントは、起動したときのサーバーのままです。
- kura では **Advanced → Share one process across agents** を切ったままにします。入れると、サーバーがワークスペースのフォルダで動かなくなります。`kura mcp` はエージェントの作業フォルダで kura を探すので、見つけられません。
- エージェント自身の設定（上のとおり）やリポジトリの `.mcp.json` に登録済みのサーバーは、そのまま使われます。
- Orca はワークスペースごとに git worktree を作ります（既定では `~/orca/workspaces` の下）。kura はそのワークスペースのターミナルで開き、起動フォルダがエージェントの作業フォルダを含むようにしてください。[`W`](#w-worktrees) には、ほかの worktree と同じように並びます。

**T3 Code**

- T3 Code はエージェント自身の設定（`~/.claude`、`~/.codex`）の MCP サーバーを読むので、上の登録だけで使えます。T3 Code の **Settings → Tools** から足すこともできます。
- `CLAUDE_CONFIG_DIR` を別にした Claude のインスタンスは `~/.claude` を読みません。Settings → Tools か、そのフォルダの側に kura を登録してください。
- worktree で作業するスレッドは、プロジェクトのフォルダではなく、その worktree（既定では `~/.t3/worktrees` の下）で動きます。kura はその worktree で開いてください。そうしないと、エージェントの `show` や `ask_edit` は kura を見つけられません。T3 Code のソースを読むかぎり、そのスレッドのターミナルは worktree で始まるので、そこで kura を開けば足ります。
- `Y` が書き込むのは、kura が動いているマシンのクリップボードです。別の端末のブラウザやスマートフォンから T3 Code を使うときに手元へ届くかは、確かめていません。
