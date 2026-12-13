+++
title = "トラブルシューティング"
description = "よくある問題と、kura がステータスラインに出すメッセージ。"
weight = 9
+++

kura は問題を画面下のステータスラインで知らせます。よく出るメッセージの意味をまとめます。

## インストールと起動

**macOS が `kura` の実行を拒む。** ブラウザで落としたアーカイブに quarantine 属性が付いています。`xattr -d com.apple.quarantine ~/.local/bin/kura` を実行してください（[インストール](@/docs/install.ja.md#macos-burauzadeluo-tositaakaibu)）。

**`kura: command not found`。** バイナリを置いたフォルダ（インストールスクリプトなら `~/.local/bin`、`cargo install` なら `~/.cargo/bin`）が `PATH` に入っていません。

**チェックサムが合わない。** 同じ Release から両方のファイルを落とし直してください。そのバイナリは使わないでください。

## プレビュー

**画像が粗い。** 端末が Kitty・Sixel・iTerm2 の画像プロトコルに対応していないか、kura の問い合わせに答えなかったため（そのときはプレビューの下の枠に `応答なし` と出ます）、ハーフブロックで表示しています。対応していると分かっているなら、`KURA_IMAGE_PROTOCOL=kitty`（または `sixel`、`iterm2`）で固定できます。下の枠に `セルの大きさが不明` と出ているとき（herdr のプラグインで開いたペインなど）は、ペインの大きさを一度変えるか、`KURA_CELL_SIZE=12x32`（フォントのセルのピクセルサイズ）を設定してください。プラグインのペインは herdr サーバの環境を引き継ぐので、`KURA_CELL_SIZE` はシェルの設定で export してから、サーバを起動し直してください（`herdr server stop` のあと `herdr`）。popup はそれだけでは大きさを変えられないので、端末のウィンドウの大きさを変えるか、`KURA_CELL_SIZE` を使ってください。Windows Terminal では Sixel の画像を 10x20 の仮想セルで描くため、Kitty の画像プロトコルの端末より粗くなります。

**画像が少しぼやける、または縦横比が少しずれていて、下の枠に `セルの大きさは推定` と出ている。** 端末が Kitty の問い合わせには答えたのにセルの大きさを答えなかったため（herdr のプラグインで開いたペインなど）、セルの大きさを 8x16 と推定して Kitty で描いています。画像が切れることはありませんが、本来よりくっきりしないことがあります。herdr は画像をセルに合わせて引き伸ばすので、少し横長や縦長になることもあります。ペインの大きさを一度変えると本当の大きさに切り替わります。上と同じく `KURA_CELL_SIZE` を設定することもできます。それまで動画（`w`）は文字で描きます。

**動画や HEIC / AVIF の画像がプレビューされない。** `ffmpeg`（`ffprobe` も入っています）を入れ、`PATH` に入っていることを確かめてください。

**PDF や Office 文書がプレビューされない。** poppler（Office 文書には LibreOffice も）を入れ、`pdftoppm`・`pdfinfo`・`soffice` が `PATH` に入っていることを確かめてください。ファイルで `Enter` を押すと、足りないものを知らせます。変換に失敗したときや 60 秒を超えたときは、プレビューに理由を出します。その場合は `o` で既定のアプリで開けます。

**ファイルがビューアで開かない。** ビューアが開けるのは UTF-8 のテキストだけです。`o` で別のアプリで開いてください。

**`D` で `先にプレビューを閉じる`（英語の画面では `Close the preview first`）と出る。** `P` のプレビューが反対側のペインのカーソルを隠しています。`P` で閉じてください。

## ファイルとフォルダ

**一覧が更新されない。** WSL の `/mnt/c` やネットワークドライブでは `KURA_WATCH=poll` を設定してください。ステータスラインの `ファイルの監視を止めた: …` や `監視できない: …`（英語の画面では `File watching disabled: …` や `Cannot watch: …`）は、監視を始められなかったという意味です。`R` で読み直せます。

**`x` で削除されない。** `ゴミ箱へ移せない …`（英語の画面では `Cannot move to Trash …`）は、使えるゴミ箱がないという意味です（WSL や一部の Linux でよくあります）。何も削除されていません。完全に削除するなら `X` を使ってください。

**`表示の絞り込みで隠れている: …`（英語の画面では `Hidden by a filter: …`）。** ファイルはありますが、このペインでは `.`・`i`・`M` のフィルタで隠れています。フィルタを切り替えてください。

## クリップボードとエージェント

**`Y` で何もコピーされない。** 端末が OSC 52 を無視していて、ネイティブのツール（`pbcopy`、`wl-copy`、`xclip`、`clip.exe`）も見つからない可能性があります。tmux の中では `set -g set-clipboard on` を設定してください。ssh 越しでは OSC 52 だけを使います。`コピーできなかった: …`（英語の画面では `Copy failed: …`）に理由が出ます。

**`Y` が思わぬところに入る、またはどこにも入らない。** `Y` がエージェントのペインへ入力するのは herdr・tmux・Rex の中だけで（[対応している ADE](@/docs/agents.ja.md#supported-ades)。それ以外ではコピーします）、送り先は kura の隣のエージェントです（herdr では同じワークスペース、tmux と Rex では同じセッション）。`KURA_SEND_CONFIRM=always` にすれば必ず先に尋ねます。`送れなかった: …`（英語の画面では `Send failed: …`）には herdr・tmux・Rex のエラーが出ます。

**`A` で `エージェントの変更の記録がまだない`（英語の画面では `No agent changes logged yet`）と出る。** Claude Code のフックが入っていないか、別の場所に書いています。フック（[エージェント用ターミナルとの連携](@/docs/agents.ja.md#ezientogabian-geng-sitahuairu)）と、フックと kura が同じ `KURA_AGENT_LOG` を見ていることを確かめてください。`エージェントのログが見つからない: KURA_AGENT_LOG を設定する`（英語の画面では `Cannot find the agent log: set KURA_AGENT_LOG`）は、既定の場所を決められなかった（`HOME` も `USERPROFILE` もない）という意味です。

**エージェントが変えたファイルが `A` に出ない。** 記録されるのはエージェントのファイルのツールでの編集だけで、シェルのコマンド（`mv`、`sed -i`、フォーマッタなど）による変更は記録されません。kura を起動したフォルダの外のファイルも出ません。

**`W` にエージェントが出ない、または別の worktree に出る。** エージェントが出るのは herdr・Herdr.app・tmux・Rex の中だけです。一覧はすぐに開き、エージェントはターミナルが答えてから、少し遅れてそれぞれの行に出ます（届くまでは、タイトルに `エージェントを調べている…` と出ます）。Herdr.app では、`hc ls` はエージェントを起動したフォルダを返します。`エージェントの一覧を取れない: …`（英語の画面では `Cannot list agents: …`）にエージェントを取れなかった理由が出ます。Rex で `エージェント: 3 個のブロックは時間内に調べられなかった`（英語の画面では `Agents: 3 block(s) could not be asked in time`）と出るのは、時間内に答えなかったブロックがあったという意味です（`R` で読み直せます）。[`W`：worktree](@/docs/agents.ja.md#w-worktrees) を参照してください。

## herdr プラグイン

**何も開かない。** `herdr plugin log list --plugin kura` を確かめてください。よくある原因は `kura is not on the herdr server's PATH` で、サーバから見える場所に kura を入れる必要があります。

**`Esc` でポップアップが閉じない。** ポップアップはすべてのキーを受け取ります。`q` で kura を終了してください。

## `kura msg`

- `no running kura found (set KURA_SOCKET or use --socket)` — 自分のユーザーで動いている kura がないか、ソケットのフォルダ（`XDG_RUNTIME_DIR`）が違います。
- `kura is busy (timed out); nothing was done` — kura が 3 秒以内にコマンドを受け取れませんでした（`e` で開いたエディタの実行中など）。
- `Cannot reveal: finish the current prompt first`（または `cd`、`do …`、`run …`） — kura でプロンプトかダイアログが開いています。
- `several kura run in this herdr workspace; …`（終了ステータス 2） — 送り先の候補の kura が複数あります。`candidates`（または `kura msg list`）から選び、`--pane <PANE_ID>`、`--terminal <TERMINAL_ID>`、`--socket <PATH>` で指定してください。
- `no kura runs in this herdr workspace` / `kura msg runs in Herdr.app`（終了ステータス 2、`not_here`） — herdr や Herdr.app の中から kura を指定せずに送り、同じワークスペースに kura がありません（Herdr.app にはワークスペースがありません）。`--pane`、`--terminal`、`--socket` で指定してください。
- 意図しない kura に届く — `--pane` / `--terminal` / `--socket` で送り先を指定してください。`kura msg list` で、どの kura がどのペインにいるか分かります。
- `AI guard refused do …: not an operation AI may use` — 頼めるのは [`kura msg`](@/docs/agents.ja.md#kura-msg) に載せた操作だけで、`kura msg run` は `ai = true` のコマンドしか実行しません。
