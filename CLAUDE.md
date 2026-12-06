# kura の書き方

kura は Rust 製の 2 画面 TUI ファイラ。ローカル・ssh の接続先（`src/vfs.rs` の `Fs`、`src/sftp.rs`）・圧縮ファイルの中（`src/archive_fs.rs`）を同じ `Fs` で扱う。ここに書くのは、コードや設定を見ても分からない決まりだけ。lint の中身は `Cargo.toml` の `[lints]` と `clippy.toml`、CI は `.github/workflows/` を見る。

## push の前に

`cargo fmt --all --check`、`cargo clippy --all-targets --locked -- -D warnings`、`cargo test --locked`、`node --test site/tests/*.test.mjs` をすべて通す。

## テストは隔離する

- `HOME`・`XDG_STATE_HOME`・`XDG_CONFIG_HOME`・`XDG_DATA_HOME`・`XDG_CACHE_HOME`・`TMPDIR` を一時フォルダに向ける。ゴミ箱を使うテストは偽のゴミ箱で。
- 直したら**否定対照**も取る：直す前のコードに戻すとそのテストが落ちることを確かめる。
- テストは性質を確かめる（上限で止まる、古い結果を捨てる、外へ出ない）。実装の定数をなぞるだけのテストは書かない。

## イベントループは止めない

- 遅いかもしれない I/O（ssh、NFS、大きなファイル、圧縮の展開、外部プロセス）は裏のスレッドで行う。UI のスレッドは結果を受け取るだけ。
- 裏の結果には世代番号かパスを付け、古い結果で新しい表示を上書きしない。
- 取り消しは処理の途中（ループやチャンクごと）で確かめる。外部プロセスには時間の上限を付け、プロセスグループごと止める。
- 裏のスレッドは `catch_unwind` で包む。パニックフック（`terminal::install_panic_hook`）が端末を戻すのはメインスレッドのときだけなので、裏のパニックは画面を壊す。
- `SftpFs` の接続は 1 本を共有する。ロックは短く持ち、長い読み取りは `lock_yielding` で順番を譲る。走っているタスクとは Busy で兼ね合う。

## 外から来た値は信用しない

ファイル名・サイズ・オフセット・件数・圧縮ファイルの中身・HTML・sftp サーバーの応答は、細工されている前提で扱う。

- 数は `saturating_*` か `try_from` で扱う。宣言されたサイズで `with_capacity` するときは上限を付ける。メモリは件数・名前の長さ・合計で上限を決める。
- 画面に出す名前は `archive::shown` で制御文字と書字方向の文字を無害化する。
- 書き出す名前は、書き出し先のフォルダの外に出ないことを正規化してから確かめる（zip slip）。

## プロセスと fd

- 外部コマンドにはパスを引数として渡し、シェルを通さない。パスの前には `--` を置く。
- kura が作る fd・ソケット・パイプには `CLOEXEC` を付ける。子に渡すものは明示的に渡す。
- 裏で起こしたブラウザなどは `cleanup::register` に登録し、終了・SIGHUP・SIGTERM・パニックのときに確実に止める。

## AI ガード

エージェントに内容を渡す経路（`Y`、赤ペン、`kura msg`、`kura mcp`、HTML の描画）は、渡す前にガードで判定する。圧縮ファイルの中のものは、外側のファイルの場所で判定する。

## 画面とキー

- 画面の文言は `src/i18n.rs` の仕組み（`Tr` / `tf!`）で英日をそろえる。結果やエラーはステータスライン（`notify_info` / `notify_error`）に出す。
- キーは `src/command.rs` の `Command` と `App::apply`、`src/input.rs` のキー表に組み込み、キー変換と apply のテストを付ける。

## unsafe と lint の例外

- `unsafe` は libc などの OS の呼び出しにだけ使い、`// SAFETY:` に実際に安全である理由を書く。
- lint の例外は `#[expect(lint, reason = "…")]` で書く。
- C のライブラリに依存しない（musl の静的ビルドを保つ。cargo-deny が禁止している）。

## ドキュメント

- サイトのドキュメント（`site/content/docs/*.md` と `*.ja.md`）は英日を同じ変更でそろえる。README は概要だけで、詳細はドキュメントに書く。
- 日本語の見出しへリンクするときは、英語版と同じアンカーを `{#id}` で付ける。リンク切れは Pages の CI（`zola check`）が見つける。
