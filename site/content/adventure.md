+++
title = "kura adventure"
description = "Learn kura's keys in a small game: tidy up a storehouse whose two shelves mirror each other."
template = "adventure.html"

[extra]
lede = "Learn kura's keys by tidying up a storehouse. Its two shelves, left and right, mirror each other, just like kura's two panes. Everything runs in this page: a small kura with make-believe files, and the keys of the real one."
prev = "Previous"
next = "Next"
restart = "Start again"
screen_label = "kura adventure: the screen of kura. Type kura's keys here."
input_label = "Text for the search or the new name"
pad_label = "Keys"
help = "Click the screen (or move to it with Tab) and type. Tab moves on to the rest of the page. On a phone, use the buttons."
goal = "Goal"
keys = "Keys for this level"
vim_note = "The arrow keys work. When you are ready, try h j k l: the same moves, without leaving the home row."
hints = "Hints"
answer = "Show the answer"
answer_note = "You may look before you clear the level. Your rank stays the same; the cleared box only notes that you saw the answer."
levels = "Levels"
reset = "Forget my progress"
reset_note = "Cleared levels and ranks are kept in this browser only (localStorage)."
about = "About the game"
+++

Each level gives you a task and the layout to reach. When the shelves look like the goal, the level is cleared and you get a rank by the number of keys you pressed: **松 Pine** (the best), **竹 Bamboo** or **梅 Plum**. Two panes save keys: that is the point of a two-pane file manager.

Stuck? **Show the answer** beside the screen lists the Pine way, key by key; it also shows up when you clear the level. Looking first does not change your rank, but the cleared box says "answer seen" beside it.

- The keys are kura's own. A test (`site/tests/adventure.test.mjs`) checks the game's keys against kura's key tables in [`src/input.rs`](https://github.com/hanafsky/Kura/blob/main/src/input.rs) and the [key reference](@/docs/keys.md), so they cannot drift apart.
- Keys of kura that the game does not need (preview, sort, agents, …) say what they do in the status line.
- Where the game is simpler than kura: copying onto a name that is already there stops with a message (kura asks whether to overwrite, skip or rename), and there is no undo (`u`); use **Start again**.
- Nothing leaves your browser: no analytics, no fonts or scripts from elsewhere. Your progress is in `localStorage`.

When you are done, [install kura](@/docs/install.md) and read [Basic usage](@/docs/basics.md).
