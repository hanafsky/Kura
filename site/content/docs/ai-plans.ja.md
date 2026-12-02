+++
title = "AI の計画を承認する"
description = "エージェントが移動・名前の変更・コピー・ゴミ箱を計画として送り（kura msg plan）、kura で確かめて y で実行し、u で取り消す。"
weight = 13
+++

「写真を月ごとのフォルダに分けて」。コーディングエージェントにファイルを直接動かさせる代わりに、その作業を**計画**として kura に送らせます。kura は計画を承認画面に出し、あなたが手順を選んで実行します。計画はまとめて `u` で取り消せます。エージェントが自分でファイルを変えることはなく、どの手順も [AI ガード](@/docs/ai-safety.ja.md)を通ります。

## 計画を送る

```sh
kura msg plan plan.json             # 答えが出るまで待ち、JSON で出す
kura msg plan - < plan.json         # 標準入力から読む
kura msg plan plan.json --no-wait   # kura が計画を出したら戻る
```

```json
{
  "version": 1,
  "title": "Sort the photos by month",
  "steps": [
    {"op": "mkdir", "path": "photos/2024-05"},
    {"op": "move", "from": "photos/IMG_0001.jpg", "to": "photos/2024-05/"},
    {"op": "rename", "path": "notes.txt", "to_name": "notes.md"},
    {"op": "copy", "from": "report.pdf", "to": "backup/report.pdf"},
    {"op": "trash", "path": "tmp/build.log"}
  ]
}
```

- 操作は `move`・`copy`・`rename`・`mkdir`（1 階層）・`trash`。完全に消す操作は計画に入れられません。
- `to` はエントリの新しいパスです。`/` で終わると、名前はそのままでそのフォルダの中へ入れます。
- パスは絶対パスか、kura を起動したフォルダからの相対パスで、`..` は使えません。ローカルのパスだけです（ssh の接続先は不可）。手順は 1000 まで。
- 送り先の kura は、ほかの [`kura msg`](@/docs/agents.ja.md#kura-msg) と同じ決め方です。送った側の herdr のペインや Herdr.app のターミナルを（送った側の申告のまま）画面に出します。

この書き方は `kura agent-guide`（`kura agent-guide --install claude` で入れるスキル）でエージェントに伝わります。

## 承認画面

上の行に、計画のタイトルと送り元を出します。片側に手順（それぞれにチェック）、もう片側に、カーソルの手順のフォルダが選んだ手順の**実行後にどうなるか**を出します：`+` 増える、`-` なくなる、`~` 置き換わる。その手順に関わるエントリには下線を引きます。

- **赤・`✗ AI ガード`**：AI が使ってよいフォルダの外や、禁止の場所（リンクの先や、禁止のファイルを含むフォルダも）に触れる手順。選べず、そのフォルダも見せません。
- **黄・`!`**：元がない、フォルダがない、作るフォルダが既にある、先が埋まっている。外した状態で出します（選べます）。埋まっている先は、置き換える前にゴミ箱へ移します。
- あるかどうかは、それより前の選んだ手順を踏まえて判断します。`mkdir` を外すと、そのフォルダへの移動が黄色になります。

| キー | 動作 |
| --- | --- |
| `j` / `k`、`gg` / `G` | 手順の間を移る |
| `Space` | 手順を選ぶ・外す |
| `y` / `Enter` | 選んだ手順を実行する |
| `n` / `q` / `Esc` | 却下する（実行中なら止める） |

手順は 1 つずつ、進み具合を出しながら実行します。それぞれ実行の直前に AI ガードでもう一度検査し、AI の記録に書きます。承認画面を開いている間、AI からのほかの操作（`kura msg do`・`run`・`cd`・別の計画）は断ります。

{{ <clip name="ai-plan" lang="ja" /> }}

## 答え

エージェントには、手順ごとの結果か、却下が返ります。

```json
{"ok":true,"approved":true,"summary":{"done":3,"failed":0,"skipped":1,"refused":1,"cancelled":0},
 "steps":[{"step":1,"op":"mkdir","status":"done"},{"step":2,"op":"move","status":"refused","reason":"denied","error":"..."}]}
{"ok":false,"error":"The user rejected the plan","reason":"rejected"}
```

`status` は `done`・`failed`・`skipped`（外した）・`refused`・`cancelled`（止めた）です。`--no-wait` のときは、計画を出したこと（`"accepted": true`）と断った手順の数だけを返します。

## 取り消し

ファイル一覧で `u` を押すと、kura の直前のファイル操作（計画まるごと、または 1 回の `c`・`m`・`p`・`r`・`F`・`x`）を、確認（`y`）のうえ取り消します。移動は元に戻し、コピーと作ったフォルダは変わっていなければゴミ箱へ、ゴミ箱へ移したもの（計画が置き換えたものも）は Linux と Windows で戻します。macOS では kura はゴミ箱から取り出せないので、Finder の「戻す」を使ってください。記録は起動中の直近 100 件です。[キー操作：取り消し](@/docs/keys.ja.md#undo)も参照してください。

計画の承認と取り消しは AI からはできません。あなたのキーだけです。
