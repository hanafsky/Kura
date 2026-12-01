+++
title = "kura adventure"
description = "小さなゲームで kura のキーを覚える。左右の棚が鏡合わせになった蔵を整理整頓する。"
template = "adventure.html"

[extra]
lede = "蔵を整理整頓しながら kura のキーを覚えよう。この蔵の左右の棚は鏡合わせで、kura の 2 つのペインと同じ。すべてこのページの中で動く。中身は仮のファイルを扱う小さな kura で、キーは本物と同じ。"
prev = "前の面"
next = "次の面"
restart = "最初から"
screen_label = "kura adventure：kura の画面。ここで kura のキーを打つ。"
input_label = "検索の文字や新しい名前"
pad_label = "キー"
help = "画面をクリックするか Tab で移ってからキーを打つ。Tab でページの他の場所へ移れる。スマホでは下のボタンで。"
goal = "目標"
keys = "この面のキー"
vim_note = "矢印キーで動く。慣れたら h j k l も試そう。同じ動きを、指をホームポジションから離さずに。"
hints = "ヒント"
levels = "面"
reset = "進み具合を消す"
reset_note = "クリアした面と段位は、このブラウザの中（localStorage）にだけ残る。"
about = "このゲームについて"
+++

面ごとにお題と、目指す並びがある。棚が目標のとおりになるとクリアで、押したキーの数で段位が出る：**松**（いちばん上）、**竹**、**梅**。2 画面ファイラは少ない手数で済む。それを確かめるための段位。

- キーは kura そのもの。テスト（`site/tests/adventure.test.mjs`）が、ゲームのキーを kura のキー表（[`src/input.rs`](https://github.com/hanafsky/Kura/blob/main/src/input.rs)）と[キー操作の一覧](@/docs/keys.ja.md)に突き合わせるので、ずれない。
- ゲームで使わない kura のキー（プレビュー、並び替え、エージェント連携など）は、何をするキーかをステータスラインに出す。
- ゲームが kura より簡単なところ：同じ名前があるところへのコピーは、メッセージを出して止まる（kura は上書き・スキップ・名前を変えるかを聞く）。取り消し（`u`）は無いので、**最初から** を使う。
- 外には何も送らない。解析も、よそのフォントやスクリプトも使わない。進み具合は `localStorage` に置く。

遊び終えたら、[kura を入れて](@/docs/install.ja.md)、[基本操作](@/docs/basics.ja.md)を読もう。
