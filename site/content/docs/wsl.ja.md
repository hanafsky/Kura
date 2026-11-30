+++
title = "WSL"
description = "WSL2 で kura を使うときの注意：/mnt/c のファイル監視、ゴミ箱、ファイルを開く、クリップボード、herdr。"
weight = 8
+++

Windows ネイティブには対応していないので、kura は WSL2 の中で動かします。Linux 版のバイナリ（`x86_64-unknown-linux-musl` か `aarch64-unknown-linux-musl`。[インストール](@/docs/install.ja.md) を参照）を使ってください。静的リンクなので、ディストリビューションに何も求めません。

kura は `WSL_DISTRO_NAME` か `/proc/sys/kernel/osrelease` から WSL を判定します。

## Windows のドライブでのファイル監視

`/mnt/c` にマウントされた Windows のドライブ（やネットワークドライブ）からは Linux にファイルのイベントが届かないので、そこではペインが自動で更新されません。ポーリングを使ってください。

```sh
export KURA_WATCH=poll   # 1 秒ごとに読み直す
```

または `KURA_WATCH=off` で監視を止め、`R` で読み直します。

## ゴミ箱

`x` はエントリを OS のゴミ箱へ移します。WSL や一部の Linux のようにゴミ箱が使えない環境では、ステータスラインにエラーを出し、**何も削除しません**。本当に消すときは `X`（確認ダイアログのあと完全に削除）を使ってください。

## ファイルを開く

`o` はパスを `wslpath -w` で変換し、`explorer.exe` で開くので、Windows のアプリでファイルが開きます。別のものを使うには `KURA_OPENER` を設定します（例: `KURA_OPENER="code -r"`）。

## PDF と Office 文書のプレビュー

WSL の中に Linux のパッケージを入れます（`sudo apt install poppler-utils libreoffice`）。Windows に入れた LibreOffice は使いません。使えるかどうかは次の手順で確かめられます。

1. `pdftoppm -v` と `soffice --version` がバージョンを出す。
2. kura で PDF に `Enter` を押すと 1 ページ目が、`]` で次のページが出る。
3. pptx や docx に `Enter` を押すと「Converting…」と出たあと、1 ページ目が出る。kura を起動して最初の変換は、LibreOffice がプロファイルを作るので一番時間がかかります。

## クリップボード

`Y` は OSC 52 を送り、`clip.exe` にも書き込むので、端末が OSC 52 を無視しても Windows のクリップボードに届きます。片方だけにするには `KURA_CLIPBOARD=osc52` か `native` を使います。

## herdr

[herdr プラグイン](@/docs/agents.ja.md#herdr-puraguin) を使うと、kura のペインはシェルではなく **herdr のサーバ** が起動します。そのため：

- `kura` はサーバの `PATH` に入っている必要があります（見つからないと、プラグインが `kura is not on the herdr server's PATH` と知らせます）。
- `KURA_WATCH=poll` などの環境変数は、herdr のサーバを起動した環境に入れておく必要があります。サーバが動き出してから対話シェルで設定しても、kura のペインには届きません。

## `A` のフック

`A` のための Claude Code のフックには `jq` と POSIX シェルが必要です（WSL の中では `sudo apt install jq`、Windows では `winget install jqlang.jq`）。フックと kura が同じログファイル（`KURA_AGENT_LOG`）を書き・読みしている必要があり、`A` に出るのは kura を起動したディレクトリの下にあるファイルだけです。
