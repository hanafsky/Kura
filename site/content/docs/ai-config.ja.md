+++
title = "AI に設定を書いてもらう"
description = "コーディングエージェントに kura の設定を書いてもらう：AI 向けの説明、Claude Code の skill、kura config check、読み直し。"
weight = 14
+++

kura の設定を変えるのに、[設定ファイル](@/docs/config.ja.md)の書き方を覚える必要はありません。コーディングエージェント（Claude Code など）に「jpg を選んで z を押したら縮小版を作って」のように普通の言葉で頼めば、ファイルを書いてもらえます。そのために kura は次のものを用意しています。

- **`kura agent-guide`**：AI 向けの説明（Markdown）を出します。ファイルの場所、すべての設定・モード・操作名・置き換え記号、外部コマンドの安全な書き方、`[ai]` のルール、例。表は kura 自身から作るので、使っている kura といつも一致します。
- **`kura config check`**：ファイルを検証し、すべての誤りを行番号付きで出します。エージェントが自分で直せます。
- **`kura config schema`** はファイルの JSON Schema を、**`kura config path`** はファイルの場所を出します。

## エージェントに説明を渡す

**Claude Code**：説明を skill として入れます。kura について頼むと Claude Code がこれを読みます。

```sh
kura agent-guide --install claude             # ~/.claude/skills/kura-config/SKILL.md
kura agent-guide --install claude --project   # ./.claude/skills/kura-config/SKILL.md（このプロジェクトだけ）
```

既にある skill は上書きしません。この kura の説明と違うときはその旨を出して止まります。kura を更新した後に置き換えるには `--force` を付けて実行します。

**ほかのエージェント**：`kura agent-guide` を実行して読むよう頼むか、出力をエージェントの指示ファイルに入れます（`kura agent-guide > kura-config.md` として `AGENTS.md` から参照する）。

## 頼み方

どう書くかではなく、何をしたいかを伝えます。例：

「jpg を選んで z を押したら、半分の大きさのコピーを隣に作って」

```toml
[[commands]]
name = "Half-size copies"
run = ["sh", "-c", 'for f in "$@"; do magick "$f" -resize 50% "small-$(basename "$f")"; done', "sh", "{files}"]
key = "z"
mode = "background"
```

「マークしたファイルを反対のペインに zip して」

```toml
[[commands]]
name = "Zip into the other pane"
run = "zip -j {other_dir}/archive.zip {files}"
mode = "background"
```

「o で VS Code で開きたい」

```toml
[general]
opener = "code -r"
```

「q ではなく Q で終了、Ctrl-n / Ctrl-p で移動したい」

```toml
[keys.filer]
"Q" = "quit"
"q" = "none"
"ctrl-n" = "move_down"
"ctrl-p" = "move_up"
```

「起動時は日付の新しい順で、隠しファイルは出さない」

```toml
[startup]
sort = "mtime"
reverse = true
hidden = false
```

「エージェントに ~/notes も使わせたい。ただし .env は絶対に触らせない」

```toml
[ai]
allow = ["~/notes"]
deny = [".env"]
```

## 検証と読み直し

説明には、書き換えるたびに `kura config check` を実行し、出たものを直すよう書いてあります。

```
$ kura config check
/home/me/.config/kura/config.toml:5: keys.filer.c: unknown action "copy_everything"
/home/me/.config/kura/config.toml:9: commands[1].run: unknown placeholder {flie} (known: {file} {files} {dir} {other_dir} {other_file} {name} {stem} {ext})
2 mistake(s)
```

誤りがある間は終了コード 1、`<ファイル>: ok` と出れば 0 です。`--json` では `{"file", "exists", "ok", "errors": [{"line", "item", "reason"}]}` を出します。

そのあと kura のファイル一覧で **`Ctrl-r`** を押してファイルを読み直します（[読み直し](@/docs/config.ja.md#reading-it-again)）。誤りのあるファイルは使いません。`[startup]`・`[preview]`（`herdr_zoom`・`video_player`・`html` の設定を除く）・`watch`・`input_source`・`mouse`・`send_confirm` は再起動が要ります。

## 安全のために

エージェントが書くのは、kura が何を実行するか、AI が kura を通して何に触れてよいかを決めるファイルです。そのため：

- **`[ai]`・外部コマンド・`opener`・`video_player`・`html_renderer` の変更は、先にあなたに確認します。** `Ctrl-r` を押すと、追加・削除された `[ai]` の項目、追加・変更されたコマンド（名前と実行する内容）、新しい `opener`・`video_player`・`html_renderer`、AI 向けのログに書くものを増やす `[log]` の変更（`private` の項目の削除、`human_changes` を有効にする）を一覧にします。`y` で新しいファイルを使い、それ以外のキーでは今の設定のままです。`y` を押す前に一覧を読んでください。
- 設定の読み直しはあなたのキーでしかできません。エージェントが `kura msg run` で外部コマンドを実行できるのは、そのコマンドに `ai = true` があるときだけです。`ai = true` を新しく付けると `Ctrl-r` の一覧に出ます。望まないなら付けさせないでください。
- `[ai] deny` が抜けたかもしれない誤りがあると、直すまで AI からの操作をすべて断ります。これも `kura config check` を実行する理由です。

AI が触れてよい範囲は [AI と安全](@/docs/ai-safety.ja.md)を参照してください。
