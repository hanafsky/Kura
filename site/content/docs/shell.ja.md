+++
title = "コマンドラインとシェル"
description = "引数、終了時の cd（bash / zsh / fish）、ファイル監視。"
weight = 5
+++

## 引数

```
kura [OPTIONS] [LEFT] [RIGHT]
kura msg [--socket <PATH> | --pane <ID> | --terminal <ID>] <reveal|cd> <PATH>
kura msg [...] do <ACTION> [--count N] | run <NAME> | state | list
```

- `LEFT` / `RIGHT` — 左／右のペインのディレクトリ。1 つだけ渡すと左のペインに使い、省いたペインは現在のディレクトリで開きます。相対パスは現在のディレクトリから解決し、どちらもディレクトリでなければなりません。
- `--last-dir-path <FILE>` — 終了時に、アクティブなペインのディレクトリを `FILE` に書きます（[終了時の cd](#zhong-liao-shi-no-cd) 用）。
- `-h`、`--help` / `-V`、`--version`。
- `kura msg …` — 動いている kura にコマンドを送ります（[エージェント用ターミナルとの連携](@/docs/agents.ja.md#kura-msg) を参照）。`msg` という名前のディレクトリを開くには `kura ./msg` と書きます。

## 終了時の cd

プログラムは親のシェルのディレクトリを変えられないので、小さなラッパー関数を使います。kura を `--last-dir-path` 付きで起動し、終了したときにアクティブだったディレクトリへ `cd` します。

bash / zsh（`~/.bashrc` か `~/.zshrc`）：

```bash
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

fish（`~/.config/fish/functions/k.fish`）：

```fish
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

あとは `kura` の代わりに `k` で起動します。

## ファイル監視

2 つのペインに表示しているディレクトリは監視していて、ファイルが変わると一覧が自動で更新されます。カーソルとマークは同じファイルに残ります。監視の方法は `KURA_WATCH` で選びます。

| `KURA_WATCH` | 監視 |
| --- | --- |
| 未設定 | OS のファイルイベント |
| `poll` | 1 秒ごとに読み直す。イベントが届かないファイルシステム向け（WSL2 の `/mnt/c`、ネットワークドライブなど） |
| `off` | 監視しない（`R` で読み直す） |

監視を始められないときはステータスラインに `ファイルの監視を止めた: …` と、あるディレクトリを監視できないときは `監視できない: …` と出ます（英語の画面では `File watching disabled: …` と `Cannot watch: …`）。`R` はいつでも左右のペインを読み直します。

直近 10 秒以内に変わったファイルは灰色の背景の太字で、kura の起動後に変わったファイルは下線付きで表示します。誰が変えたかは問いません。
