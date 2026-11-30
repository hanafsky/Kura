+++
title = "AI と安全"
description = "AI から届いた操作が kura で触れてよい範囲：許可するフォルダ、禁止のルール、Claude Code の Read ルール、記録。"
weight = 12
+++

kura はあなたの権限で、エージェントのサンドボックスの外で動きます。コーディングエージェントが kura を操作できると（`kura msg` と、それで実行できる外部コマンド。今後は計画も）、自分では読めないファイルを読める場所へ運ぶよう kura に頼めてしまいます。kura の **AI ガード**はこれを断ります。

> **kura はエージェントのサンドボックスの代わりにはなりません。** ガードが制限するのは、AI に頼まれて kura がすることだけです。エージェント自身の制限（Claude Code の権限ルール、サンドボックス、動かすユーザー）は別に必要です。エージェントが他の方法でファイルを読むのを kura は止められません。

## 操作の出どころ

kura は次の 2 つを区別します。

- **あなた**：kura で押したキー。断られることはありません（下の「キー操作の安全策」を参照）。
- **AI**：`kura msg`（`kura msg run` で実行する外部コマンドを含む）、今後はエージェントが始めた計画。

## AI が触れてよい範囲

AI から届いた操作が触れてよいのは**許可するフォルダ**の中だけです。

- kura を起動したフォルダ
- そのリポジトリの他の git worktree
- [設定ファイル](@/docs/config.ja.md)の `[ai] allow` に書いたフォルダ（上の 2 つに足されます）

その中でも、**禁止の場所**は断ります。

- 設定ファイルの `[ai] deny`
- Claude Code の設定の `permissions.deny` にある `Read(...)` のルール：`~/.claude/settings.json`、起動フォルダの `.claude/settings.json` と `.claude/settings.local.json`（`[ai] claude_settings = false` で読まなくなります）

```toml
[ai]
allow = ["~/notes", "build-server:/srv/app"]
deny = ["~/.ssh", "*.pem", ".env", "secrets"]
claude_settings = true
```

パスは 2 通りに照らします。指定されたまま（フォルダは実体に直す）と、実体（symlink を解決し `..` を除いたもの）です。どちらも許可するフォルダの中でなければならず、禁止のルールにどちらかが当たれば断ります。プロジェクトの中から外を指す symlink や、無害な名前で秘密のファイルを指す symlink も断られます。まだ無いパス（書き先）は、いちばん近い既存のフォルダを実体に直して照らします。`reveal` はエントリのあるフォルダを一覧にするので、そのフォルダも許可されている必要があります（起動フォルダそのものの reveal は断られます）。

操作ごとに検査するもの: `reveal` と `cd` はそのパス。`kura msg do` はペインが移る先のフォルダと、`copy_to_other` ではコピーするエントリ（中身も）とコピー先。`kura msg run` はコマンドに渡すすべてのパス。そもそも頼めるのは [`kura msg`](@/docs/agents.ja.md#kura-msg) に載せた操作と、`ai = true` のコマンドだけです。`kura msg state` は、AI が使ってはいけない場所にあるペインの中身を出さず、使ってはいけないエントリも省きます。

ssh の接続先は、`[ai] allow` に `host:/path` で書いたときだけ許します。`[ai] deny` にも `host:/path` を書けます。接続先の symlink は kura から解決できないので、`..` を除くだけです。

### ルールの書き方

`[ai] allow` にはフォルダを書きます：絶対パス、`~/…`、または起動フォルダからの相対パス。パターンは書けません。

`[ai] deny` と Claude Code の `Read(...)` は gitignore に似たパターンです。`*` と `?` は名前の中、`**` は任意の数のフォルダに当たります。フォルダに当たるルールは、その中身すべてに当たります。

| ルール | 意味 |
| --- | --- |
| `Read(//etc/secret/**)` | 絶対パス |
| `Read(~/.ssh/**)` | ホームフォルダの中 |
| `Read(/secrets/**)` | 設定ファイルからの相対：`~/.claude/settings.json` なら `~/.claude/`、プロジェクトの設定なら起動フォルダ |
| `Read(./.env)`、`Read(*.pem)`、`Read(secrets/**)` | 相対：kura は**どこでも、どの深さでも**当てます（作業フォルダの下だけに当てる Claude Code より厳しめ） |
| `Read`、`Read()`、`Read(*)` | すべて：AI からの操作はすべて断られます |

`[ai] deny` では、`/…` は絶対パス、`~/…` はホームの中、それ以外はどの深さでも当たります。

kura は迷ったら断る側に倒します。

- 分からない書式（`[…]`、`{…}`、`\`）があると、その手前のフォルダ全体を禁止にします（`Read(./src/[ab].rs)` は `src` 全体を禁止）。
- `!` の例外は無視します。例外で削られるはずのルールはそのまま残ります。
- Claude Code の設定ファイルが読めない・解釈できないときは、kura を起動し直す（または `[ai]` の変わる読み直しをする）まで AI からの操作を**すべて**断ります。ステータスラインにどのファイルかが出ます。
- kura の設定ファイルの誤りで `[ai] deny` が抜けたかもしれないとき（`[ai]` や `[ai] deny` の誤り、TOML の構文エラー、ファイルが読めない）も、直して読み直す（`Ctrl-r` で `y`）か起動し直すまで、AI からの操作をすべて断ります。`kura config check` でこの種の誤りを見つけられます。
- macOS では名前の大文字・小文字を区別せずに照らします。

## 断られたとき

何もしません。`kura msg` は理由を表示して 0 以外で終わり、ステータスラインにも同じものが出ます。理由はどの種類のルールで断ったかを伝えますが、**場所の名前は出しません**。

```
kura: AI guard refused reveal: the path is denied by a Claude Code Read rule (.claude/settings.json)
kura: AI guard refused cd: the path is outside the folders AI may use (start folder, its worktrees, [ai] allow)
```

これを受け取ったエージェントは、別の方法でそのパスに届こうとせず、ユーザーに尋ねてください。

## 記録

AI から届いた操作は、許可・拒否とも `$XDG_STATE_HOME/kura/ai-actions.log`（`~/.local/state/kura/ai-actions.log`）に 1 行 1 つの JSON で、当たったルールと一緒に記録します。

```json
{"op":"reveal","origin":"agent","path":"/home/me/proj/.env","reason":"denied by [ai] deny: .env","result":"refused","time":"2026-11-30T10:54:56Z"}
```

記録が書けないときは、その操作を断ります。

## キー操作の安全策

あなたのキー操作は断りませんが、次の 2 つは先に確認します。

- **禁止のパスを `Y` で送るとき**（herdr の中）：エージェントが 1 つでも、送り先を選ぶダイアログを出します（`KURA_SEND_CONFIRM=always` と同じ）。herdr の外では、`Y` はいつも通りクリップボードにコピーし、ステータスラインで注意します。
- **禁止の場所から許可するフォルダ（エージェントの作業場所）へ `c` / `m` / `p` するとき**：当たったルールを示して警告します。`y` でコピー・移動し、それ以外のキーで中止します。禁止のエントリを含むフォルダも対象です（中は 20,000 エントリまで調べ、それより大きいフォルダは含むものとして扱います）。
