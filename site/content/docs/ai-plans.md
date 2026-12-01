+++
title = "Approving AI plans"
description = "An agent proposes moves, renames, copies and trash as a plan (kura msg plan); you check it in kura, run it with y and undo it with u."
weight = 13
+++

"Sort these photos into a folder per month." Rather than letting a coding agent move your files itself, have it send the work to kura as a **plan**. kura shows the plan on an approval screen, you choose the steps and run them, and kura can take the whole plan back with `u`. The agent never changes the files on its own, and every step goes through the [AI guard](@/docs/ai-safety.md).

## Sending a plan

```sh
kura msg plan plan.json             # waits for your answer, prints it as JSON
kura msg plan - < plan.json         # the plan from stdin
kura msg plan plan.json --no-wait   # returns once kura shows the plan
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

- Operations: `move`, `copy`, `rename`, `mkdir` (one level), `trash`. Deleting for good is not possible in a plan.
- `to` is the new path of the entry; ending in `/` it is the folder the entry goes into, keeping its name.
- Paths are absolute or relative to the folder kura was started in, without `..`. Local paths only (no ssh hosts). At most 1000 steps.
- The plan goes to a kura chosen like any [`kura msg`](@/docs/agents.md#kura-msg). The sender's herdr pane or Herdr.app terminal is shown on the screen, as the sender says.

`kura agent-guide` (the skill installed with `kura agent-guide --install claude`) teaches agents this format.

## The approval screen

The top line shows the title and who sent the plan. On one side the steps, each with a check box; on the other, the folder of the step under the cursor **as it will be** after the chosen steps: `+` new, `-` gone, `~` replaced, the entries of that step underlined.

- **Red, `✗ AI guard`**: the step touches a place outside the folders AI may use, or a denied one (also through a link, or a folder holding a denied file). It cannot be chosen, and its folder is not shown.
- **Yellow, `!`**: the source is missing, the folder is missing, the folder to make exists, or the destination is taken. Left out unless you choose it. A taken destination goes to the Trash before it is replaced.
- What exists is worked out with the earlier chosen steps in mind: leaving out a `mkdir` turns the moves into that folder yellow.

| Key | Action |
| --- | --- |
| `j` / `k`, `gg` / `G` | Move between the steps |
| `Space` | Choose the step / leave it out |
| `y` / `Enter` | Run the chosen steps |
| `n` / `q` / `Esc` | Reject the plan (while it runs: stop) |

The steps run one by one with their progress shown; each is checked by the AI guard again right before it runs and written to the AI log. While the screen is open, other requests from an AI (`kura msg do`, `run`, `cd`, another plan) are refused.

{{ <clip name="ai-plan" lang="en" /> }}

## The answer

The agent gets the result of every step, or the rejection:

```json
{"ok":true,"approved":true,"summary":{"done":3,"failed":0,"skipped":1,"refused":1,"cancelled":0},
 "steps":[{"step":1,"op":"mkdir","status":"done"},{"step":2,"op":"move","status":"refused","reason":"denied","error":"..."}]}
{"ok":false,"error":"The user rejected the plan","reason":"rejected"}
```

`status` is `done`, `failed`, `skipped` (left out), `refused` or `cancelled` (stopped). With `--no-wait` the answer only says that the plan was shown (`"accepted": true`) and how many steps were refused.

## Undo

`u` in the file list undoes kura's last file operation — a whole plan, or one `c`, `m`, `p`, `r`, `F` or `x` — after asking (`y`). Moves go back; copies and new folders go to the Trash unless they changed since; entries moved to the Trash (also the ones a plan replaced) come back on Linux and Windows. On macOS kura cannot take things out of the Trash: use Finder's Put Back. kura keeps the last 100 operations while it runs. See [Keys: Undo](@/docs/keys.md#undo).

An AI cannot approve a plan or undo: those keys are only yours.
