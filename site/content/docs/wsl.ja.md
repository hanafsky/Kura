+++
title = "WSL"
description = "WSL2 で kura を使うときの注意：/mnt/c のファイル監視、ゴミ箱、ファイルを開く、Windows からのドロップ、HTML のプレビュー、/mnt/c の大きさ、クリップボード、herdr。"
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

## /mnt/c の大きさと空き容量 {#mnt-c-sizes}

ペインの下の枠に出す空き容量（[サイズと更新日時の列](@/docs/basics.ja.md#size-and-date-columns)）は、そのフォルダのあるディスクの値です。`/mnt/c` の下では Windows の `C:` ドライブの空き容量、それ以外ではディストリビューション自身のディスクの空き容量になります。

`I`（フォルダの合計）は、`du -x` と同じく別のディスクには入りません。`/` や `/mnt` で始めると `/mnt/c` などの Windows のドライブは数えず、`別のディスクは数えない` と出します。`/mnt/c` の下のフォルダで始めれば、`C:` ドライブの中のそのフォルダを数えます。（ホームフォルダなどから）`/mnt/c` を指すシンボリックリンクは、リンクそのものとして数えます。`f`（ファイルを探す）も同じく 1 つのディスクの中だけを探し、入らなかった別のディスクのフォルダの数を出します。

## ゴミ箱 {#trash}

`x` はエントリを OS のゴミ箱へ移します。WSL や一部の Linux のようにゴミ箱が使えない環境では、ステータスラインにエラーを出し、**何も削除しません**。本当に消すときは `X`（確認ダイアログのあと完全に削除）を使ってください。

## ファイルを開く

`o` はパスを `wslpath -w` で変換し、`explorer.exe` で開くので、Windows のアプリでファイルが開きます。別のものを使うには `KURA_OPENER` を設定します（例: `KURA_OPENER="code -r"`）。

## PDF と Office 文書のプレビュー

WSL の中に Linux のパッケージを入れます（`sudo apt install poppler-utils libreoffice`）。Windows に入れた LibreOffice は使いません。使えるかどうかは次の手順で確かめられます。

1. `pdftoppm -v` と `soffice --version` がバージョンを出す。
2. kura で PDF に `Enter` を押すと 1 ページ目が、`]` で次のページが出る。
3. pptx や docx に `Enter` を押すと「変換中…」と出たあと、1 ページ目が出る。kura を起動して最初の変換は、LibreOffice がプロファイルを作るので一番時間がかかります。

## HTML のプレビュー {#html}

[HTML ファイル](@/docs/preview.ja.md#html) を描くのは、**WSL の中（Linux 側）** に入れた Chrome か Chromium です（Google Chrome の `.deb` の入れ方はリンク先にあります）。Windows の Edge・Chrome は使いません。kura はブラウザをパイプで操作しますが、WSL から起こした Windows のプログラムにはそのパイプを渡せず、終わったあと確実に止められるとも限らないためです。Linux 側にブラウザが無いときは HTML をテキストで表示し、`Enter` で `HTML はテキストで表示する：WSL の中（Linux 側）に Chrome を入れる` と出します。

## Windows からのドロップ {#drop-from-windows}

エクスプローラー（などの Windows のアプリ）から端末に落としたファイルは、Windows のパスで届きます。WSL では、kura はそれをディストリビューションのパスに直してから実在を確かめ、ドロップとして（コピー／移動／その場所を開く）尋ねます：

- `C:\Users\me\a.txt`、`C:/Users/me/a.txt`、端末によって（Rio）貼り付けられるバックスラッシュが二重の形 `C:\\Users\\me\\a.txt` は `/mnt/c/Users/me/a.txt` になります。ドライブ文字は小文字にします。`/etc/wsl.conf` の `[automount]` に `root` があれば、`/mnt/` の代わりにそれを使います。
- `\\wsl.localhost\<distro>\home\me\a.txt` と `\\wsl$\<distro>\…` は、`<distro>` がこのディストリビューション（`WSL_DISTRO_NAME`）のとき `/home/me/a.txt` になります。ほかのディストリビューションのパスは受け取りません。
- ファイルサーバーの共有の `\\fileserver\share$\dir\file.xlsx` は、`/proc/mounts` に出ている、その共有を WSL でマウントした場所の下のパスになります。`/etc/fstab` に `//fileserver/share$ /mnt/share drvfs …` があれば `/mnt/share/dir/file.xlsx` です。対象は drvfs のマウント（WSL2 では `9p` で `aname=drvfs` と出ます）と、Linux の SMB クライアントでのマウント（`cifs`・`smb3`）です。ホスト名と共有名は大文字と小文字を区別せず、名前全体で比べます（`share` は `share2` に合いません）。共有の中のフォルダーも別にマウントしてあれば、長いほうを採ります（同じ共有を 2 か所にマウントしてあれば、`/proc/mounts` の後の行を採ります）。kura を起動したあとでマウントした共有にも追従します。マウントしていない共有なら、ステータスラインに `この共有は WSL にマウントされていません：\\fileserver\share$` と出ます。マウントして（`/etc/fstab` に足して `sudo mount -a`）、もう一度ドロップしてください。ホスト名はマウントと同じ書き方でなければ合いません。短い名前（`fileserver`）と完全な名前（`fileserver.example`）、名前と IP アドレスは別のものとして扱います。Windows で割り当てたネットワークドライブ（`G:\…`）は、ほかのドライブと同じく `/mnt/g/…` になり、そのドライブを WSL にマウントしてあるときだけ見つかります。
- シェル向けにエスケープしてパスを渡す端末（`\\\\fileserver\\share\$\\file.xlsx`）も読めます。書かれたままのパスがすべては実在しないとき、バックスラッシュが 2 重になったパス（`\\\\fileserver\\…`、`C:\\dir\\a\$b.txt`）の `\\` と `\$` を戻して読み直します。素のパス（`C:\dir\a$b.txt`）は書かれたまま読みます。
- 複数のファイルは、1 行に 1 つでも、空白区切り（引用符 `"…"`・`'…'` の有無を問わず）でもかまいません。

## Zone.Identifier のファイル {#zone-identifier}

Windows はダウンロードしたファイルに、出どころの情報を `Zone.Identifier` という見えない部分として付けています。Linux のディスクにはそれを置く場所がないので、そうしたファイルを WSL に置くと（エクスプローラーで `\\wsl.localhost\…` に置くなど）、隣に `photo.png:Zone.Identifier` という普通のファイルがもう 1 つできます。消しても害はありません。

kura はこれらのファイルを、どのペインでも、どの OS でも一覧に出しません（[`[startup] hide`](@/docs/config.ja.md#startup)、既定 `["*:Zone.Identifier"]`）。消すには：

1. `.` で一覧に出す（タイトルに `[すべて表示]` と出る）。
2. `+` で `*:Zone.Identifier` と入力して印を付ける。
3. `X` で消す（確認の後、完全に削除するので取り消せない。ゴミ箱が使えるなら `x` でゴミ箱へ。[ゴミ箱](#trash) を参照）。

## クリップボード {#clipboard}

`Y` は OSC 52 を送り、`clip.exe` にも書き込むので、端末が OSC 52 を無視しても Windows のクリップボードに届きます。片方だけにするには `KURA_CLIPBOARD=osc52` か `native` を使います。

`C`（[ほかのアプリへファイルを渡す](@/docs/basics.ja.md#copy-files)）は、パスを `wslpath -w` で Windows のパスに直し、Windows PowerShell（`powershell.exe`。`Set-Clipboard -LiteralPath` は Windows PowerShell にしかないので `pwsh` ではない）で Windows のクリップボードにファイルを載せます。どちらも WSL から呼べる必要があります（Windows との相互運用。既定で有効で、`/etc/wsl.conf` の `[interop] enabled`）。`/mnt/c` の下のファイルは `C:\…` のパスになります。ディストリビューションの中のファイルは `\\wsl.localhost\<ディストリビューション>\…` のパスになりますが、エクスプローラーなどがそれを貼り付けられるかはまだ確かめていません。貼れないときは、先に Windows のドライブへコピーしてください。PowerShell の起動に時間がかかるので、ステータスラインに結果が出るまで 1〜2 秒かかることがあります。

## herdr

[herdr プラグイン](@/docs/agents.ja.md#herdr-puraguin) を使うと、kura のペインはシェルではなく **herdr のサーバ** が起動します。そのため：

- `kura` はサーバの `PATH` に入っている必要があります（見つからないと、プラグインが `kura is not on the herdr server's PATH` と知らせます）。
- `KURA_WATCH=poll` などの環境変数は、herdr のサーバを起動した環境に入れておく必要があります。サーバが動き出してから対話シェルで設定しても、kura のペインには届きません。

## `A` のフック

`A` のための Claude Code のフックには `jq` と POSIX シェルが必要です（WSL の中では `sudo apt install jq`、Windows では `winget install jqlang.jq`）。フックと kura が同じログファイル（`KURA_AGENT_LOG`）を書き・読みしている必要があり、`A` に出るのは kura を起動したフォルダの下にあるファイルだけです。
