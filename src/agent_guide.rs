//! `kura agent-guide`: the guide for AI agents that write kura's config
//! file (Markdown), printed or installed as a Claude Code skill.
//!
//! The text is `agent_guide.md`; its tables (settings, modes, actions,
//! command fields, placeholders) are made from the tables the config
//! checks use, so they list everything there is.

use std::path::{Path, PathBuf};

use crate::config::{self, Kind};
use crate::external::VARS;
use crate::keymap::{self, KeyMode};

const TEMPLATE: &str = include_str!("agent_guide.md");

/// Name of the skill (its folder under `.claude/skills`).
pub const SKILL_NAME: &str = "kura-config";

/// The skill's frontmatter: when Claude Code should use it.
const SKILL_HEADER: &str = "---
name: kura-config
description: Write or change the config file of kura, the two-pane TUI file manager (~/.config/kura/config.toml): settings, key bindings, external commands ([[commands]]) and the [ai] rules; and drive a running kura with kura msg. Use when the user asks to change kura's keys or settings, to add a key or menu entry to kura that runs a command on files, to show, select or copy files in kura, or to propose moving, renaming, copying or trashing files for the user to approve in kura (kura msg plan).
---

";

/// A Markdown table.
fn table(head: &[&str], rows: impl IntoIterator<Item = Vec<String>>) -> String {
    let mut out = format!(
        "| {} |\n|{}\n",
        head.join(" | "),
        " --- |".repeat(head.len())
    );
    for row in rows {
        // A `|` in a cell would end it.
        let cells: Vec<String> = row.iter().map(|c| c.replace('|', "\\|")).collect();
        out.push_str(&format!("| {} |\n", cells.join(" | ")));
    }
    out.trim_end().to_string()
}

fn values(kind: Kind) -> String {
    match kind {
        Kind::Text => "a string".into(),
        Kind::Path => "a path (`~/` is the home folder)".into(),
        Kind::Bool => "`true` / `false`".into(),
        Kind::OneOf(v) => v
            .iter()
            .map(|v| format!("`\"{v}\"`"))
            .collect::<Vec<_>>()
            .join(" / "),
        Kind::CellSize => "`\"WIDTHxHEIGHT\"` in pixels".into(),
        Kind::PageSize => "`\"WIDTHxHEIGHT\"` in pixels, each from 100 to 8192".into(),
        Kind::Size => {
            "a size above 0: `\"64MiB\"`, `\"200MB\"` (B, KB, MB, GB, KiB, MiB, GiB) or a number of bytes"
                .into()
        }
        Kind::List => "a list of strings".into(),
        Kind::Percent => "a whole number from 10 to 90".into(),
        Kind::WheelRows => "a whole number from 1 to 20".into(),
        Kind::Scale => "`\"auto\"` or a whole number from 1 to 4".into(),
        Kind::Count => "a whole number above 0".into(),
        Kind::Command => {
            "a command: a string split into words like `run` of `[[commands]]`, or a list of strings"
                .into()
        }
    }
}

/// The modes each action can be bound in.
fn action_modes(name: &str) -> String {
    let modes: Vec<&str> = KeyMode::ALL
        .iter()
        .filter(|m| keymap::mode_actions(**m).contains(&name))
        .map(|m| m.name())
        .collect();
    if modes.len() == KeyMode::ALL.len() {
        "all".into()
    } else {
        modes.join(", ")
    }
}

/// The guide, as `kura agent-guide` prints it.
pub fn guide() -> String {
    let settings = table(
        &["Setting", "Values", "Variable", "Effect"],
        config::SETTINGS.iter().map(|s| {
            vec![
                format!("`[{}]` `{}`", s.section, s.key),
                values(s.kind),
                s.env.map_or("—".into(), |e| format!("`{e}`")),
                s.description.to_string(),
            ]
        }),
    );
    let modes = table(
        &["Mode", "Where"],
        KeyMode::ALL
            .iter()
            .map(|m| vec![format!("`{}`", m.name()), m.title().to_string()]),
    );
    let actions = table(
        &["Action", "What it does", "Modes"],
        keymap::ACTIONS.iter().map(|(name, _, what)| {
            vec![format!("`{name}`"), what.en.to_string(), action_modes(name)]
        }),
    );
    let ai_actions = table(
        &["Action", "What it does"],
        keymap::AI_ACTIONS.iter().filter_map(|name| {
            let (_, _, what) = keymap::ai_action(name)?;
            Some(vec![format!("`{name}`"), what.en.to_string()])
        }),
    );
    let fields = table(
        &["Field", "Effect"],
        config::COMMAND_FIELDS.iter().map(|(name, what)| {
            let values = match *name {
                "mode" => crate::external::RunMode::NAMES,
                "wait" => crate::external::Wait::NAMES,
                "remote" => crate::external::Remote::NAMES,
                _ => &[],
            };
            let what = if values.is_empty() {
                what.to_string()
            } else {
                let v: Vec<String> = values.iter().map(|v| format!("`\"{v}\"`")).collect();
                format!("{what}. Values: {}", v.join(" / "))
            };
            vec![format!("`{name}`"), what]
        }),
    );
    let placeholders = table(
        &["Placeholder", "Stands for"],
        VARS.iter()
            .map(|(name, var)| vec![format!("`{{{name}}}`"), var.description().to_string()]),
    );
    TEMPLATE
        .replace("{{SETTINGS}}", &settings)
        .replace("{{KEY_NOTATION}}", &crate::config_cli::key_notation())
        .replace("{{MODES}}", &modes)
        .replace("{{AI_ACTIONS}}", &ai_actions)
        .replace("{{ACTIONS}}", &actions)
        .replace("{{COMMAND_FIELDS}}", &fields)
        .replace("{{PLACEHOLDERS}}", &placeholders)
}

/// The guide as a Claude Code skill (`SKILL.md`).
pub fn skill() -> String {
    format!("{SKILL_HEADER}{}", guide())
}

/// Where the skill goes under `base` (the home folder, or the project
/// for `--project`).
pub fn skill_path(base: &Path) -> PathBuf {
    base.join(".claude")
        .join("skills")
        .join(SKILL_NAME)
        .join("SKILL.md")
}

/// Write the skill under `base`. An existing file that differs is kept
/// unless `force`. Returns what to tell the user; `Err` when nothing was
/// written because of that file or an I/O error.
pub fn install(base: &Path, force: bool) -> Result<String, String> {
    let path = skill_path(base);
    let text = skill();
    match std::fs::read_to_string(&path) {
        Ok(old) if old == text => {
            return Ok(format!("{}: already up to date", path.display()));
        }
        Ok(_) if !force => {
            return Err(format!(
                "{}: exists and differs from this kura's guide; not overwritten (--force overwrites it)",
                path.display()
            ));
        }
        _ => {}
    }
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, &text)
    };
    write().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(format!("{}: installed", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guide_lists_everything() {
        let g = guide();
        assert!(!g.contains("{{SETTINGS}}") && !g.contains("{{ACTIONS}}"));
        assert!(!g.contains("{{AI_ACTIONS}}"));
        // The actions AI may use are listed in a table of their own.
        let (_, msg) = g.split_once("## `kura msg`").unwrap();
        for name in keymap::AI_ACTIONS {
            assert!(msg.contains(&format!("| `{name}` |")), "{name}");
        }
        for (name, _, _) in keymap::ACTIONS {
            if keymap::ai_action(name).is_none() {
                assert!(!msg.contains(&format!("| `{name}` |")), "{name}");
            }
        }
        for s in config::SETTINGS {
            assert!(
                g.contains(&format!("`[{}]` `{}`", s.section, s.key)),
                "{s:?}"
            );
            assert!(g.contains(s.description), "{s:?}");
            if let Some(env) = s.env {
                assert!(g.contains(env), "{env}");
            }
        }
        for m in KeyMode::ALL {
            assert!(g.contains(&format!("`{}`", m.name())), "{}", m.name());
        }
        for (name, _, _) in keymap::ACTIONS {
            assert!(g.contains(&format!("`{name}`")), "{name}");
        }
        for (name, _) in VARS {
            assert!(g.contains(&format!("`{{{name}}}`")), "{name}");
        }
        for var in crate::external::ENV_VARS {
            assert!(g.contains(var), "{var}");
        }
        for (field, _) in config::COMMAND_FIELDS {
            assert!(g.contains(&format!("`{field}`")), "{field}");
        }
        for (key, _) in keymap::NAMED_KEYS {
            assert!(g.contains(key), "{key}");
        }
        for needed in [
            "kura config check",
            "kura config path",
            "kura config schema",
            "Ctrl-r",
            "https://hanafsky.com/Kura/docs/ai-safety/",
            "AI guard refused",
            "kura msg",
            "kura msg do",
            "kura msg run",
            "kura msg state",
            "kura msg plan",
            "--no-wait",
            "\"version\": 1",
            "the user approves",
            "\"reason\":\"rejected\"",
            "`u`",
            "--pane",
            "ai = true",
            "[ai] deny",
            "[ai] allow",
            "permissions.deny",
            "every** request from an AI",
        ] {
            assert!(g.contains(needed), "{needed}");
        }
    }

    #[test]
    fn the_docs_list_exactly_the_actions_ai_may_use() {
        for (file, text) in [
            ("agents.md", include_str!("../site/content/docs/agents.md")),
            (
                "agents.ja.md",
                include_str!("../site/content/docs/agents.ja.md"),
            ),
        ] {
            let (_, msg) = text.split_once("## `kura msg`").unwrap();
            // The table of actions: its rows start with an action name.
            let rows: Vec<&str> = msg.lines().filter(|l| l.starts_with("| `")).collect();
            let listed = |name: &str| rows.iter().any(|r| r.contains(&format!("`{name}`")));
            for name in keymap::AI_ACTIONS {
                assert!(listed(name), "{file}: {name}");
            }
            for (name, _, _) in keymap::ACTIONS {
                if keymap::ai_action(name).is_none() {
                    assert!(!listed(name), "{file}: {name}");
                }
            }
        }
    }

    #[test]
    fn every_example_of_the_guide_and_the_docs_is_a_valid_config() {
        let docs = [
            ("guide", guide()),
            (
                "ai-config.md",
                include_str!("../site/content/docs/ai-config.md").to_string(),
            ),
            (
                "ai-config.ja.md",
                include_str!("../site/content/docs/ai-config.ja.md").to_string(),
            ),
        ];
        for (file, text) in docs {
            let mut blocks = 0;
            for block in text.split("```toml\n").skip(1) {
                let block = block.split("```").next().unwrap();
                let (_, errors) = config::parse(block);
                assert!(errors.is_empty(), "{file}: {block}\n{errors:?}");
                blocks += 1;
            }
            assert!(blocks >= 5, "{file}: {blocks}");
        }
    }

    #[test]
    fn the_example_plan_of_the_guide_parses() {
        let g = guide();
        let (_, rest) = g.split_once("```json\n").unwrap();
        let block = rest.split("```").next().unwrap();
        let value: serde_json::Value = serde_json::from_str(block).unwrap();
        let plan = crate::plan::parse(value, std::path::Path::new("/p")).unwrap();
        assert_eq!(plan.steps.len(), 6);
        // Every operation is shown.
        for op in ["move", "copy", "rename", "mkdir", "trash"] {
            assert!(block.contains(&format!("\"op\": \"{op}\"")), "{op}");
        }
    }

    #[test]
    fn the_skill_has_frontmatter() {
        let s = skill();
        assert!(s.starts_with("---\nname: kura-config\ndescription: "));
        assert!(s.contains("\n---\n\n# "));
    }

    #[test]
    fn install_writes_once_and_keeps_a_changed_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = skill_path(tmp.path());
        assert!(path.ends_with(".claude/skills/kura-config/SKILL.md"));
        let msg = install(tmp.path(), false).unwrap();
        assert!(msg.ends_with("installed"), "{msg}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), skill());
        let msg = install(tmp.path(), false).unwrap();
        assert!(msg.ends_with("already up to date"), "{msg}");
        std::fs::write(&path, "my own notes").unwrap();
        let err = install(tmp.path(), false).unwrap_err();
        assert!(err.contains("exists and differs"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "my own notes");
        let msg = install(tmp.path(), true).unwrap();
        assert!(msg.ends_with("installed"), "{msg}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), skill());
    }
}
