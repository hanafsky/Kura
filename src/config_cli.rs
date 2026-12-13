//! `kura config check | schema | path`: the config file for scripts and
//! AI agents. The schema is made from the same tables the checks use
//! ([`config::SETTINGS`], [`keymap::ACTIONS`], the modes, the placeholders),
//! so it cannot drift from them.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::config::{self, ConfigError, Kind};
use crate::external::{Remote, RunMode, Wait, VARS};
use crate::keymap::{self, KeyMode};

/// What `kura config check` prints (stdout) and its exit status. `file`
/// is the file to check; `None` checks the one kura reads.
pub fn check(file: Option<&Path>, json: bool) -> (String, i32) {
    let (path, explicit) = match file {
        Some(f) => (f.to_path_buf(), true),
        None => match config::path_from_env() {
            Some(p) => p,
            None => return no_location(),
        },
    };
    if !explicit && !path.exists() {
        let text = if json {
            report_json(&path, false, &[], &[])
        } else {
            format!(
                "{}: no config file (kura uses the defaults)\n",
                path.display()
            )
        };
        return (text, 0);
    }
    let (config, errors) = config::read_file(&path, explicit);
    let warnings = config.warnings;
    let text = if json {
        report_json(&path, true, &errors, &warnings)
    } else {
        // Warnings do not make the file fail the check.
        let mut lines: Vec<String> = warnings
            .iter()
            .map(|w| format!("warning: {}", config::error_line(&path, w)))
            .collect();
        if errors.is_empty() {
            lines.push(format!("{}: ok", path.display()));
        } else {
            lines.extend(errors.iter().map(|e| config::error_line(&path, e)));
            lines.push(format!("{} mistake(s)", errors.len()));
        }
        lines.join("\n") + "\n"
    };
    (text, i32::from(!errors.is_empty()))
}

fn no_location() -> (String, i32) {
    (
        "kura: no place for a config file: set KURA_CONFIG, XDG_CONFIG_HOME or HOME\n".into(),
        1,
    )
}

/// `--json`: `{"file", "exists", "ok", "errors" / "warnings": [{"line", "item",
/// "reason"}]}`; `line` is null for a mistake that has none.
fn report_json(
    path: &Path,
    exists: bool,
    errors: &[ConfigError],
    warnings: &[ConfigError],
) -> String {
    let list = |errors: &[ConfigError]| -> Vec<Value> {
        errors
            .iter()
            .map(|e| json!({"line": e.line, "item": e.item, "reason": e.reason.en}))
            .collect()
    };
    let report = json!({
        "file": path.display().to_string(),
        "exists": exists,
        "ok": errors.is_empty(),
        "errors": list(errors),
        "warnings": list(warnings),
    });
    format!("{report:#}\n")
}

/// What `kura config path` prints and its exit status.
pub fn path() -> (String, i32) {
    match config::path_from_env() {
        Some((p, _)) => (format!("{}\n", p.display()), 0),
        None => no_location(),
    }
}

/// How keys are written (`[keys.<mode>]` and `key` of a command).
pub fn key_notation() -> String {
    let names: Vec<&str> = keymap::NAMED_KEYS.iter().map(|(n, _)| *n).collect();
    format!(
        "A single character (\"a\", \"A\" is Shift-a, \"<\"), \"ctrl-<key>\" (\"ctrl-o\"), \"F1\"..\"F12\", or one of: {}. Names are case-insensitive.",
        names.join(", ")
    )
}

/// The JSON Schema of a setting's values.
fn kind_schema(kind: Kind) -> Value {
    match kind {
        Kind::Text | Kind::Path => json!({"type": "string", "minLength": 1}),
        Kind::Bool => json!({"type": "boolean"}),
        Kind::OneOf(values) => json!({"type": "string", "enum": values}),
        Kind::CellSize => json!({"type": "string", "pattern": "^[0-9]+x[0-9]+$"}),
        Kind::PageSize => json!({"type": "string", "pattern": "^ *[0-9]+ *[xX] *[0-9]+ *$"}),
        Kind::Size => json!({"oneOf": [
            {"type": "integer", "minimum": 1},
            {"type": "string", "pattern": "^ *[0-9]+ *([Bb]|[KkMmGg][Ii]?[Bb])? *$"},
        ]}),
        Kind::List => json!({"type": "array", "items": {"type": "string", "minLength": 1}}),
        Kind::Percent => json!({
            "type": "integer",
            "minimum": config::PERCENT_MIN,
            "maximum": config::PERCENT_MAX,
        }),
        Kind::WheelRows => json!({
            "type": "integer",
            "minimum": config::WHEEL_ROWS_MIN,
            "maximum": config::WHEEL_ROWS_MAX,
        }),
        Kind::Count => json!({"type": "integer", "minimum": 1}),
        Kind::Scale => json!({"oneOf": [
            {"type": "integer", "minimum": 1, "maximum": crate::zoom::SCALE_MAX},
            {"const": "auto"},
        ]}),
        Kind::Command => json!({"oneOf": [
            {"type": "string", "minLength": 1},
            {"type": "array", "items": {"type": "string"}, "minItems": 1},
        ]}),
    }
}

/// The JSON Schema (draft 2020-12) of the config file.
pub fn schema() -> Value {
    let mut sections: Map<String, Value> = Map::new();
    for s in config::SETTINGS {
        let mut prop = kind_schema(s.kind);
        let mut description = s.description.to_string();
        if let Some(env) = s.env {
            description.push_str(&format!(" (the environment variable {env} wins over it)"));
        }
        prop["description"] = description.into();
        let section = sections.entry(s.section).or_insert_with(
            || json!({"type": "object", "additionalProperties": false, "properties": {}}),
        );
        section["properties"][s.key] = prop;
    }
    let mut modes = Map::new();
    for mode in KeyMode::ALL {
        let mut actions: Vec<&str> = keymap::mode_actions(mode);
        actions.push(keymap::UNBIND);
        modes.insert(
            mode.name().into(),
            json!({
                "type": "object",
                "description": format!("Keys of the {} (\"key\" = \"action\", or \"none\" to remove the key)", mode.title()),
                "propertyNames": {"description": key_notation()},
                "additionalProperties": {"type": "string", "enum": actions},
            }),
        );
    }
    sections.insert(
        "keys".into(),
        json!({"type": "object", "additionalProperties": false, "properties": modes}),
    );
    let placeholders: Vec<String> = VARS
        .iter()
        .map(|(name, var)| format!("{{{name}}}: {}", var.description()))
        .collect();
    let description = |name: &str| {
        config::COMMAND_FIELDS
            .iter()
            .find(|(f, _)| *f == name)
            .map_or("", |(_, d)| *d)
    };
    let run_description = format!(
        "{}. Placeholders: {}. {{{{ and }}}} are braces.",
        description("run"),
        placeholders.join("; ")
    );
    sections.insert(
        "commands".into(),
        json!({
            "type": "array",
            "description": "External commands ([[commands]]), run with their key in the file list or from the menu (:)",
            "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "run"],
                "properties": {
                    "name": {"type": "string", "minLength": 1, "description": description("name")},
                    "run": {
                        "description": run_description,
                        "oneOf": [
                            {"type": "string", "minLength": 1},
                            {"type": "array", "minItems": 1, "items": {"type": "string"}},
                        ],
                    },
                    "key": {"type": "string", "description": format!("{} {}", description("key"), key_notation())},
                    "mode": {"type": "string", "enum": RunMode::NAMES, "description": description("mode")},
                    "wait": {"type": "string", "enum": Wait::NAMES, "description": description("wait")},
                    "remote": {"type": "string", "enum": Remote::NAMES, "description": description("remote")},
                    "ai": {"type": "boolean", "description": description("ai")},
                },
            },
        }),
    );
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "kura config.toml",
        "description": "The config file of kura. Check it with `kura config check`.",
        "type": "object",
        "additionalProperties": false,
        "properties": sections,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_lists_every_mistake_and_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(
            &file,
            "[general]\nwatch = \"sometimes\"\n\n[keys.filer]\n\"c\" = \"copy_everything\"\n\
             [ai]\nallow = [\"*.md\"]\n",
        )
        .unwrap();
        let (text, status) = check(Some(&file), false);
        assert_eq!(status, 1);
        let f = file.display();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(
            lines[0].starts_with(&format!(
                "{f}:2: general.watch: \"sometimes\" is not one of"
            )),
            "{text}"
        );
        assert_eq!(
            lines[1],
            format!("{f}:5: keys.filer.c: unknown action \"copy_everything\"")
        );
        assert_eq!(
            lines[2],
            format!("{f}:7: ai.allow: \"*.md\": patterns are not allowed")
        );
        assert_eq!(lines[3], "3 mistake(s)");
    }

    #[test]
    fn check_passes_a_good_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, "[general]\nopener = \"zed\"\n").unwrap();
        assert_eq!(
            check(Some(&file), false),
            (format!("{}: ok\n", file.display()), 0)
        );
        let (text, status) = check(Some(&file), true);
        assert_eq!(status, 0);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["errors"], json!([]));
    }

    #[test]
    fn check_warns_about_a_removed_name_but_passes() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, "[preview]\nherdr_zoom = false\n").unwrap();
        let f = file.display();
        assert_eq!(
            check(Some(&file), false),
            (
                format!(
                    "warning: {f}:2: preview.herdr_zoom: removed in kura 2.0 and not read: use `pane_zoom` instead of `herdr_zoom`\n{f}: ok\n"
                ),
                0
            )
        );
        let (text, status) = check(Some(&file), true);
        assert_eq!(status, 0);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["warnings"][0]["item"], "preview.herdr_zoom");
    }

    #[test]
    fn check_json_and_a_missing_named_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, "[general]\nwatch = 1\nwatch2 = \"x\"\n[bad\n").unwrap();
        let (text, status) = check(Some(&file), true);
        assert_eq!(status, 1);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["exists"], true);
        assert_eq!(v["file"], file.display().to_string());
        let errors = v["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 3, "{text}");
        assert_eq!(errors[0]["line"], 2);
        assert_eq!(errors[0]["item"], "general.watch");
        assert_eq!(errors[0]["reason"], "must be a string, not an integer");
        // A named file that is not there is a mistake without a line.
        let gone = tmp.path().join("gone.toml");
        let (text, status) = check(Some(&gone), false);
        assert_eq!(status, 1);
        assert!(text.starts_with(&format!("{}: ", gone.display())), "{text}");
        let (text, _) = check(Some(&gone), true);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["errors"][0]["line"], Value::Null);
    }

    #[test]
    fn the_schema_has_every_setting_mode_action_and_placeholder() {
        let schema = schema();
        let props = &schema["properties"];
        for s in config::SETTINGS {
            let p = &props[s.section]["properties"][s.key];
            assert!(p.is_object(), "{s:?}");
            assert!(p["description"].as_str().unwrap().contains(s.description));
        }
        for mode in KeyMode::ALL {
            let actions = &props["keys"]["properties"][mode.name()]["additionalProperties"]["enum"];
            let actions: Vec<&str> = actions
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap())
                .collect();
            for a in keymap::mode_actions(mode) {
                assert!(actions.contains(&a), "{a}");
            }
            assert!(actions.contains(&"none"));
        }
        // Every action is somewhere.
        let text = schema.to_string();
        for (name, _, _) in keymap::ACTIONS {
            assert!(text.contains(&format!("\"{name}\"")), "{name}");
        }
        let command = &props["commands"]["items"];
        for (field, _) in config::COMMAND_FIELDS {
            assert!(command["properties"][field].is_object(), "{field}");
        }
        let run = command["properties"]["run"]["description"]
            .as_str()
            .unwrap();
        for (name, _) in VARS {
            assert!(run.contains(&format!("{{{name}}}")), "{name}");
        }
        assert_eq!(command["properties"]["mode"]["enum"], json!(RunMode::NAMES));
        assert_eq!(schema["additionalProperties"], false);
    }
}
