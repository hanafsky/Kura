# kura

Rust製の、ターミナル上で動作するシンプルな2ペインファイルマネージャーです。ratatuiとcrosstermを使用しています。

**ドキュメント:** <https://hanafsky.com/Kura/ja/> — インストール、すべてのキー、プレビュー、エージェント用ターミナルとの連携、WSL（[English](https://hanafsky.com/Kura/)）。

**ゲームでキーを覚える:** [kura adventure](https://hanafsky.com/Kura/ja/adventure/) — 左右の棚が鏡合わせになった蔵を、ブラウザの中で整理整頓する。

## 特徴

- 二画面のフォルダ一覧表示
- Vimライクなキーバインド
- 反対側のペインでの画像プレビュー（png、jpeg、gif、bmp、tiff、webp。heic/avif は ffmpeg 経由）。Kitty / Sixel / iTerm2 の画像プロトコルに対応したターミナルでは高画質で表示
- 動画プレビュー：サムネイルと再生時間・コーデック・解像度などの情報（`ffmpeg` と `ffprobe` が必要）
- PDF と Office 文書（pptx、docx、xlsx、odp など）のページ送り付きプレビュー（poppler か MuPDF、Office 文書にはさらに LibreOffice が必要。無い macOS では Quick Look で 1 ページ目を表示）
- テキストビューアと反対側ペインのプレビュー（`P`）でのシンタックスハイライト。`P` では画像・動画もその場で表示
- 自分の外部コマンドを登録できる（設定ファイルの `[[commands]]`）：キーかメニュー（`:`）から、両方のペインのファイルを渡して実行。シェルは通さない
- ssh の接続先をペインで開く（`S`）：SFTP で一覧・プレビュー・ローカルとの間のコピー・名前の変更・削除・フォルダ作成。接続には手元の `ssh` と `~/.ssh/config` を使う
- 反対のペインへ 1 キーでコピー・移動（`c` / `m`、`F5` / `F6`）、両方のペインを同じフォルダに揃える（`<` / `>`）
- テキストビューアとプレビュー（`P`）での Markdown の整形表示（見出し・リスト・引用・表・リンク・ハイライト付きコードブロック）。ビューアでは `m`、プレビューでは `T` で元のテキストに切り替え

## 対応環境

| OS | アーキテクチャ | リリースアセットの target |
| --- | --- | --- |
| macOS | Apple Silicon (arm64) | `aarch64-apple-darwin` |
| macOS | Intel (x86_64) | `x86_64-apple-darwin` |
| Linux / WSL2 | x86_64 | `x86_64-unknown-linux-musl` |
| Linux / WSL2 | aarch64 | `aarch64-unknown-linux-musl` |

Linux 向けバイナリは musl で静的リンクしているため、glibc の版やディストリビューションを問わず、WSL2 上でもそのまま動作します。

Windows ネイティブは**対象外**です。Windows では WSL2 上で kura を使ってください。

## インストール

### Homebrew（macOS・Linux）

```bash
brew install hanafsky/tap/kura
```

Linux では [Linux 版の Homebrew](https://docs.brew.sh/Homebrew-on-Linux) で。`brew upgrade kura` で更新できます。

### インストールスクリプト（sudo 不要）

```bash
curl -fsSL https://hanafsky.com/Kura/install.sh | sh
# または: wget -qO- https://hanafsky.com/Kura/install.sh | sh
```

[install.sh](install.sh)（POSIX の `sh`）は OS と CPU に合うアーカイブを選び、SHA-256 を確かめてから `~/.local/bin` に `kura` を置きます。sudo は使いません。`KURA_VERSION=v1.5.0` で版を固定、`KURA_INSTALL_DIR=DIR` で置き場所を変更、`KURA_DOWNLOAD_URL` でミラーを指定できます。curl と wget は `https_proxy` / `http_proxy`（小文字）のプロキシを使います。

### インターネットに出られないサーバー

インターネットにつながる PC で、サーバー用のアーカイブとチェックサムとスクリプトを落とし、サーバーに運んでファイルから入れます。

```bash
# インターネットにつながる PC で
curl -LO https://github.com/hanafsky/Kura/releases/latest/download/kura-x86_64-unknown-linux-musl.tar.gz
curl -LO https://github.com/hanafsky/Kura/releases/latest/download/kura-x86_64-unknown-linux-musl.tar.gz.sha256
curl -LO https://hanafsky.com/Kura/install.sh
scp install.sh kura-x86_64-unknown-linux-musl.tar.gz* server:

# サーバーで
sh install.sh --file kura-x86_64-unknown-linux-musl.tar.gz
```

Linux 版は静的リンクなので、古いディストリでも glibc の版を問わず動きます。sudo が無い・プロキシ越し・オフラインのサーバーについては [会社のサーバーで使う](https://hanafsky.com/Kura/ja/docs/install/#company-servers) を参照してください。

### cargo binstall

```bash
cargo binstall --git https://github.com/hanafsky/Kura kura
```

リリースのビルド済みバイナリを取ってきます。`--git` が要ります（crates.io の `kura` は別のプロジェクトです）。

### Cargo でソースからビルド

Rust ツールチェーン（[rustup](https://rustup.rs/) など）が入っていれば、次のコマンドで導入できます。

```bash
cargo install --git https://github.com/hanafsky/Kura
```

`kura` は `~/.cargo/bin` にインストールされます。

### ビルド済みバイナリを手で入れる（GitHub Releases）

バイナリは [Releases ページ](https://github.com/hanafsky/Kura/releases) で公開されます。各リリースには、上表の target ごとに `kura-<target>.tar.gz`（アーカイブ）と `kura-<target>.tar.gz.sha256`（チェックサム）が添付されます。

`curl` でダウンロードし、チェックサムを検証してから展開します。

```bash
# 上表から自分の環境の target を選ぶ
TARGET=aarch64-apple-darwin

curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz"
curl -LO "https://github.com/hanafsky/Kura/releases/latest/download/kura-${TARGET}.tar.gz.sha256"

# チェックサムを検証（"kura-<target>.tar.gz: OK" と表示されれば成功）
shasum -a 256 -c "kura-${TARGET}.tar.gz.sha256"    # macOS
# sha256sum -c "kura-${TARGET}.tar.gz.sha256"      # Linux / WSL2

# 展開（アーカイブには kura-<target>/ フォルダが入っています）
tar -xzf "kura-${TARGET}.tar.gz"

# PATH の通ったフォルダにバイナリを置く
mkdir -p ~/.local/bin
mv "kura-${TARGET}/kura" ~/.local/bin/
```

`~/.local/bin`（または配置先に選んだフォルダ）が `PATH` に含まれていることを確認してください。

#### macOS：ブラウザでダウンロードした場合

`curl` でダウンロードしたファイルには quarantine 属性が付かないため、上記の手順では追加の操作は不要です。ブラウザでアーカイブをダウンロードした場合は、kura が署名されていないため macOS の Gatekeeper により実行がブロックされることがあります。このとき「**“kura”は開いていません** — Apple は、“kura”に Mac に損害を与えたり、プライバシーを侵害する可能性のあるマルウェアが含まれていないことを検証できませんでした。」というダイアログに「ゴミ箱に入れる」と「完了」が出ます。**「完了」を押し**（「ゴミ箱に入れる」は押さない）、展開したバイナリから quarantine 属性を外してから、もう一度実行してください。

```bash
xattr -d com.apple.quarantine ~/.local/bin/kura
```

（`No such xattr` と表示された場合は属性が付いていないので、そのままで問題ありません。）

`xattr` が使えない場合（会社の管理下の Mac など）は、システム設定 →「プライバシーとセキュリティ」で「“kura”はブロックされました」の横の「このまま開く」を押してから、もう一度実行してください。

### ffmpeg（任意）

動画プレビューと HEIC/AVIF 画像の表示には `ffmpeg` と `ffprobe` が必要です（どちらも `ffmpeg` パッケージに含まれます）。

```bash
# macOS（Homebrew）
brew install ffmpeg

# Debian / Ubuntu / WSL2
sudo apt install ffmpeg
```

### PDF と Office 文書（任意）

PDF のプレビューには `pdftoppm` と `pdfinfo`（poppler）、または `mutool`（MuPDF）が必要です。Office 文書は LibreOffice（`soffice`。`PATH` と `/Applications/LibreOffice.app/Contents/MacOS/soffice` を探します）で PDF にしてから表示します。macOS でこれらが無いときは、Quick Look（`qlmanage`）で 1 ページ目の縮小画像を表示します。

```bash
# macOS (Homebrew)
brew install poppler
brew install --cask libreoffice

# Debian / Ubuntu / WSL2
sudo apt install poppler-utils libreoffice
```

WSL では WSL の中に Linux のパッケージを入れます（Windows の LibreOffice は使いません）。使えるかどうかは、`pdftoppm -v` と `soffice --version` がバージョンを出すこと、kura で PDF に `Enter` を押すと 1 ページ目が、`]` で次のページが出ること、pptx に `Enter` を押すと「変換中…」のあとに 1 ページ目が出ることで確かめられます。

## キー操作

- `j` / `k`（または `↓` / `↑`）: 現在のペイン内で下／上に移動（テキストビューアモード時はスクロール）。数値プレフィックス対応（例: `4j` や `4` の後に `↓` で4行下に、`3k` で3行上へ移動）。テキストビューアモードでは、相対行番号を表示し、プレフィックス数の目安とします。
- `gg`（または `Home`）: ファイル一覧またはテキストビューアの先頭へ移動（`0` プレフィックス + `j` と同等）。
- `G`（または `End`）: ファイル一覧またはテキストビューアの末尾へ移動（大きなプレフィックス + `j` と同等）。テキストビューアでは、上にスクロールするまで、端末のサイズを変えても最終行を最下行に保ちます。
- `PageDown` / `PageUp`: ファイル一覧のカーソルを1画面分下／上に移動。
- `PageDown` / `PageUp`、`Ctrl-f` / `Ctrl-b`: テキストビューアを1画面分下／上にスクロール。`Ctrl-d` / `Ctrl-u` は半画面分。数値プレフィックスでその画面数だけ進みます（例: `3` の後に `PageDown`）。`j` と同じく最終行で止まり、末尾に達すると `G` と同様にサイズを変えても最終行を最下行に保ちます。
- `V`: Visual Lineモードのようなマルチ選択モードに入ります。`j`/`k`（または `↓`/`↑`）で範囲を選択し、`Esc`または`V`で終了（選択状態は保持）。

- **左ペイン:**
  - `h`（または `←`）: 親フォルダへ移動
  - `l`（または `→`）: 右ペインへ移動

- **右ペイン:**
  - `h`（または `←`）: 左ペインへ移動
  - `l`（または `→`）: 親フォルダへ移動

- `Enter`: 選択したフォルダに入る。テキストファイル選択時はテキストビューアを、画像・動画・PDF・Office 文書の選択時は反対側のペインにプレビューを表示。`Enter`・`Esc`・`q` でファイルマネージャに戻ります。
  テキストビューアではソースコードをシンタックスハイライトします。言語はファイル名・拡張子、または1行目（`#!/usr/bin/env python3` などのシバン）から判定し、枠の左下に表示します。大きなファイルでも待たされないよう、ハイライトするのは先頭 2000 行までです（残りは色なしで表示）。UTF-8 として読めないファイルはビューアで開けず、NUL 文字を含むテキストはハイライトしません。
  プレビュー中は `j` / `k` または `↓` / `↑`（`3j` のような数値プレフィックスも可）で一覧の次・前の画像または動画に、`gg` / `G` または `Home` / `End` で最初・最後の画像または動画に切り替わります。フォルダやその他のファイルは飛ばし、一覧のカーソルも一緒に動きます。端に達するとステータスラインで知らせます。読み込みは裏で行い（その間は「読み込み中…」を表示）、大きな画像や動画のサムネイルでもキー操作は止まりません。前後の画像・動画は先に読み込んでおき、プレビューを閉じるまで最大 5 枚（約 128 MB）を保持します。
  PDF と Office 文書（[PDF と Office 文書（任意）](#pdf-と-office-文書任意) を参照）は裏で変換し（その間は「変換中…」。60 秒を超えたら止めます）、画像・動画と一緒に `j` / `k` で順に見られます。`]` / `[` または `PageDown` / `PageUp`（`3]` のような数値プレフィックスも可）で次・前のページに移り、タイトルに `3/12` のようにページを出します。変換したページはファイルのパスと更新時刻ごとに一時フォルダに取っておくので、開き直しても変換し直しません。このフォルダは kura の終了時に消します。Office 文書は表示するときだけ変換し、先読みはしません。LibreOffice はこのフォルダの専用のプロファイルで起動します。コマンドが無いときは、`Enter` で入れるべきものを知らせます。
  プレビュー中に `f` を押すと全画面で表示し（ファイル一覧を隠します。見出し・キーのヒント・ステータスラインは残ります）、もう一度 `f` でペインに戻します。`j` / `k`・`]` / `[`・赤ペンの `a`・マウスのホイールはそのまま使えます。次のプレビューは前回の状態（全画面か半分か）で開きます。`[preview] fullscreen = true` にすると、起動直後から全画面で開きます。herdr の中では、全画面の間は kura のペインも拡大し、戻したら元に戻します（もともと拡大していたらそのまま。`[preview] herdr_zoom = false` で切れます）。Herdr.app ではペインの拡大（`Cmd-Shift-Enter`）を手で行ってください。
- テキストビューアでは `m`、ファイル一覧（プレビュー `P` 用）では `T`: Markdown ファイル（`.md`、`.markdown`）の表示を、整形表示とハイライト付きの元テキストで切り替えます（ファイル一覧では以前 `m` でしたが、`m` は反対のペインへの移動になりました）。Markdown は整形表示で開き、どちらの表示かは枠の左下に出ます。プレビューでは、カーソルを別のファイルに動かしても選んだ表示を保ちます。切り替えるものがないときはステータスラインに `Markdown を表示していない`（英語の画面では `No Markdown shown`）と表示します。
  整形表示では、見出しは `#` を残して強調し（レベル 1〜3 は色付き）、リストは `•` / `◦` / `▪` または番号を付けてネストごとに字下げし、引用には `│` を付けます。表は罫線で囲み、列幅を表示幅で揃えます（ペインより広い表は折り返します）。リンクは下線付きのテキストの後に URL を表示し、画像は `[画像: 代替テキスト]` と表示します。コードブロックは言語に合わせてシンタックスハイライトします。長い行は単語の切れ目（日本語は文字の間。`、` や `。` では行を始めません）で折り返し、リストの字下げや引用の `│` を保ちます。
- `P`: カーソル下のエントリのプレビューを反対側のペインに表示するかを切り替えます。プレビューはカーソルの移動（`j` / `k`、検索など）に追従し、ファイル一覧のキーはそのまま使えます。もう一度 `P` で閉じます。テキストファイルはシンタックスハイライト付きで表示し、先頭 256 KiB だけ読み込みます。フォルダやバイナリファイルでは短い説明を表示します。画像・動画もその場で表示します（動画はサムネイルと情報）。`Enter` のプレビューと同じく裏で読み込むので（その間は「読み込み中…」）、カーソルを速く動かしてもキー操作は止まりません。カーソル前後の画像・動画は先に読み込み、`P` を閉じるまで最大 5 枚（約 128 MB）を保持します。この保持分は `Enter` のプレビューと共有します。画像の上で `Enter` を押すと、画像・動画だけを `j` / `k` で順に見るプレビューに切り替わり、閉じると `P` のプレビューに戻ります。プレビュー中は反対側のペインのカーソルが見えないため、`D` を押してもステータスラインに `先にプレビューを閉じる`（英語の画面では `Close the preview first`）と出すだけで差分は表示しません。
- プレビュー（`Enter`）の `a`: 赤ペン。画像や PDF・Office 文書のページに書き込みます。`h` / `j` / `k` / `l` で赤い枠を動かし、`H` / `J` / `K` / `L` で大きさを変え、`o` で四角と丸を切り替え、`Enter` で確定すると番号（①②③…）を振って短い指示を入力できます。`u` / `U` で戻す／全部消す。マウスが有効なら左ドラッグで線を手書きできます。`s`（または枠が出ていないときの `Enter`）で、元のファイルの横に `<名前>.annotated.png`（ページは `<名前>.p3.annotated.png`）を保存し（書けないフォルダや ssh の接続先のときは起動したフォルダの `.kura/annotations/`）、「`@<パス> を見て、赤で囲んだ所を直して。① …`」を `Y` と同じ仕組みでエージェントに送ります（herdr の外ではクリップボードへ）。元のファイルは書き換えません。`Esc` で抜けます（書き込みがあれば確認）。
- `o`: 選択中のエントリを既定のアプリで開きます（macOS では `open`）。動画を QuickTime で再生する場合などに使います。ファイル一覧・プレビュー中のどちらでも使えます。
  WSL では `wslpath -w` で変換したパスを `explorer.exe` で開きます。環境変数 `KURA_OPENER` を設定すると任意のプログラムで開けます。値は空白で区切られ、`<program> <args...> <path>` の形で実行されます（例: `KURA_OPENER="code -r"` → `code -r <path>`）。
- `e`: 選択中のファイルまたはフォルダをエディタで開きます（`$VISUAL`、未設定なら `$EDITOR`、どちらもなければ `vi`）。値は `KURA_OPENER` と同様に空白で区切られます（例: `EDITOR="code -w"`）。エディタの実行中は kura の画面を抜け、終了すると画面を戻して一覧を再読み込みします。エディタでは編集できない Office 文書（`pptx`・`ppt`・`pptm`・`docx`・`doc`・`docm`・`xlsx`・`xls`・`xlsm`・`odp`・`odt`・`ods`・`key`・`pages`・`numbers`）と PDF は、エディタではなく `o` と同じく既定のアプリで開きます（ステータスラインに `既定のアプリで開いた` と出ます。英語の画面では `Opened with the default app`）。
- `v`: ファイルマネージャモードで現在のエントリを選択／解除します。選択されたエントリは `*` でマークされます。
- `+` / `-`: 下端に入力したパターンに名前が合うファイルに印を付けます／外します（フォルダは `2024-*/` のように末尾に `/` を付けたときだけ。`;` で区切ったときはそれぞれのパターンごと）。`*` は任意の文字、`?` は 1 文字、`[abc]` はそのどれか（`[a-z]`、`[!a]`）、`;` で区切って複数（`*.jpg;*.png`）。`*` だけでファイル全部、`*;*/` で全部に合います。大文字と小文字は macOS と Windows では区別せず、Linux と ssh の接続先では区別します。`*`: フォルダも含めたすべてのエントリの印を反転します。
- `=`: 左右のペインのフォルダを比べ、違うものに両方のペインで印を付けます。比べ方は名前（片方にしか無いもの）・更新日時（新しい方のファイルにも）・大きさ・中身（読んで比べる。ローカルのフォルダどうしだけ、`Esc` で止める）。件数をステータスラインに出し（`左だけ 3、右だけ 2、新しい方 4`）、あとは `c` / `m` で印の付いたものを反対側へコピー・移動できます。比べるのは一覧に出ているそのフォルダ直下のエントリだけで、サブフォルダの中は比べません。
- `{` / `}`: アクティブなペインを狭める／広げます。`_` で左右を同じ幅に戻します。マウスを有効にすれば境界をドラッグもできます（[マウス](#マウス)）。幅は起動中は保たれ、端末の大きさが変わっても割合を保ちます。起動時の値は `[startup] pane_ratio` です。
- `y`: カーソル行またはマークされたすべてのエントリをクリップボードにコピーします。
- `p`: コピーしたエントリを現在のフォルダに貼り付けます。
- `c` / `F5`: カーソル行またはマークされたすべてのエントリを、反対のペインが開いているフォルダへ確認なしでコピーします。`m` / `F6`: 同じく移動します。同じ名前があるときだけ、`p` と同じダイアログ（上書き・スキップ・両方残す）で尋ねます。同じファイルシステムの中の移動は名前の付け替え（rename）で、ファイルシステムをまたぐときやローカルと ssh の接続先の間（接続先どうしも）は、コピーしてから元を消します。元を消すのはコピーが全部成功した項目だけです（フォルダは中身が全部コピーできたときだけ）。結果はステータスラインに出し（`3 件を ~/proj/docs へ移動`、失敗があれば最初の失敗と `(移動 2・失敗 1)`。英語の画面では `Moved 3 item(s) to ~/proj/docs` と `(moved 2, failed 1)`）、両方のペインを読み直して印を外します。両方のペインが同じフォルダのときは `元と先が同じ`（英語の画面では `Source and destination are the same`）と出すだけで何もせず、フォルダを自分自身の中へコピー・移動しようとしたときも断ります。プレビュー（`P`）が反対のペインを覆っているあいだは、`D` と同じく `先にプレビューを閉じる` と出すだけで何もしません。ssh の接続先との間の移動では、進み具合を `移動中 1/2 …`（英語の画面では `Moving 1/2 …`）と出します。コピーと移動はバックグラウンドで進みます。その間も kura は使え、ステータスラインに進み具合が出ます（`コピー中 2/5 IMG_0123.jpg  Esc: 止める`）。途中で始めた別のコピーは順番を待ち、ファイル一覧で `Esc` を押すと実行中のものが止まります（[ドキュメント](https://hanafsky.com/Kura/ja/docs/keys/#copy-in-progress)）。
- `<`: 反対のペインのフォルダを現在のペインで開きます（取り込む）。`>`: 現在のペインのフォルダを反対のペインで開きます（送る）。どちらもフォーカスは動かず、移ったペインのカーソルは相手のカーソルと同じエントリに合わせます（そのエントリが表示されていなければ先頭）。ssh の接続先のフォルダは同じ接続のまま開きます。移動はそのペインの履歴に入るので、`Ctrl-o` で戻れます。両方のペインがすでに同じフォルダなら `すでに同じフォルダ`（英語の画面では `Already in the same directory`）と出すだけです。プレビュー（`P`）が反対のペインを覆っているあいだは、`c` / `m` と同じく `先にプレビューを閉じる` と出すだけです。
- `Y`: カーソル行またはマークされたすべてのエントリを、Claude Code などのコーディングエージェント向けの `@path` 形式でシステムのクリップボードにコピーします（例: `@src/main.rs @"docs/my notes.md"`）。パスは kura を起動したフォルダからの相対パスで（その外にあるパスは絶対パス）、空白で区切られます。スペースを含むパスは `@"..."` のように引用符で囲みます。
  書き込みは OSC 52 エスケープシーケンスで行います（tmux・herdr・ssh 越しでも届きます）。kura からは端末が OSC 52 を受け付けたか判別できないため、`pbcopy`（macOS）、`wl-copy` / `xclip`（Linux）、`clip.exe`（WSL）にも書き込みます。ただし ssh 越し（`SSH_CONNECTION` / `SSH_TTY` / `SSH_CLIENT` のいずれかが設定されている）では OSC 52 だけを使います。tmux 内では `~/.tmux.conf` に `set -g set-clipboard on` を設定してください。`KURA_CLIPBOARD` には `auto`（既定。上記の動作）・`osc52`（OSC 52 のみ）・`native`（ネイティブのツールのみ）を指定できます。`KURA_AT_PATH=absolute` で常に絶対パスにします。
  [herdr](https://herdr.dev) の中（`HERDR_ENV=1` かつ `HERDR_SOCKET_PATH` あり）では、クリップボードの代わりに herdr のソケット経由でエージェントのペインへ入力します。末尾に空白を付け、Enter は押しません。送り先は kura と同じワークスペースにある、kura 自身以外のエージェントのペインです。複数あるときはダイアログで選びます（`j`/`k`、`Enter`: 送る、`Esc` / `q`: 取り消し）。パスは送り先エージェントの作業フォルダからの相対パスになります。エージェントのペインが無ければ上記のとおりクリップボードにコピーします。Herdr.app（herdr-core、`hc`）の中ではクリップボードを使います。
- `M`: 現在のペインで、git の変更があるエントリ（とそれを含むフォルダ）だけを表示するかを切り替えます。
- `.`: 現在のペインで隠しファイル（`.` で始まる名前）を表示するかを切り替えます（既定は表示）。隠している間はペインのタイトルに `[隠しなし]` と表示します。
- `i`: 現在のペインで、`.gitignore` などで git に無視されるエントリを隠すかを切り替えます（git リポジトリ内でのみ有効）。有効な間はペインのタイトルに `[無視なし]` と表示します。判定はフォルダの読み込み時に取得した git status（`--ignored`）を使い、切り替えのたびに git を起動しません。無視されたフォルダ（`target/` など）の中に入ったときは、中身がすべて無視対象なので何も隠しません。`.git` は無視対象ではないため `i` では隠れません（`.` で隠せます）。
- `|`: 現在のペインで、パターン（書き方は `+` と同じ）に名前が合うエントリとフォルダだけを表示します。ペインのタイトルに `[絞り込み: *.jpg]` と表示し、空のパターンで解除します。別のフォルダへ移っても絞り込みは続きます。
  `.`・`i`・`M`・`|` は組み合わせて使えます。フィルタで隠れたエントリのマークは外れ、操作の対象になりません。
- `L`: 現在のペインで、各行の右にサイズと更新日時の列を出すかを切り替えます（既定は出さない）。サイズは `4.2K`・`13M` のように短く表し（フォルダは `-`）、更新日時は今年なら `11-30 09:56`、それより前なら `2025-03-14` の形です。ペインの幅が狭いときは名前を優先し、日時、次にサイズを省きます。ssh の接続先では、一覧を読んだときの値を出します。
- `D`: 左右のペインのカーソル下のファイル同士の差分（`git diff --no-index`）を表示します。main のチェックアウトとエージェントの worktree にある同じファイルを比べる、といった使い方を想定しています。削除行は赤、追加行は緑、ハンクの見出し（`@@`）はシアンで表示します。テキストビューアと同じく `j` / `k`、`↓` / `↑`、数値プレフィックス、`gg` / `G`、`Home` / `End`、`PageDown` / `PageUp`、`Ctrl-f` / `Ctrl-b` / `Ctrl-d` / `Ctrl-u` でスクロールでき、`Enter`・`q`・`Esc` でファイル一覧に戻ります。アクティブなペインのカーソルだけが git リポジトリ内のファイルを指している場合（反対側のカーソルがフォルダの場合など）や、左右がリポジトリ内の同じファイルを指している場合（起動直後など）は、そのファイルの `HEAD` との差分（`git diff HEAD`）を表示します。アクティブ側のカーソルがフォルダを指している、左右がリポジトリ外の同じファイルを指している、差分がない、といった理由で表示できない場合は、ステータスラインに理由を表示します。
- `/`: 検索モードに入ります。クエリを入力すると、ファイルリスト内の一致するエントリ（大文字小文字を区別しない部分一致）にジャンプします。カーソル位置から一覧全体を探し、末尾まで行くと先頭に戻ります。EnterまたはEscで検索を終了します。ローマ字でも日本語の名前に当たります（migemo）。`kaigi` で `かいぎ.txt` や `カイギ.md` に、[cmigemo](https://github.com/koron/cmigemo) が入っていれば `会議資料.pptx` にも当たります。下の `[search] migemo` を参照。
- `n` / `N`: 最後に検索した語の次／前の一致へ移動します（末尾・先頭で折り返します）。
- `R`: 左右のペインをディスクから読み直します（カーソルとマークは同じファイルに残ります）。`KURA_WATCH=off` のときや、変更を取りこぼしたときに使います。
- `A`: コーディングエージェント（Claude Code）が変更したファイルの一覧を、現在のペインに新しい順で表示します（[エージェントが変更したファイル](#エージェントが変更したファイル) を参照）。一覧では `j` / `k` または `↓` / `↑`（数字プレフィックス付きも可）、`gg` / `G` または `Home` / `End`、`PageDown` / `PageUp` で移動し、`Enter` でそのファイルのフォルダへ移動してカーソルを合わせ（一覧は閉じます）、`e` でエディタで開き（Office 文書と PDF は、ファイル一覧の `e` と同じく既定のアプリで開きます）、`Y` でファイル一覧の `Y` と同じく `@path` としてコピーし、`R` でログを読み直し、`Tab` で自分の操作の一覧に切り替え（[自分の操作を AI に伝える](#自分の操作を-ai-に伝えるkura-log)を参照）、`A`・`q`・`Esc` でファイル一覧に戻ります。
- `W`: 現在のペインのリポジトリの git worktree の一覧（`git worktree list --porcelain`）を現在のペインに表示します。各行にはブランチ（または `(detached …)`）とパス、さらに Herdr / Herdr.app（`hc`）の中では作業フォルダがその worktree にあるエージェントを表示し、ペインが今いる worktree に `*` を付けます。Herdr.app では `hc ls` が起動時のフォルダを返すため、起動後に `cd` したエージェントは起動したフォルダの worktree に表示されます（そこが worktree でなければ表示されません）。一覧では `j` / `k` または `↓` / `↑`（数字プレフィックス付きも可）と `gg` / `G` で移動し、`Enter` でその worktree を現在のペインで開き（一覧は閉じます）、`R` で読み直し、`W`・`q`・`Esc` でファイル一覧に戻ります。git リポジトリの外ではその旨をステータスラインに表示します。
- `Ctrl-r`: 設定ファイルを読み直します（[設定ファイル](#設定ファイル)を参照）。
- `Ctrl-o` / `Ctrl-i`（または `Tab`）: 現在のペインが表示したフォルダを、Web ブラウザのように戻る／進む（端末では `Ctrl-i` と `Tab` は同じキーです）。履歴はペインごとに最大 100 件で、ローカルも ssh の接続先も入り、kura を終了するまで覚えています。戻った位置から別のフォルダへ移ると、その先の履歴は捨てます。消えたローカルのフォルダは飛ばします。前に数字を付けるとその回数だけ戻り／進み（`3` の後に `Ctrl-o` など）、端ではステータスラインに `これより前のフォルダがない` / `これより後のフォルダがない`（英語の画面では `No older directory` / `No newer directory`）と出ます。
- `H`: 現在のペインのフォルダの履歴を新しい順に現在のペインに並べ、ペインが今いる位置に `*` を付けます。ssh の接続先は `host:/path`、ホームは `~` で表示し、消えたローカルのフォルダは薄く `(消えた)` 付きで表示します。一覧では `j` / `k` または `↓` / `↑`（数字プレフィックス付きも可）、`gg` / `G` または `Home` / `End` で移動し、`Enter` でそこへ移り（`Ctrl-o` / `Ctrl-i` をその回数押したのと同じで、先の履歴は残ります。切断済みの接続先には接続し直します）、`H`・`q`・`Esc` でファイル一覧に戻ります。開けないフォルダはステータスラインにエラーを出します。
- `b`: 現在のペインのフォルダをお気に入りに登録します。登録済みなら解除します。ステータスラインに `お気に入りに登録: ~/foo` / `お気に入りから外した: ~/foo`（英語の画面では `Bookmarked ~/foo` / `Removed bookmark ~/foo`）と出ます。ssh の接続先のフォルダも登録できます（[お気に入り](#お気に入り) を参照）。
- `B`: お気に入りを登録した順に現在のペインに並べ、ペインが今いるフォルダに `*` を付けます。表示は `H` の一覧と同じです（`host:/path`、ホームは `~`、消えたローカルのフォルダは薄く `(消えた)` 付き）。一覧では `j` / `k` または `↓` / `↑`（数字プレフィックス付きも可）、`gg` / `G` または `Home` / `End` で移動し、`Enter` でそこへ移り（切断済みの接続先には接続し直します）、`d` で選んでいるお気に入りを消し、`B`・`q`・`Esc` でファイル一覧に戻ります。開けないフォルダはステータスラインにエラーを出します。
- `z`: [zoxide](https://github.com/ajeetdsouza/zoxide) が覚えているフォルダ（`zoxide query --list --score`）をスコアの高い順に現在のペインに並べます。`H` の一覧と同じく、ペインが今いるフォルダに `*` を付け、消えたローカルのフォルダは薄く `(消えた)` 付きで表示します。文字を打つと絞り込みます。スペースで区切った語がすべてパスに含まれるものを、大文字小文字を区別せずに残し（`/` と同じくローマ字で日本語の名前にも当たります）、`Backspace` で 1 文字戻します。文字は入力に使うので、`↓` / `↑` または `Ctrl-n` / `Ctrl-p`（と `Home` / `End`）で移動し、`Enter` でそこへ移り、`Esc` でファイル一覧に戻ります。zoxide が無ければステータスラインに `zoxide が見つからない` と出ます。移動したフォルダを `zoxide add` に渡すには `[general] zoxide_add = true` か `KURA_ZOXIDE_ADD=true` にします（既定は渡さない。ローカルのフォルダだけで、自分で移動したときだけ。`kura msg` で頼まれた移動は渡しません）。
- `S`: `~/.ssh/config` の ssh の接続先を現在のペインに並べ、選んだ接続先を SFTP でそのペインに開きます。先頭の行 `Local` でローカルに戻ります（[ssh の接続先](#ssh-の接続先) を参照）。一覧では `j` / `k` または `↓` / `↑`、`gg` / `G` または `Home` / `End` で移動し、`Enter` で開き、`S`・`q`・`Esc` でファイル一覧に戻ります。
- `:`: 設定ファイルの[外部コマンド](#外部コマンド)を今のペインに一覧で出します。`j` / `k` で動き、`Enter` で実行、`:`・`q`・`Esc` でファイル一覧に戻ります。
- `r`: 選択中のファイル名を変更します。下部にリネーム用プロンプトが表示されます。
- `E`: まとめて名前を変えます。印を付けた項目（無ければ一覧の全部）の名前を 1 行 1 つで `$VISUAL` / `$EDITOR` に開くので、書き換えて保存して閉じてください。変更の一覧を見せ、`y` で名前を変えます。入れ替えや循環もでき、上書きはしません。行数が変わった、空行、`/`、重複、別の項目と同じ名前のときは何も変えません。ssh の接続先でも使えます。
- `F`: 現在のフォルダに新しいフォルダを作ります。下部に名前を入れて `Enter`（`Esc` でやめる）。
- `u`: kura が行ったファイル操作（`c`・`m`・`p`・`r`・`E`・`F`・`x` と AI の計画）を、直近から順に取り消します。何を取り消すかを 1 行で見せ、`y` で実行します。移動と名前の変更は元に戻し、コピーと作ったフォルダはゴミ箱へ（作ってから変わっていたら断ります）、ゴミ箱へ移したものは Linux と Windows では戻します（macOS では Finder の「戻す」を使ってください）。記録は kura の起動中だけ、直近 100 件です。
- `s`: ソートモードを開き、ポップアップで最終更新日、作成日、ファイル容量、名前順、拡張子順を選択できます。更新日・作成日は古い順、容量は大きい順です。拡張子順は最後の `.` より後ろ（大文字と小文字は区別しない）で並べ、同じ拡張子の中は名前順です。拡張子の無いファイル（`.gitignore` のように `.` で始まるだけの名前を含む）は先頭にまとめます。`逆順: オン/オフ` の行（またはポップアップの中で `r`）で逆順に切り替え、最後の行の `フォルダを先に: オン/オフ` でフォルダを先に並べるかを切り替えます（既定はオン）。逆順はフォルダとファイルの中でそれぞれ効きます。並べ方と逆順の設定はペインごとに保たれ、別のフォルダに移っても変わりません。ペインのタイトルの右端に、今の並べ方と向きを `mtime ↓`（新しい順）のように出します。`↑` は昇順（A→Z、古い→新しい、小さい→大きい）、`↓` は降順です。
- `x`: カーソル行またはマークされたすべてのエントリを OS のゴミ箱へ移します。確認ダイアログが表示されます（`y` で実行、`n` / `Esc` / `Enter` / `q` で取り消し）。ゴミ箱が使えない環境（WSL や一部の Linux など）ではステータスラインにエラーを表示し、削除は行いません。
  kura からゴミ箱の一覧表示や復元はできません。macOS では Finder でゴミ箱を開き、項目をドラッグして戻してください（「戻す」が表示される場合はそれも使えます）。
- `x` は、ゴミ箱の無い ssh の接続先では `X` と同じ完全削除の確認を出します（ダイアログに `<host> にはゴミ箱がない` と出ます）。
- `X`: カーソル行またはマークされたすべてのエントリをディスクから完全に削除します。「完全に削除する確認」ダイアログで確認します。元に戻せません。
- `?`: 今のモードで効くキーを、[設定ファイル](#設定ファイル) の変更を反映して一覧で出します（キー・操作名・動作。`j` / `k` で動き、`?` / `q` / `Esc` で戻る）。
- `q`: アプリケーションを終了します（ファイル一覧では `P` のプレビューを出している時も同じ）。テキストビューアと `Enter` のプレビューでは、終了せずにファイル一覧に戻ります。

### マウス

マウスは既定では使いません（今までどおり、端末のドラッグで文字を選べます）。`[general] mouse = true` か `KURA_MOUSE=on` で使えるようになります（`{` / `}` / `_` での幅の変更はどちらでも使えます）。

- ファイル一覧をクリックすると、そのペインをアクティブにしてカーソルをその行へ動かします。ダブルクリックは `Enter` と同じです。一覧（`A`・`W`・`S`・`H`・`B`・`z`・`:`・`=`・並べ替えのメニュー・`Y` の送り先・計画の手順）では、クリックで行を選び、ダブルクリックは `Enter` と同じです。ただし計画の承認画面と `Y` の送り先では選ぶだけです。
- ホイールは、下にあるファイル一覧のカーソルを 1 行動かし（アクティブなペインは変わらない。`[general] wheel_rows` で変えられる）、ほかの一覧も動かし、テキストビューアと差分をスクロールします。`Enter` のプレビューでは次／前のファイル（PDF・Office 文書ではページ）、`P` のプレビューの上では次／前のエントリです。こちらは 150ms 以内に続いたホイールを 1 回として扱うので、トラックパッドのひと振りで何枚も飛びません。
- ペインの境界をドラッグすると左右の幅が変わります（どちらも 12 桁より狭くはならない）。
- エントリ（印があれば印の付いたもの）を反対のペインへドラッグして離すと、そこへコピーか移動できます（[ドラッグ＆ドロップ](#ドラッグドロップ)を参照）。短い動きはクリックのままです。
- 名前の入力中と、確認のダイアログが出ているあいだは何もしません。

kura がマウスを使っているあいだは、ドラッグは文字の選択ではなく kura に届きます。`Shift` を押しながらドラッグすれば文字を選べます（kitty・WezTerm・Alacritty・Ghostty・GNOME Terminal・Windows Terminal など多くの端末）。macOS では iTerm2 は `Option`、Terminal.app は `Fn` です。`KURA_MOUSE=off` でその回だけ無効にもできます。

### ドラッグ＆ドロップ

Finder などからファイルを kura の窓に落とすと、端末がそのパスを貼り付け、kura がアクティブなペインのフォルダへコピーする（`c` / `Enter`、既定）か、移動する（`m`）か、やめる（`Esc`）かを聞きます。窓のどこに落としたかは kura には分からないので、`h` / `l`（`←` / `→`、ペインのクリックでも）で落とし先を反対のペインに切り替えられます（落とし先の枠が光ります）。動きは `c` / `m` と同じで、同じ名前があれば聞き、`u` で取り消せ、`kura log` に残り、ssh の接続先ならアップロードになります。貼り付けをドロップとみなすのは中のパスがすべて実在するときだけで、名前の入力中の貼り付けは文字として入ります。Ghostty・iTerm2・Terminal.app・kitty・WezTerm などほとんどの端末がドロップしたファイルのパスを貼り付け、herdr もそれを kura に渡します（0.9.5 で確認）。Herdr.app でも、Finder からのファイル・フォルダのドロップと、ペイン間のドラッグを確認しています。kura から他のアプリへのドラッグは、まだできません。
`herdr --remote` で接続先に届くのは画像ファイル 1 つだけのときで、herdr には画像のドロップの既知の不具合もあります。ドキュメントの[ドラッグ＆ドロップ](https://hanafsky.com/Kura/ja/docs/keys/#drop)を参照してください。

## カラーマップ

- **青**: フォルダ
- **赤**: 隠しアイテム（`.`で始まるファイル・フォルダ）
- **緑**: 実行可能ファイル
- その他: 標準色
- **灰色の背景・太字**: 直近 10 秒以内に変更されたもの（kura 以外のプログラム、たとえばコーディングエージェントによる変更も含む）
- **下線**: kura の起動後に変更されたもの

git リポジトリ内では、各名前の前にステータス記号を表示します：`M` 変更、`A` 追加、`D` 削除（削除済みファイルは行がないため、親フォルダに `+` が付きます）、`R` 名前変更、`U` コンフリクト、`?` 未追跡、`!` 無視、`+` 配下に変更があるフォルダ。現在のブランチ名はステータスラインに表示します。状態は一覧を読み直すたび（移動・貼り付け・削除・リネーム、ファイル監視による変更検知）に取得し直します。

## 使用方法

```bash
cargo run
```

動画プレビューと HEIC/AVIF 画像の表示には `ffmpeg` が必要です（[ffmpeg（任意）](#ffmpeg任意) を参照）。PDF と Office 文書には poppler と LibreOffice が必要です（[PDF と Office 文書（任意）](#pdf-と-office-文書任意) を参照）。

画像の表示方式は自動判定され、プレビュー下部に表示されます。強制したい場合は環境変数 `KURA_IMAGE_PROTOCOL` に `kitty` / `sixel` / `iterm2` / `halfblocks` を指定してください。端末が文字のピクセルサイズを教えてくれないときは、ハーフブロックで表示し、下部にその旨を出します。ペインの大きさを変えると直ります。`KURA_CELL_SIZE`（例 `12x32`）で指定することもできます。herdr のプラグインで開いたペインがこれに当たります（herdr 0.9.5 は、最初にリサイズするまでピクセルサイズを渡しません）。プラグインのペインは herdr サーバの環境を引き継ぐので、`KURA_CELL_SIZE` はシェルの設定で export してから、サーバを起動し直してください（`herdr server stop` のあと `herdr`）。popup はそれだけでは大きさを変えられないので、端末のウィンドウの大きさを変えるか、`KURA_CELL_SIZE` を使ってください。Windows Terminal は Sixel の画像を 10x20 の仮想セルで描くため、Kitty の画像プロトコルの端末より粗く見えます。

### 設定ファイル

kura は起動時に、`$XDG_CONFIG_HOME/kura/config.toml`（`~/.config/kura/config.toml`）、または `KURA_CONFIG` で指定したファイルを読みます。無ければ既定値で動きます。ファイル一覧で `Ctrl-r`（`reload_config`）を押すと読み直します。誤りのあるファイルは使わず、`[ai]`・`opener` の変更や外部コマンドの追加・変更は先に一覧を出して `y` のときだけ使います。誤りがあっても kura は止まらず、その項目だけ既定値にして、最初の誤りを行番号付きでステータスラインに出します（`config.toml:12: keys.filer.c: 知らない操作 "copy_everything" (ほか 2 件)`。英語の画面では `config.toml:12: keys.filer.c: unknown action "copy_everything" (+2 more)`）。詳しくはサイトの [設定ファイル](https://hanafsky.com/Kura/ja/docs/config/) のページを参照してください。

```toml
[general]
opener = "code -r"
watch = "poll"
input_source = "off"

[preview]
image_protocol = "kitty"

[agent]
send_confirm = "always"

[startup]
sort = "mtime"
reverse = true
hidden = false
columns = true

[keys.filer]
"Q" = "quit"
"q" = "none"
"ctrl-n" = "move_down"
"F2" = "rename_start"

[keys.viewer]
"space" = "page_down"
```

| 設定 | 値 | 環境変数 |
| --- | --- | --- |
| `[general] opener` | コマンド（例 `"code -r"`） | `KURA_OPENER` |
| `[general] watch` | `"native"`（既定） · `"poll"` · `"off"` | `KURA_WATCH` |
| `[general] input_source` | macOS の入力ソースの ID（既定 `"com.apple.keylayout.ABC"`）、切り替えないなら `"off"` | — |
| `[general] lang` | 画面の言語：`"auto"`（既定。`LC_ALL` / `LC_MESSAGES` / `LANG` が `ja` で始まれば日本語） · `"en"` · `"ja"` | `KURA_LANG` |
| `[general] mouse` | `false`（既定。端末のドラッグで文字を選べる） · `true`：kura でクリック・ホイール・ドラッグを使う（環境変数は `on` / `off`） | `KURA_MOUSE` |
| `[general] wheel_rows` | ホイール 1 回で一覧・テキストビューア・差分が動く行数、`1` から `20`（既定 `1`） | — |
| `[general] zoxide_add` | `false`（既定） · `true`：移動したフォルダを `zoxide add` に渡す（環境変数は `true` / `false`） | `KURA_ZOXIDE_ADD` |
| `[search] migemo` | `"auto"`（既定。かなと、cmigemo があれば漢字も） · `"kana"` · `"off"`：`/` でローマ字で日本語の名前を探す | `KURA_MIGEMO` |
| `[search] migemo_dict` | cmigemo の辞書（既定は Homebrew や Linux のパッケージが置く場所を探す） | `KURA_MIGEMO_DICT` |
| `[preview] image_protocol` | `"auto"`（既定） · `"kitty"` · `"sixel"` · `"iterm2"` · `"halfblocks"` | `KURA_IMAGE_PROTOCOL` |
| `[preview] cell_size` | `"12x32"`（ピクセル） | `KURA_CELL_SIZE` |
| `[preview] remote_max_size` | プレビューのために ssh の接続先から取ってくるファイルの上限：`"64MiB"`（既定）、`"200MB"`、またはバイト数（0 より大きい値） | — |
| `[preview] fullscreen` | `false`（既定） · `true`：画像・動画・文書のプレビューを全画面で開く（`f` で切り替え） | — |
| `[preview] herdr_zoom` | `true`（既定） · `false`：herdr の中で、全画面のプレビューのときに kura のペインを拡大しない | — |
| `[agent] clipboard` | `"auto"`（既定） · `"osc52"` · `"native"` | `KURA_CLIPBOARD` |
| `[agent] at_path` | `"relative"`（既定） · `"absolute"` | `KURA_AT_PATH` |
| `[agent] send_confirm` | `"auto"`（既定） · `"always"` | `KURA_SEND_CONFIRM` |
| `[agent] log` | パス（`~/` はホーム）。フックも同じファイルに書くこと | `KURA_AGENT_LOG` |
| `[agent] on_done` | herdr / Herdr.app のエージェントが作業を終えたとき：`"notify"`（既定） · `"open_changes"`（`A` の一覧も開く） · `"off"` | — |
| `[ai] allow` / `deny` | フォルダ / パターンのリスト（ssh は `"host:/path"`）。[AI と安全](#ai-と安全)を参照 | — |
| `[ai] claude_settings` | `true`（既定） · `false`：Claude Code の `Read(...)` の禁止も使う | — |
| `[log] human_changes` | `true`（既定） · `false`：ファイルへの自分の操作を AI 向けに記録する（`kura log`）。[自分の操作を AI に伝える](#自分の操作を-ai-に伝えるkura-log)を参照 | — |
| `[log] private` | その記録に書かない場所のリスト（`[ai] deny` と同じ書き方） | — |
| `[log] keep_days` / `keep_lines` | 記録を残す長さ：`7` 日 / `10000` 行（既定） | — |
| `[startup] sort` | `"name"` · `"ext"` · `"size"` · `"mtime"` · `"ctime"`（未設定なら名前のバイト順） | — |
| `[startup] reverse` / `dirs_first` / `hidden` / `columns` | `true` / `false`（既定は `false` / `true` / `true` / `false`） | — |
| `[startup] pane_ratio` | 左ペインの幅（パーセント）、`10` から `90`（既定 `50`） | — |

環境変数が設定されていれば（空でなければ）、ファイルより環境変数が優先します。

`[keys.<モード>]` で、キーを操作に割り当てるか、`"none"` で割り当てを外します。書いていないキーは既定のままです。キーは `"a"`、`"A"`、`"<"`、`"ctrl-o"`、`"F5"`、`"enter"`、`"esc"`、`"tab"`、`"space"`、`"pagedown"` などと書きます（`Ctrl-i` は `"tab"` として届きます）。ファイルに書いたキーは、そのモードの既定より優先し、`q`、`G`、`gg` の `g`、回数の数字よりも優先します。回数は掛かります（`"J" = "move_down"` なら `3J`）。モードごとに独立で、割り当てられるのは下の表の操作だけです。ダイアログ、文字の入力中、キーのヘルプのキーは変えられません。`?` で今効いているキーを一覧できます。

| モード（`[keys.<モード>]`） | 操作 |
| --- | --- |
| `filer` （ファイル一覧） | `quit` `move_down` `move_up` `page_down` `page_up` `go_top` `go_bottom` `move_left` `move_right` `open` `open_external` `open_editor` `toggle_mark` `mark_pattern` `unmark_pattern` `invert_marks` `mask` `compare_dirs` `visual_start` `yank` `paste` `copy_to_other` `move_to_other` `sync_from_other` `sync_to_other` `copy_at_paths` `delete` `delete_permanent` `rename_start` `bulk_rename` `search_start` `search_next` `search_prev` `sort_menu` `toggle_git_filter` `toggle_hidden` `toggle_ignored` `toggle_columns` `diff` `toggle_text_preview` `toggle_markdown` `refresh` `toggle_agent_changes` `toggle_worktrees` `toggle_hosts` `history_back` `history_forward` `toggle_history` `toggle_bookmark` `toggle_bookmarks` `zoxide` `make_dir_start` `undo` `command_menu` `reload_config` `narrow_pane` `widen_pane` `equal_panes` `cancel_task` `help` |
| `visual` （`V`） | `quit` `move_down` `move_up` `back` `help` |
| `viewer` （テキストビューア） | `quit` `move_down` `move_up` `page_down` `page_up` `half_page_down` `half_page_up` `go_top` `go_bottom` `toggle_markdown` `back` `help` |
| `diff` （`D`） | `quit` `move_down` `move_up` `page_down` `page_up` `half_page_down` `half_page_up` `go_top` `go_bottom` `back` `help` |
| `preview` （メディアで `Enter`） | `quit` `move_down` `move_up` `page_down` `page_up` `go_top` `go_bottom` `open_external` `annotate` `toggle_fullscreen` `narrow_pane` `widen_pane` `equal_panes` `back` `help` |
| `changes` （`A`） | `quit` `move_down` `move_up` `page_down` `page_up` `go_top` `go_bottom` `open` `open_editor` `copy_at_paths` `refresh` `toggle_agent_changes` `toggle_my_changes` `back` `help` |
| `my_changes` （`A` の中で `Tab`） | `quit` `move_down` `move_up` `page_down` `page_up` `go_top` `go_bottom` `open` `refresh` `toggle_agent_changes` `toggle_my_changes` `toggle_private` `back` `help` |
| `worktrees` （`W`） | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `refresh` `toggle_worktrees` `back` `help` |
| `hosts` （`S`） | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `toggle_hosts` `back` `help` |
| `history` （`H`） | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `toggle_history` `back` `help` |
| `bookmarks` （`B`） | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `toggle_bookmarks` `remove_bookmark` `back` `help` |
| `commands` （`:`） | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `command_menu` `back` `help` |
| `sort` （`s`） | `quit` `move_down` `move_up` `sort_confirm` `sort_reverse` `back` `help` |
| `compare` （`=`） | `quit` `move_down` `move_up` `go_top` `go_bottom` `open` `compare_dirs` `compare_names` `compare_times` `compare_sizes` `compare_contents` `back` `help` |

#### 外部コマンド

`[[commands]]` で自分のコマンドを登録し、ファイル一覧で `key` のキーを押すか、メニュー（`:`）から実行します。`run` は決してシェルに渡しません。文字列なら空白で区切って引数にし（`'...'` と `"..."` の中の空白は区切らない）、配列なら要素がそのまま引数です。置き換え記号は引数ごとに置き換えるので、空白や引用符の入った名前も 1 つの引数のままです。記号：`{file}`（カーソルのエントリ）、`{files}`（印を付けたエントリ、無ければカーソルのエントリ。1 つずつ別の引数）、`{dir}`、`{other_dir}`・`{other_file}`（反対のペインのフォルダとエントリ）、`{name}`、`{stem}`、`{ext}`。`{{` / `}}` は波括弧そのもの。同じパスを `KURA_FILE`、`KURA_FILES`（1 行に 1 つ）、`KURA_DIR`、`KURA_OTHER_DIR`、`KURA_OTHER_FILE` でも渡します。シェルが要るときは `run = ["sh", "-c", "..."]` と書いてそこで読みます。`mode = "terminal"`（既定）は画面をコマンドに渡し、終わったら戻ります。Enter を待つのは失敗したときだけです（`wait = "on_error"`。`"always"` / `"never"` も選べる）。`"background"` は入力なしで裏で実行し、結果をステータスラインに出します（動いている間に終了しようとすると確かめます）。今のペインのフォルダで実行し、終わったら両方のペインを読み直します。ssh の接続先のペインでは実行しません（`remote = "refuse"`）。`ai = true`（`mode = "background"` のときだけ書ける）を付けたコマンドだけは、AI が `kura msg run <name>` で実行できます（`run` で使うパスだけを渡し、AI ガードで検査）。詳しくはサイトの [設定ファイル](https://hanafsky.com/Kura/ja/docs/config/#external-commands) のページを参照してください。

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
```

#### AI に設定を書いてもらう

コーディングエージェントに「jpg を選んで z を押したら縮小版を作って」のように普通の言葉で頼めば、設定ファイルを書いてもらえます。`kura agent-guide` は AI 向けの説明（すべての設定・操作名・置き換え記号、`[ai]` のルール、例）を出し、`kura agent-guide --install claude` はそれを Claude Code の skill として入れます（`~/.claude/skills/kura-config/SKILL.md`。`--project` で `./.claude/skills`。内容の違うファイルが既にあれば `--force` を付けない限り上書きしません）。`kura config check [FILE]` はすべての誤りを `ファイル:行: 項目: 理由` で出し、誤りがあれば終了コード 1 です（スクリプト向けに `--json`）。`kura config schema` は JSON Schema を、`kura config path` は kura が読むファイルを出します。`config` という名前のフォルダを開くときは `kura ./config` と書きます。詳しくはサイトの [AI に設定を書いてもらう](https://hanafsky.com/Kura/ja/docs/ai-config/) を参照してください。

### コマンドライン引数

```
kura [OPTIONS] [LEFT] [RIGHT]
```

- `LEFT` / `RIGHT`: 左右のペインで開くフォルダ。1つだけ指定すると左ペインに使われます。省略したペインは現在のフォルダで開きます。
- `--last-dir-path <FILE>`: 終了時に、アクティブなペインのフォルダを `FILE` に書き出します（下記参照）。
- `--private`: プライベートモード。自分の操作を何も記録しません（[自分の操作を AI に伝える](#自分の操作を-ai-に伝えるkura-log)を参照）。`KURA_LOG=off` でも同じです。
- `-h`, `--help` / `-V`, `--version`

### 終了時にフォルダを移動する（cd-on-exit）

プログラムからは親シェルの現在のフォルダを変えられないため、ラッパー関数を使います。`--last-dir-path` を付けて kura を起動し、終了時にアクティブだったフォルダへ `cd` します。

```bash
# ~/.bashrc または ~/.zshrc
k() {
    local tmp dir
    tmp="$(mktemp)" || return
    command kura --last-dir-path "$tmp" "$@"
    dir="$(cat -- "$tmp")"
    rm -f -- "$tmp"
    if [ -n "$dir" ] && [ -d "$dir" ] && [ "$dir" != "$PWD" ]; then
        cd -- "$dir" || return
    fi
}
```

```fish
# ~/.config/fish/functions/k.fish
function k
    set -l tmp (mktemp); or return
    command kura --last-dir-path $tmp $argv
    set -l dir (cat -- $tmp)
    rm -f -- $tmp
    if test -n "$dir"; and test -d "$dir"; and test "$dir" != "$PWD"
        cd $dir
    end
end
```

### ファイル監視

左右のペインが表示しているフォルダを監視し、ファイルが変わると一覧を自動で更新します（カーソルとマークは同じファイルに残ります）。方式は環境変数 `KURA_WATCH` で選べます。

- 未設定：OS のファイルイベント
- `poll`：1 秒ごとに読み直す。イベントが届かないファイルシステム（WSL2 の `/mnt/c`、ネットワークドライブなど）向け
- `off`：監視しない（`R` で手動で読み直せます）

### エージェントが変更したファイル

`A` で、Claude Code のセッションが編集したファイルを一覧できます。kura だけではこれを知ることができないため、`PostToolUse` フックで、エージェントが編集したファイル（`Edit`・`Write`・`NotebookEdit`）の絶対パスを 1 行ずつログに追記し、kura がそのログを読みます。フックは `~/.claude/settings.json`（すべてのプロジェクト）か、プロジェクトの `.claude/settings.json` に追加します。[`jq`](https://jqlang.org/)（`brew install jq`、`apt install jq`、Windows は `winget install jqlang.jq`）と POSIX シェルが必要です。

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

- ログは `$XDG_STATE_HOME/kura/agent-changes.log`、既定では `~/.local/state/kura/agent-changes.log` です。すべてのプロジェクトで 1 つのファイルを使い、未追跡ファイルとして見えないようにプロジェクトの外に置きます。別のファイルを使うには `KURA_AGENT_LOG` を設定します。フックと kura の両方から同じ値が見えるようにしてください。
- kura は、起動したフォルダの配下にあるファイルだけを、新しい順に重複なく表示します。ログは末尾の 1 MiB だけを読みます。最初からやり直すときはファイルを削除してください。
- 一覧を開いている間はログを監視するので（`KURA_WATCH=off` のときを除く。そのときは `R`）、新しい編集は自動で一覧に加わります。10 秒以内に変更されたファイルと、kura の起動後に変更されたファイルは、ファイル一覧と同じように強調されます。
- 存在しなくなったファイルは一覧に残り、薄い色で `(削除済み)` と表示されます。`Enter` を押すと、そのファイルがあったフォルダへ移動します。
- 記録されるのはファイル編集ツールによる変更だけです。エージェントが実行したシェルコマンド（`mv`・`rm`・`sed -i`・フォーマッタなど）による変更は記録されません。
- herdr と Herdr.app の中では、kura のワークスペースのエージェント（Herdr.app では起動フォルダかその中で作業している端末）が `working` から `idle` / `done` に変わると、kura はペインと一覧を読み直し、`<エージェント> が作業を終えた（A で変更を見る）` と出します。`[agent] on_done = "open_changes"` なら一覧も開き（ファイル一覧からだけ）、`"off"` なら何もしません。[ドキュメント](https://hanafsky.com/Kura/ja/docs/agents/#when-an-agent-finishes) を参照。

### 自分の操作を AI に伝える（`kura log`）

`A` の逆向きです。**あなた**が kura でファイルにしたことを記録し、エージェントが「人間が動かしたのに古いパスのまま作業を続ける」ことを防ぎます。エージェントは `kura log` で読みます。プロジェクトの `CLAUDE.md` に次のように書いておきます。

```markdown
作業を始める前と、使っているパスが見つからないときは `kura log --since 10m --under .` を見る。
ユーザーが kura で移動・名前変更・コピー・削除したファイルが分かる。
```

- `kura log [--since 10m|2h|3d|2026-11-30T12:00:00Z] [--under DIR] [--json]` は、変更を古い順に出します。時刻（ローカル時刻。`--json` では UTC）、操作、元のパス → 新しいパス、どの kura でしたか（`herdr w1 t2 p3`、`hc …`、または pid）。`--under` は、元のパスか新しいパスが `DIR`（ここなら `.`、ssh の接続先は `host:/path`）の下にあるものだけを残すので、ほかのプロジェクトの操作は出ません。`--json` は 1 行に 1 つの JSON を出します。`log` という名前のフォルダを開くときは `kura ./log` と書きます。
- kura の中では、`A` の一覧で `Tab` を押すと、起動したフォルダの下の同じ変更が新しい順に出ます（`Enter` でそのファイルへ、`p` でプライベートモードの切り替え、`Tab` で戻る）。
- 記録するもの：コピー・移動（`c`、`m`、`p`）、名前変更（`r`、`E`）、新しいフォルダ（`F`）、ゴミ箱（`x`）、完全な削除（`X`）、取り消し（`u`。取り消した操作のグループつき）、承認した AI の計画。1 ファイルにつき 1 行で、時刻、kura ごとの通し番号、結果（`ok`・`failed`・`undone`）、1 回のキーで動いたファイルをまとめるグループ、誰の依頼か（`user`、`kura msg` なら `agent`）を書きます。書くのはパスだけで、中身やステータスラインの文は書きません。パスは実パス（リンクを解いたもの）、ssh の接続先では `host:/path` です。
- 記録しないもの：機密の場所は、ハッシュでも一切書きません。機密の場所とは、`[ai] deny`、Claude Code の `permissions.deny` の `Read(...)`（ユーザーの設定と、パスごとに上へたどって見つけたそのプロジェクトの設定）、`[log] private`、それに `~/.ssh`・`~/.gnupg`・`~/.aws`・`~/.config/gh` などの鍵の置き場所です。その中だけの操作は記録しません。中から外へは行き先だけ（`from` は `<private>`）、外から中へは元の場所だけ（`to` は `<private>`）を書き、機密のファイルの削除は記録しません。kura が読めない設定ファイルがあると、そのプロジェクト全体を機密として扱います。
- **プライベートモード**：`kura --private` か `KURA_LOG=off` で起動したとき、または機密のフォルダで起動したとき、kura は何も記録せず、ステータスラインに `🔒 記録しない` と出します。一覧の `p` で、その kura の中だけ解除（または再開）できます。解除しても機密の場所は書きません。
- ログはすべての kura で 1 本です：`$XDG_STATE_HOME/kura/human-changes.log`（既定は `~/.local/state/kura/human-changes.log`。フォルダは `0700`、ファイルは `0600`）、JSON Lines。書くたびにロックを取るので、複数の kura の行が混ざることはありません。`[log] keep_days`（7 日）より古い行と `[log] keep_lines`（1 万行）を超えた分は捨てます。`[log] human_changes = false` で記録をやめます。取り消しは今までどおり、その操作をした kura の中でだけできます。

### ssh の接続先

`S` で `~/.ssh/config` の `Host` の名前を並べます（`Include` を辿り、ワイルドカードのパターンは除きます）。選ぶと手元の `ssh` で `ssh -s <host> sftp` を起動するので、`ProxyJump`・鍵・ssh-agent・`ControlMaster` はいつもどおり効きます。接続している間は kura が画面を離れるので、パスワードの入力やホスト鍵の確認ができます。SFTP の準備ができたら kura に戻ります。失敗したとき（名前解決・認証・SFTP サブシステムが無い）は理由をステータスラインに出します。ペインのタイトルは `<host>:<パス>` で、両方のペインで同じ接続先を開くと接続を共有します。接続先のフォルダもペインの履歴に入り、`Ctrl-o` / `Ctrl-i` や `H` の一覧でそこへ戻れます（接続が閉じていれば接続し直します）。`b` で接続先のフォルダも `host:/path` としてお気に入りに登録でき、`B` の一覧で選ぶと同じように接続します。

接続先では、移動、テキストの表示とプレビュー、名前の変更（`r`・`E`）、フォルダ作成（`F`）、削除（`x` / `X`。いつも完全削除）、`y` / `p` によるローカルのペインとの間のコピー（`c` / `m` ではコピーと移動。`c` / `m` は接続先どうしでも使えます）ができます。コピーはバックグラウンドで進み、ステータスラインに `コピー中 3/10 big.iso 12.3/80.0 MiB  Esc: 止める`（英語の画面では `Copying 3/10 big.iso 12.3/80.0 MiB  Esc: cancel`）と出ます。ファイル一覧で `Esc` を押すと止まります（コピー中のファイルは消し、終わったものは残します）。削除中は `削除中 120/3400 index.js  Esc: 止める` と出て、`Esc` で止めると消したものは消えたまま、残りは残ります。画像・動画・PDF・Office 文書（既定で 64 MiB まで。`[preview] remote_max_size` で変えられます）は裏で一時フォルダに取ってきて、ローカルと同じく `Enter` / `P` でプレビューします。取ってきたファイルは kura の終了時に消します。git の状態、diff、エディタ、ファイル監視は今はローカルだけです。詳しくは [ドキュメント](https://hanafsky.com/Kura/ja/docs/ssh/) を見てください。

### お気に入り

お気に入り（`b`、`B`）は `$XDG_STATE_HOME/kura/bookmarks`、既定では `~/.local/state/kura/bookmarks` に保存します。1 行に 1 つのフォルダを登録した順に書いたテキストファイルで、手で編集できます。絶対パスの行（`/home/me/src`、Windows では `C:\src`）と、ホームフォルダを表す `~`・`~/...` の行はローカルのフォルダです（`b` はホームの下を `~/...` の形で、それ以外を絶対パスで書きます。`~/src` と同じフォルダの絶対パスは同じお気に入りとして扱います）。そうでなければ `host:/path` の形（`~/.ssh/config` の `Host`、`:`、絶対パス）の行がその ssh の接続先のフォルダです。それ以外の行（空行やメモなど）は無視し、そのまま残します。`b` や `B` を押すたびにファイルを読むので、別の kura が登録した分も反映されます。書き込みは一時ファイルに書いてから置き換える（rename）ので、同時に読んでいる kura が書きかけのファイルを見ることはありません。

### 外部から操作する（`kura msg`）

実行中の kura に、ほかのプログラム（コーディングエージェント、スクリプト、エディタなど）から命令を送れます。

```sh
kura msg reveal src/main.rs        # そのファイルをアクティブなペインに表示し、カーソルを合わせる
kura msg cd ~/project              # アクティブなペインをそのフォルダに移動する
kura msg do move_down --count 3    # 操作を実行する（AI に許した操作だけ）
kura msg run "Zip it"              # ai = true の [[commands]] を実行する
kura msg state                     # ペインの状態を JSON で出す
kura msg plan plan.json            # ファイル操作の計画を送り、承認してもらう
kura msg list                      # 動いている kura を JSON で出す
```

相対パスは送る側の現在のフォルダを基準に解決します。送り先は次の順で決まります。

1. `--socket <PATH>` で指定したソケット
2. `--pane <PANE_ID>` の herdr のペイン、または `--terminal <TERMINAL_ID>` の Herdr.app のターミナルにいる kura
3. 環境変数 `KURA_SOCKET`。kura が起動したプログラム（`e` で開いたエディタなど）にはこれが設定されるので、自分を起動した kura に届きます
4. herdr の中から送ったときは、同じ herdr のワークスペースにいる kura だけ。Herdr.app の中から送ったときは送らない（指定が必要）。決められないときはどれにも送らず、候補を出して終了ステータス 2 で終わります
5. どちらの外から送ったときは、実行中の kura のうち、最後に起動したもの

`kura msg do` で使えるのは、ファイルを消す・名前を変える・移す・上書きする操作以外（カーソル、ペイン、フォルダの移動、印、プレビュー、並べ替え、表示の切り替え、`copy_to_other`）だけです。`kura msg run` は `ai = true` としたコマンド（background のものだけ。使うパスだけを渡す）だけ、`kura msg state` は AI ガードが AI に見せないペインやエントリを伏せます。これらは 1 行の JSON（`{"ok":true,...}` または `{"ok":false,"error":"...","reason":"..."}`）を出し、0（実行した）、1（断られた・失敗した）、2（kura に届かなかった）で終わります。操作の一覧と答えの詳細は[エージェント用ターミナルとの連携](https://hanafsky.com/Kura/ja/docs/agents/#kura-msg)を参照してください。

各 kura は `$XDG_RUNTIME_DIR/kura/kura-<pid>.sock`（`XDG_RUNTIME_DIR` が未設定なら `<一時フォルダ>/kura-<uid>/kura-<pid>.sock`）で待ち受け、終了時にソケットを削除します。ビューア・プレビュー・ソートメニュー・エージェントの変更一覧は閉じてから実行します。検索・リネーム・削除確認などの入力中は実行しません。kura は命令を実行してから応答し、失敗したときや実行しなかったときは、`kura msg` が理由を表示して 0 以外で終了します。3 秒以内に受け取れなかった命令（`e` で開いたエディタの使用中など）は破棄し、タイムアウトとして報告します。プロトコルは 1 行 1 つの JSON（`{"cmd":"reveal","path":"/abs/path"}`）で、`{"ok":true}` または `{"ok":false,"error":"..."}` を返します。`msg` という名前のフォルダを開くときは `kura ./msg` と書いてください。

`kura msg` は AI から届いた操作として、AI ガードで検査します（[AI と安全](#ai-と安全)を参照）。

### AI の計画を承認する（`kura msg plan`）

エージェントにファイルの移動・名前の変更・コピー・ゴミ箱への移動を直接させる代わりに、**計画**（JSON。`move`・`copy`・`rename`・`mkdir`・`trash`。完全な削除は入れられません）として kura に送らせます。kura は承認画面を開き、片側に手順、もう片側にカーソルの手順のフォルダが実行後どうなるか（`+` 増える、`-` なくなる、`~` 置き換わる）を見せます。AI ガードが断る手順は赤で、選べません。元がない・フォルダがない・先が埋まっている手順は黄色で、外した状態で出します（`Space` で選べます）。`y` / `Enter` で選んだ手順を実行し、`n` / `Esc` で却下します。エージェントには手順ごとの結果が返ります。`u` で計画をまとめて取り消せます。詳しくは [AI の計画を承認する](https://hanafsky.com/Kura/ja/docs/ai-plans/) を、計画の書き方は `kura agent-guide` を参照してください。

### AI と安全

kura はあなたの権限で、エージェントのサンドボックスの外で動きます。AI から届いた操作（`kura msg`）で、AI が読めないファイルを読める場所へ運ばせないよう、kura の **AI ガード**が範囲を制限します。**kura はエージェントのサンドボックスの代わりにはなりません。** エージェント自身の制限（Claude Code の権限ルールやサンドボックス）は別に必要です。

- AI が触れてよいのは、kura を起動したフォルダ、その git worktree、`[ai] allow` のフォルダの中だけです。ssh の接続先は `[ai] allow` に `host:/path` で書いたときだけ。
- その中でも、`[ai] deny` と、Claude Code の `permissions.deny` の `Read(...)`（`~/.claude/settings.json`、起動フォルダの `.claude/settings.json` と `.claude/settings.local.json`）に当たる場所は断ります。
- パスは symlink と `..` を解決した実体と、指定されたままの両方で照らします。
- 断ったときは何もせず、`kura msg` が理由を表示して 0 以外で終わります。理由に場所の名前は出しません。
- AI からの操作は、許可・拒否とも `$XDG_STATE_HOME/kura/ai-actions.log` に記録します。
- キー操作でも、禁止のパスを `Y` で送るときは送り先を確認し、禁止の場所から許可するフォルダへ `c` / `m` / `p` するときは警告します（`y` で実行）。

詳しくは [AI と安全](https://hanafsky.com/Kura/ja/docs/ai-safety/) を参照してください。

## Herdr プラグイン

kura を [Herdr](https://herdr.dev/)（コーディングエージェント向けの TUI ターミナルワークスペース）のペインとして、エージェントの隣に、フォーカス中のペインのフォルダで開けます。

先に `kura` 本体を入れてください（[インストール](#インストール)）。プラグインは kura をビルドせず、Herdr サーバの `PATH` にある `kura` を起動します（kura のあるフォルダが `PATH` に入っていることを確認してください。インストールスクリプトなら `~/.local/bin`、Cargo なら `~/.cargo/bin`。Homebrew のものはたいてい入っています）。 macOS では、先にターミナルで一度 `kura --version` を実行してください。ブラウザで落とした kura は Gatekeeper に止められ、プラグインのペインからだと、ペインがすぐ閉じるだけに見えます（インストールの macOS の注意を参照）。そのうえでプラグインを入れます（Herdr 0.9.5 以降）。

```bash
herdr plugin install hanafsky/Kura
```

アクションは 2 つあります。

| アクション | kura の開き方 |
| --- | --- |
| `kura.open` | フォーカス中のペインの右に分割して開く |
| `kura.open-popup` | レイアウトの上にポップアップ（端末の 90%）で開く |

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

シェルから `herdr plugin action invoke kura.open` でも開けます。kura を終了（`q`）するとペインも閉じます。

ポップアップの注意点：

- ポップアップは `Esc` や Herdr のプレフィックスを含むすべてのキーを受け取るため、開いている間はペインを移動できません。`Esc` では閉じないので、`q` で kura を終了してください。
- ポップアップにはペイン ID がなく（`HERDR_PANE_ID` も渡りません）、レイアウトにも含まれません。エージェントの隣に置いておきたいときは分割を使ってください。
- 他の Herdr のポップアップやモーダル（Settings、Copy mode）が開いている間は開きません。

### 新しい worktree で kura を開く（opt-in）

Herdr が worktree を作ったとき（`herdr worktree create` やソケットの `worktree.create`）に、kura を自動で開くこともできます。新しい worktree のペインの右に、その worktree のフォルダで分割して開き、フォーカスは移しません（フォーカスしていない workspace に作られた場合も同じです）。イベントのフックはプラグインを入れた全員に効くため、既定では無効です。有効にするには、プラグインの設定フォルダに `open-on-worktree-created` という空のファイルを作ります。

```bash
touch "$(herdr plugin config-dir kura)/open-on-worktree-created"
```

ファイルを消すと無効に戻ります。再起動は不要です。

何も開かないときは `herdr plugin log list --plugin kura` を確認してください。手元のチェックアウトを試すときは、`install` の代わりに `herdr plugin link /path/to/Kura` を使います。
