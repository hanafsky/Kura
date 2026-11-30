+++
title = "エージェント用ターミナルとの連携"
description = "herdr プラグイン、Y（エージェントへ @path）、A（エージェントが変更したファイル）、W（worktree）、kura msg。"
weight = 7
+++

kura は Claude Code などのコーディングエージェントの隣で使うことを考えて作っています。動いているエージェント用ターミナルを環境から判定し、使えるものを使います。

1. **herdr**（TUI のターミナルワークスペースマネージャ。`HERDR_ENV=1` かつ `HERDR_SOCKET_PATH` あり）：herdr のソケットと話します。
2. **Herdr.app / herdr-core**（`HC_TERMINAL_ID` あり）：`hc` コマンドを使います。
3. それ以外：クリップボードを使います。

1 と 2 の両方が設定されている（`hc` のターミナルの中で herdr が動いている）ときは herdr を優先します。

## herdr プラグイン

プラグインを入れると、[herdr](https://herdr.dev/) のペインとして、エージェントの隣に、フォーカスしているペインのディレクトリで kura を開けます。

先に `kura` 本体を入れてください（[インストール](@/docs/install.ja.md)）。プラグインは kura をビルドせず、herdr の**サーバ**の `PATH` にある `kura` を起動します（Cargo で入れた場合は `~/.cargo/bin` が入っていることを確かめてください）。そのうえで、herdr 0.9.5 以降で：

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

シェルから `herdr plugin action invoke kura.open` で実行することもできます。kura を終了する（`q`）とそのペインも閉じます。手元のチェックアウトを試すには、`install` の代わりに `herdr plugin link /path/to/Kura` を使います。

ポップアップについて：

- ポップアップは `Esc` や herdr のプレフィックスも含めてすべてのキーを受け取るので、開いている間はペインを切り替えられません。`Esc` では閉じないので、`q` で kura を終了してください。
- ポップアップにはペイン ID（`HERDR_PANE_ID`）がなく、レイアウトにも含まれません。エージェントの隣に kura を置いておくなら分割を使ってください。
- 他の herdr のポップアップやモーダル（Settings、Copy mode）が開いている間は開きません。

### worktree を作ったときに kura を開く

herdr が worktree を作ったとき（`herdr worktree create` か、ソケットの `worktree.create`）にも kura を開けます。新しい worktree のペインの右に、その worktree で kura を分割して開き、フォーカスは動かしません。その worktree のワークスペースがフォーカスされていなくても開きます。イベントのフックはプラグインを入れた全員で動くので、**既定では無効**です。有効にするには、プラグインの設定ディレクトリに空のファイルを作ります。

```sh
touch "$(herdr plugin config-dir kura)/open-on-worktree-created"
```

ファイルを消せば無効に戻ります。再起動はいりません。

## `Y`：エージェントに @path を送る

`Y` はカーソル下のエントリ、またはマークしたすべてのエントリを、Claude Code などのコーディングエージェントが読む `@path` の形で書きます（`@src/main.rs @"docs/my notes.md"`）。パスは kura を起動したディレクトリからの相対パスで（その外にあるものは絶対パス）、空白で区切ります。空白を含むパスは `@"..."` と引用符で囲みます。`KURA_AT_PATH=absolute` で常に絶対パスにします。

**herdr の中**では、`Y` は herdr のソケット経由でエージェントのペインに入力します。末尾に空白を付け、Enter は押しません。送り先は kura と同じワークスペースにある、kura 自身以外のエージェントで、パスはそのエージェントの作業ディレクトリからの相対パスになります。

- エージェントが 1 つなら、すぐに送ります。
- 複数あるときは、ダイアログで選びます（`j` / `k`、`Enter` で送る、`Esc` / `q` で取り消し）。
- `KURA_SEND_CONFIRM=always` にすると、1 つのときもダイアログを出します。キー 1 つでエージェントの入力欄にパスが入ることがなくなるので、外部の LLM に渡したくないパスがあるときに役立ちます。
- エージェントのペインがなければ、クリップボードにコピーします。

**それ以外**（Herdr.app も含む）では、`Y` はシステムのクリップボードにコピーします。書き込みは OSC 52 のエスケープシーケンスで行うので、tmux・herdr・ssh 越しでも届きます。端末が受け付けたかは kura から分からないため、`pbcopy`（macOS）、`wl-copy` / `xclip`（Linux）、`clip.exe`（WSL）にも書き込みます。ただし ssh 越しでは OSC 52 だけを使います。tmux の中では `~/.tmux.conf` に `set -g set-clipboard on` を設定してください。この動きは `KURA_CLIPBOARD`（`auto`・`osc52`・`native`）で変えられます。

## エージェントが変更したファイル

`A` は、Claude Code のセッションが編集したファイルを、現在のペインに新しい順で一覧にします。kura だけではこれを知れないので、`PostToolUse` のフックが、エージェントが編集したファイル（`Edit`・`Write`・`NotebookEdit`）の絶対パスを 1 行ずつログに追記し、kura がそのログを読みます。

フックは `~/.claude/settings.json`（すべてのプロジェクト）か、プロジェクトの `.claude/settings.json` に足します。[`jq`](https://jqlang.org/) と POSIX シェルが必要です。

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
- kura は、起動したディレクトリの下にあるファイルだけを、1 つずつ一覧にします。読むのはログの末尾 1 MiB だけです。最初からやり直すにはファイルを消してください。
- 一覧を開いている間はログを監視するので（`KURA_WATCH=off` のときは `R`）、新しい編集は自動で出てきて、ファイル一覧と同じように強調されます。
- もう存在しないファイルは一覧に残り、薄く `(deleted)` と表示されます。その上で `Enter` を押すと、あったディレクトリへ移ります。
- 記録されるのはファイルのツールでの編集だけです。エージェントが実行したシェルのコマンド（`mv`、`rm`、`sed -i`、フォーマッタなど）による変更は記録されません。

一覧では、`j` / `k`、`gg` / `G` で移動し、`Enter` でそのファイルへ移り（一覧は閉じる）、`e` でエディタで開き（Office 文書と PDF は既定のアプリで開く）、`Y` で `@path` としてコピー／送り、`R` でログを読み直し、`A`・`q`・`Esc` で閉じます。

## `W`：worktree

`W` は現在のペインのリポジトリの git worktree を一覧にします（`git worktree list --porcelain`）。各行にはブランチ（または `(detached …)`）とパス、さらに herdr か Herdr.app の中では、作業ディレクトリがその worktree にあるエージェントを出します（エージェントが多いときは、先頭の名前と残りの数。例: `claude +6`）。ペインが今いる worktree には `*` が付きます。

`Enter` でその worktree を現在のペインで開き、`R` で読み直し、`W`・`q`・`Esc` で閉じます。git リポジトリの外では、ステータスラインに `Not a git repository` と出ます。

Herdr.app では `hc ls` がエージェントを**起動した**ディレクトリを返すので、起動後に移動したエージェントは、起動したディレクトリの worktree に表示されます（そこが worktree でなければ表示されません）。

## `kura msg`

動いている kura は、他のプログラム（コーディングエージェント、スクリプト、エディタ）からのコマンドを受け付けます。

```sh
kura msg reveal src/main.rs   # アクティブなペインにファイルを表示し、カーソルを合わせる
kura msg cd ~/project         # アクティブなペインをそのディレクトリへ移す
```

相対パスは送る側の作業ディレクトリから解決します。送り先は次の順に決まります。

1. `--socket <PATH>` で指定したソケット
2. `$KURA_SOCKET` — kura は自分が起動するプログラム（`e` で開くエディタなど）にこれを設定するので、それらは自分の kura に届きます
3. 最後に起動し、まだ動いている kura

kura はそれぞれ `$XDG_RUNTIME_DIR/kura/kura-<pid>.sock`（`XDG_RUNTIME_DIR` がなければ `<一時ディレクトリ>/kura-<uid>/kura-<pid>.sock`）で待ち受け、終了するとソケットを消します。

- ビュー（テキストビューア、プレビュー、ソートメニュー、エージェントの変更の一覧）は先に閉じます。プロンプトやダイアログ（検索、リネーム、削除の確認）が開いている間は、コマンドを断ります。
- kura はコマンドを実行してから答えます。失敗したり断られたりしたときは、`kura msg` が理由を出し、0 以外の終了ステータスで終わります。
- `kura msg` は AI から届いた操作として扱います。触れてよいのは起動フォルダ、その worktree、`[ai] allow` の中だけで、`[ai] deny` や Claude Code の `Read(...)` の禁止に当たる場所には触れません。[AI と安全](@/docs/ai-safety.ja.md)を参照してください。
- 3 秒以内に受け取れないコマンド（`e` で開いたエディタの実行中など）は捨て、タイムアウトとして報告します。
- プロトコルは 1 行に 1 つの JSON オブジェクトで（`{"cmd":"reveal","path":"/abs/path"}`）、答えは `{"ok":true}` か `{"ok":false,"error":"..."}` です。
