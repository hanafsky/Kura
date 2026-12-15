//! The config file (`config.toml`): where it is, what it may contain
//! ([`SETTINGS`], [`crate::keymap`]) and how it is checked ([`parse`]).
//!
//! The file is read at startup (see [`load`] and [`init`]) and again when
//! the user asks (`reload_config`, see [`guarded_changes`]). A setting
//! that has an environment variable is overridden by it ([`env_or`]).
//! Mistakes never stop kura: each one is reported with its line and the
//! item keeps its default. `kura config check` lists them all
//! ([`error_line`]). Tests never read a config file, so they always see
//! the defaults.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use toml::de::{DeTable, DeValue};
use toml::Spanned;

use crate::external::{External, RunMode, Template};
use crate::fs_utils::SortBy;
use crate::i18n::{tt, Text, Tr};
use crate::keymap::{self, Key, KeyMode, Keymap};

/// Environment variable naming the config file to read instead of the
/// default one.
pub const CONFIG_ENV: &str = "KURA_CONFIG";

/// The values a setting accepts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Any string.
    Text,
    /// A path; a leading `~/` means the home directory.
    Path,
    /// `true` or `false`.
    Bool,
    /// One of these strings.
    OneOf(&'static [&'static str]),
    /// `WIDTHxHEIGHT` in pixels, e.g. `"12x32"`.
    CellSize,
    /// `"auto"` or a whole number from 1 to [`crate::zoom::SCALE_MAX`].
    Scale,
    /// A size in bytes above 0: an integer, or a string with a unit such
    /// as `"64MiB"` or `"200MB"` (see [`parse_size`]).
    Size,
    /// A list of strings (paths or patterns).
    List,
    /// A whole number of percent, from [`PERCENT_MIN`] to [`PERCENT_MAX`].
    Percent,
    /// Rows the mouse wheel moves, from [`WHEEL_ROWS_MIN`] to
    /// [`WHEEL_ROWS_MAX`].
    WheelRows,
    /// A whole number above 0.
    Count,
    /// `WIDTHxHEIGHT` in pixels for a page, each from
    /// [`crate::html::SIZE_MIN`] to [`crate::html::SIZE_MAX`].
    PageSize,
    /// A command: a string split into words like `run` of `[[commands]]`
    /// ([`crate::external::split_words`]), or a list of words. Kept as
    /// one string that splits back into the same words.
    Command,
}

/// Range of [`Kind::Percent`].
pub const PERCENT_MIN: i64 = 10;
pub const PERCENT_MAX: i64 = 90;

/// Range of [`Kind::WheelRows`].
pub const WHEEL_ROWS_MIN: i64 = 1;
pub const WHEEL_ROWS_MAX: i64 = 20;

/// One setting of the config file: `[section] key = value`.
#[derive(Debug)]
pub struct Setting {
    pub section: &'static str,
    pub key: &'static str,
    pub kind: Kind,
    /// The environment variable that overrides it, if any.
    pub env: Option<&'static str>,
    /// For the agent guide and the schema (`kura config schema`).
    pub description: &'static str,
}

const fn setting(
    section: &'static str,
    key: &'static str,
    kind: Kind,
    env: Option<&'static str>,
    description: &'static str,
) -> Setting {
    Setting {
        section,
        key,
        kind,
        env,
        description,
    }
}

/// Sort orders for `[startup] sort`, as shown in the pane title.
pub const SORT_NAMES: &[&str] = &["name", "ext", "size", "mtime", "ctime"];

/// Values of `[agent] on_done`.
pub const ON_DONE: &[&str] = &["notify", "open_changes", "off"];

/// What kura does when an agent finishes (`[agent] on_done`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnDone {
    /// Re-read the panes (and the `A` list) and say so.
    Notify,
    /// Like `Notify`, and open the `A` list when the file list is shown.
    OpenChanges,
    /// Nothing.
    Off,
}

/// Every setting besides the keys (`[keys.<mode>]`, see
/// [`crate::keymap`]).
pub const SETTINGS: &[Setting] = &[
    setting(
        "general",
        "opener",
        Kind::Text,
        Some("KURA_OPENER"),
        "Program for `o`, e.g. \"code -r\" (run as <program> <args...> <path>)",
    ),
    setting(
        "general",
        "watch",
        Kind::OneOf(&["native", "poll", "off"]),
        Some("KURA_WATCH"),
        "How the panes notice changes: OS events, a re-scan every second, or not at all",
    ),
    setting(
        "general",
        "free_space",
        Kind::Bool,
        None,
        "Show the free space of each pane's disk in the bottom border of the pane (default true)",
    ),
    setting(
        "general",
        "history_persist",
        Kind::Bool,
        None,
        "Keep each pane's folder history (`H`, `Ctrl-o`) in the state folder for the next start (default true); false neither reads nor writes it",
    ),
    setting(
        "general",
        "input_source",
        Kind::Text,
        None,
        "macOS input source selected at startup, or \"off\" to keep the current one",
    ),
    setting(
        "general",
        "lang",
        Kind::OneOf(crate::i18n::CHOICES),
        Some("KURA_LANG"),
        "Language of the screen: \"en\", \"ja\" or \"auto\" (from LC_ALL / LC_MESSAGES / LANG)",
    ),
    setting(
        "general",
        "line_numbers",
        Kind::OneOf(crate::line_numbers::CHOICES),
        None,
        "Numbers on the left of the file list: \"relative\" (default: the cursor row its own number, the others how far they are from it, for `12j`), \"absolute\" or \"off\"",
    ),
    setting(
        "general",
        "mouse",
        Kind::Bool,
        Some("KURA_MOUSE"),
        "Use the mouse: click, double-click, wheel and drag the border between the panes (default false: a drag selects text in the terminal); the variable takes on / true to turn it on",
    ),
    setting(
        "general",
        "wheel_rows",
        Kind::WheelRows,
        None,
        "Rows one turn of the mouse wheel moves in a list, the text viewer and the diff, from 1 to 20 (default 1)",
    ),
    setting(
        "general",
        "zoxide_add",
        Kind::Bool,
        Some("KURA_ZOXIDE_ADD"),
        "Hand the folders you move to to `zoxide add` (default false); the variable takes true / false",
    ),
    setting(
        "preview",
        "image_protocol",
        Kind::OneOf(&["auto", "kitty", "sixel", "iterm2", "halfblocks"]),
        Some("KURA_IMAGE_PROTOCOL"),
        "Graphics protocol for image previews (auto: detect)",
    ),
    setting(
        "preview",
        "cell_size",
        Kind::CellSize,
        Some("KURA_CELL_SIZE"),
        "Cell size in pixels for terminals that do not report it, e.g. \"12x32\". Inside herdr and other multiplexers, try without it first: with Kitty kura states the cells an image takes, so a wrong guess of the multiplexer no longer cuts the image off",
    ),
    setting(
        "preview",
        "image_scale",
        Kind::Scale,
        None,
        "With the Kitty protocol, make images with this many times the pixels of the cells they take, for the terminal to shrink: sharper on a screen with small or guessed cells (8x16). \"auto\" (default): 2 for 8x16 cells, 1 for 12x32 and larger; or 1 to 4. Never more pixels than the image has",
    ),
    setting(
        "preview",
        "remote_max_size",
        Kind::Size,
        None,
        "Largest file on an ssh host fetched for an image / video / document preview, e.g. \"64MiB\" (default), \"200MB\" or a number of bytes",
    ),
    setting(
        "preview",
        "fullscreen",
        Kind::Bool,
        None,
        "Open the image / video / document preview over the whole screen (default false); `f` switches it, and the next preview opens the way the last one was left",
    ),
    setting(
        "preview",
        "pane_zoom",
        Kind::Bool,
        None,
        "Inside herdr (not Herdr.app, tmux or Rex), also zoom kura's pane while the preview covers the screen or a video plays (`w`), and unzoom it afterwards unless it was zoomed before (default true)",
    ),
    setting(
        "preview",
        "video_player",
        Kind::Command,
        None,
        "Command `w` plays a video with, e.g. \"mpv --vo=tct -- {path}\" (split into words like `run` of [[commands]], no shell; `{path}` is the video, added at the end when missing). Default: mpv with --vo chosen from the image protocol",
    ),
    setting(
        "preview",
        "html",
        Kind::Bool,
        None,
        "Show HTML files as images drawn by the Chrome, Chromium or Edge on this machine, without the network (default true); false: as text, as before",
    ),
    setting(
        "preview",
        "html_size",
        Kind::PageSize,
        None,
        "Window an HTML file is drawn in, WIDTHxHEIGHT in pixels (default \"1920x1080\")",
    ),
    setting(
        "preview",
        "html_renderer",
        Kind::Command,
        None,
        "Command drawing an HTML file into a PNG instead of the browser, e.g. \"wkhtmltoimage --width {width} {path} {out}\" (split into words like `run` of [[commands]], no shell; `{path}`, `{url}`, `{out}` (needed), `{width}`, `{height}`). An image taller than the page is cut into pages. kura does not cut the network for it",
    ),
    setting(
        "agent",
        "clipboard",
        Kind::OneOf(&["auto", "osc52", "native"]),
        Some("KURA_CLIPBOARD"),
        "How `Y` copies where it cannot type into an agent pane (outside herdr, tmux and Rex)",
    ),
    setting(
        "agent",
        "at_path",
        Kind::OneOf(&["relative", "absolute"]),
        Some("KURA_AT_PATH"),
        "Paths written by `Y`: relative to the start directory, or absolute",
    ),
    setting(
        "agent",
        "send_confirm",
        Kind::OneOf(&["auto", "always"]),
        Some("KURA_SEND_CONFIRM"),
        "In herdr, tmux and Rex, ask which agent to send to even when there is only one, and before `Y` sends to Claude Code connected with /ide (always)",
    ),
    setting(
        "agent",
        "log",
        Kind::Path,
        Some("KURA_AGENT_LOG"),
        "Log of the files the agent edited, read by `A`",
    ),
    setting(
        "agent",
        "on_done",
        Kind::OneOf(ON_DONE),
        None,
        "When an agent in herdr / Herdr.app finishes its work: re-read the panes and say so (notify), also open the `A` list (open_changes), or nothing (off)",
    ),
    setting(
        "agent",
        "claude_ide",
        Kind::Bool,
        None,
        "Experimental: let Claude Code connect to kura with `/ide` (its unofficial IDE protocol), and `Y` send the marked entries to it as @ mentions while it is connected; its edits then show in kura as diffs, answered in Claude Code (default false)",
    ),
    setting(
        "startup",
        "sort",
        Kind::OneOf(SORT_NAMES),
        None,
        "Sort order of both panes (default: by name, byte order)",
    ),
    setting(
        "startup",
        "reverse",
        Kind::Bool,
        None,
        "Reverse the sort order",
    ),
    setting(
        "startup",
        "dirs_first",
        Kind::Bool,
        None,
        "List folders before files (default true)",
    ),
    setting(
        "startup",
        "hidden",
        Kind::Bool,
        None,
        "Show hidden (dot) files (default true); false starts with them and the names of `hide` hidden",
    ),
    setting(
        "startup",
        "hide",
        Kind::List,
        None,
        "Names not listed, shown again by `.` with the dot files, written like the patterns of `+` (default [\"*:Zone.Identifier\"]; [] hides nothing)",
    ),
    setting(
        "startup",
        "columns",
        Kind::Bool,
        None,
        "Show the size and date columns (default true)",
    ),
    setting(
        "startup",
        "pane_ratio",
        Kind::Percent,
        None,
        "Width of the left pane in percent of the screen, from 10 to 90 (default 50); `{` `}` `_` and the mouse change it while kura runs",
    ),
    setting(
        "search",
        "migemo",
        Kind::OneOf(&["auto", "kana", "off"]),
        Some("KURA_MIGEMO"),
        "Find Japanese names by romaji in `/`: kana, and kanji when cmigemo is installed (auto, default); kana only; or off",
    ),
    setting(
        "search",
        "migemo_dict",
        Kind::Path,
        Some("KURA_MIGEMO_DICT"),
        "cmigemo's dictionary (default: looked for where Homebrew and Linux packages put it)",
    ),
    setting(
        "ai",
        "allow",
        Kind::List,
        None,
        "More folders requests from an AI may touch (besides the start folder and its worktrees); \"host:/path\" for an ssh host",
    ),
    setting(
        "ai",
        "deny",
        Kind::List,
        None,
        "Places requests from an AI may never touch, e.g. \"~/.ssh\", \"*.pem\", \".env\"",
    ),
    setting(
        "ai",
        "claude_settings",
        Kind::Bool,
        None,
        "Also deny what Claude Code's permissions.deny Read(...) rules deny (default true)",
    ),
    setting(
        "log",
        "human_changes",
        Kind::Bool,
        None,
        "Log what you do to files in kura (copy, move, rename, new folder, Trash, delete, undo, plans) for AI to read with `kura log` (default true)",
    ),
    setting(
        "log",
        "private",
        Kind::List,
        None,
        "More places never written in that log (besides [ai] deny, Claude Code's Read(...) rules and ~/.ssh, ~/.aws, ...), written like [ai] deny",
    ),
    setting(
        "log",
        "keep_days",
        Kind::Count,
        None,
        "Days the log keeps a line (default 7)",
    ),
    setting(
        "log",
        "keep_lines",
        Kind::Count,
        None,
        "Lines the log keeps at most (default 10000)",
    ),
];

/// The setting `section.key`.
pub fn find_setting(section: &str, key: &str) -> Option<&'static Setting> {
    SETTINGS
        .iter()
        .find(|s| s.section == section && s.key == key)
}

/// A value from the config file.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Bool(bool),
    List(Vec<String>),
}

/// The settings given in the config file (the keys are separate).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// By `(section, key)` of [`SETTINGS`]; only valid values.
    values: BTreeMap<(&'static str, &'static str), Value>,
}

impl Settings {
    const fn empty() -> Self {
        Settings {
            values: BTreeMap::new(),
        }
    }

    fn text(&self, section: &str, key: &str) -> Option<&str> {
        match self
            .values
            .iter()
            .find(|((s, k), _)| *s == section && *k == key)
        {
            Some((_, Value::Text(t))) => Some(t),
            _ => None,
        }
    }

    fn flag(&self, section: &str, key: &str) -> Option<bool> {
        match self
            .values
            .iter()
            .find(|((s, k), _)| *s == section && *k == key)
        {
            Some((_, Value::Bool(b))) => Some(*b),
            _ => None,
        }
    }

    /// The strings of a list setting (empty when not given).
    pub fn list(&self, section: &str, key: &str) -> Vec<String> {
        match self
            .values
            .iter()
            .find(|((s, k), _)| *s == section && *k == key)
        {
            Some((_, Value::List(l))) => l.clone(),
            _ => Vec::new(),
        }
    }

    /// `[preview] remote_max_size` in bytes (default
    /// [`crate::preview::REMOTE_PREVIEW_MAX`]).
    pub fn remote_preview_max(&self) -> u64 {
        self.text("preview", "remote_max_size")
            .and_then(|t| parse_size(t).ok())
            .unwrap_or(crate::preview::REMOTE_PREVIEW_MAX)
    }

    /// `[preview] image_scale` (default [`crate::zoom::Scale::Auto`]).
    pub fn image_scale(&self) -> crate::zoom::Scale {
        self.text("preview", "image_scale")
            .and_then(crate::zoom::parse_scale)
            .unwrap_or_default()
    }

    /// `[preview] fullscreen` (default false).
    pub fn preview_fullscreen(&self) -> bool {
        self.flag("preview", "fullscreen").unwrap_or(false)
    }

    /// `[preview] video_player` split into words (checked when read), or
    /// None for the default ([`crate::video`]).
    pub fn video_player(&self) -> Option<Vec<String>> {
        self.text("preview", "video_player")
            .and_then(|t| crate::external::split_words(t).ok())
            .filter(|words| !words.is_empty())
    }

    /// `[preview] html` (default true).
    pub fn preview_html(&self) -> bool {
        self.flag("preview", "html").unwrap_or(true)
    }

    /// `[preview] html_size` (default [`crate::html::DEFAULT_SIZE`]).
    pub fn html_size(&self) -> (u32, u32) {
        self.text("preview", "html_size")
            .and_then(crate::html::parse_size)
            .unwrap_or(crate::html::DEFAULT_SIZE)
    }

    /// `[preview] html_renderer` split into words (checked when read), or
    /// None for the browser ([`crate::html`]).
    pub fn html_renderer(&self) -> Option<Vec<String>> {
        self.text("preview", "html_renderer")
            .and_then(|t| crate::external::split_words(t).ok())
            .filter(|words| !words.is_empty())
    }

    /// `[preview] pane_zoom` (default true).
    pub fn preview_pane_zoom(&self) -> bool {
        self.flag("preview", "pane_zoom").unwrap_or(true)
    }

    /// `[agent] on_done` (default [`OnDone::Notify`]).
    pub fn agent_on_done(&self) -> OnDone {
        match self.text("agent", "on_done") {
            Some("open_changes") => OnDone::OpenChanges,
            Some("off") => OnDone::Off,
            _ => OnDone::Notify,
        }
    }

    /// `[agent] claude_ide` (default false).
    pub fn claude_ide(&self) -> bool {
        self.flag("agent", "claude_ide").unwrap_or(false)
    }

    /// `[startup] pane_ratio`: the left pane's share of the width in
    /// thousandths (default half).
    pub fn pane_ratio(&self) -> u16 {
        self.text("startup", "pane_ratio")
            .and_then(|t| t.parse::<u16>().ok())
            .map_or(crate::mouse::EQUAL_RATIO, crate::mouse::ratio_from_percent)
    }

    /// `[general] wheel_rows`: rows one turn of the wheel moves (default
    /// [`crate::mouse::WHEEL_ROWS`]).
    pub fn wheel_rows(&self) -> usize {
        self.text("general", "wheel_rows")
            .and_then(|t| t.parse::<usize>().ok())
            .unwrap_or(crate::mouse::WHEEL_ROWS)
    }

    /// `[general] line_numbers` (default relative, #228).
    pub fn line_numbers(&self) -> crate::line_numbers::LineNumbers {
        self.text("general", "line_numbers")
            .and_then(crate::line_numbers::LineNumbers::from_name)
            .unwrap_or(crate::line_numbers::LineNumbers::Relative)
    }

    /// `[general] free_space`: show the free space of the panes' disks
    /// (default true).
    pub fn free_space(&self) -> bool {
        self.flag("general", "free_space").unwrap_or(true)
    }

    /// `[general] history_persist` (default true).
    pub fn history_persist(&self) -> bool {
        self.flag("general", "history_persist").unwrap_or(true)
    }

    /// `[log] human_changes` (default true).
    pub fn log_human_changes(&self) -> bool {
        self.flag("log", "human_changes").unwrap_or(true)
    }

    /// `[log] keep_days` and `[log] keep_lines`.
    pub fn log_keep(&self) -> crate::human_log::Keep {
        let count = |key| self.text("log", key).and_then(|t| t.parse::<u64>().ok());
        let d = crate::human_log::Keep::default();
        crate::human_log::Keep {
            days: count("keep_days").unwrap_or(d.days),
            lines: count("keep_lines")
                .map_or(d.lines, |n| usize::try_from(n).unwrap_or(usize::MAX)),
        }
    }

    /// `[ai] claude_settings` (default true).
    pub fn ai_claude_settings(&self) -> bool {
        self.flag("ai", "claude_settings").unwrap_or(true)
    }

    /// The value of the setting read from `env`, in the form that
    /// variable takes. A leading `~/` of a path is expanded with `home`.
    pub fn env_value(&self, env: &str, home: Option<&OsStr>) -> Option<OsString> {
        let s = SETTINGS.iter().find(|s| s.env == Some(env))?;
        if s.kind == Kind::Bool {
            return self.flag(s.section, s.key).map(|b| b.to_string().into());
        }
        let value = self.text(s.section, s.key)?;
        if s.kind == Kind::Path {
            return Some(expand_home(value, home).into_os_string());
        }
        Some(value.into())
    }

    /// The input source to select at startup, `None` for "off".
    pub fn input_source(&self) -> Option<&str> {
        match self.text("general", "input_source") {
            Some(v) if v.trim().eq_ignore_ascii_case("off") => None,
            Some(v) => Some(v.trim()),
            None => Some(crate::input_source::ASCII_INPUT_SOURCE),
        }
    }

    /// `[startup] hide`: the names hidden with the dot files (default
    /// [`crate::app::DEFAULT_HIDE`]; `[]` hides nothing).
    pub fn hide_patterns(&self) -> Vec<crate::pattern::Pattern> {
        match self.values.get(&("startup", "hide")) {
            Some(Value::List(l)) => crate::app::hide_patterns(l),
            _ => crate::app::hide_patterns(crate::app::DEFAULT_HIDE),
        }
    }

    /// Give a pane the `[startup]` view settings and list it again.
    pub fn apply_startup(&self, pane: &mut crate::app::Pane) -> io::Result<()> {
        use crate::app::Hiding;
        let flag = |key| self.flag("startup", key);
        if let Some(name) = self.text("startup", "sort") {
            pane.sort = sort_by_name(name);
        }
        pane.reverse = flag("reverse").unwrap_or(pane.reverse);
        pane.dirs_first = flag("dirs_first").unwrap_or(pane.dirs_first);
        // Without dot files, the names of `hide` are hidden too.
        match flag("hidden") {
            Some(true) => pane.hiding = Hiding::Matches,
            Some(false) => pane.hiding = Hiding::All,
            None => {}
        }
        pane.hide = self.hide_patterns();
        pane.show_columns = flag("columns").unwrap_or(pane.show_columns);
        if self.values.keys().any(|(s, _)| *s == "startup") {
            pane.refresh()?;
        }
        Ok(())
    }
}

/// The sort order with this name (see [`SORT_NAMES`]).
fn sort_by_name(name: &str) -> Option<SortBy> {
    [
        SortBy::Name,
        SortBy::Extension,
        SortBy::Size,
        SortBy::Modified,
        SortBy::Created,
    ]
    .into_iter()
    .find(|s| s.label() == name)
}

/// `~/x` as `<home>/x`; other paths as they are.
fn expand_home(path: &str, home: Option<&OsStr>) -> PathBuf {
    match (path.strip_prefix("~/"), home.filter(|h| !h.is_empty())) {
        (Some(rest), Some(home)) => Path::new(home).join(rest),
        _ => PathBuf::from(path),
    }
}

/// Everything read from the config file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub settings: Settings,
    pub keys: Keymap,
    /// External commands (`[[commands]]`); their keys are in `keys`.
    pub commands: Vec<External>,
    /// What should change but is not a mistake, such as an old setting
    /// name that is no longer read ([`REMOVED`]). Unlike the mistakes,
    /// these do not stop the file from being used.
    pub warnings: Vec<ConfigError>,
}

/// Old setting names that kura 2.0 removed: `(section, old key, new key)`.
/// The old key is not read any more; it gets a warning that names the new
/// key rather than "unknown setting", and the rest of the file is used.
pub const REMOVED: &[(&str, &str, &str)] = &[("preview", "herdr_zoom", "pane_zoom")];

/// A mistake in the config file. The item it is about keeps its default.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigError {
    /// 1-based line, when the mistake is in the file's text.
    pub line: Option<usize>,
    /// What it is about, e.g. `keys.filer.c` (empty for the whole file).
    pub item: String,
    /// Why: `kura config check` gives the English, the status line the
    /// language of the screen.
    pub reason: Text,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(line) = self.line {
            write!(f, "line {line}: ")?;
        }
        if !self.item.is_empty() {
            write!(f, "{}: ", self.item)?;
        }
        f.write_str(&self.reason.en)
    }
}

/// The 1-based line of byte offset `pos` in `text`.
fn line_of(text: &str, pos: usize) -> usize {
    text.as_bytes()[..pos.min(text.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

/// Collects the mistakes, with their lines.
struct Checker<'t> {
    text: &'t str,
    errors: Vec<ConfigError>,
    warnings: Vec<ConfigError>,
}

impl Checker<'_> {
    fn error<T>(&mut self, at: &Spanned<T>, item: impl Into<String>, reason: impl Into<Text>) {
        self.errors.push(ConfigError {
            line: Some(line_of(self.text, at.span().start)),
            item: item.into(),
            reason: reason.into(),
        });
    }
}

fn type_name(v: &DeValue) -> Tr {
    match v {
        DeValue::String(_) => Tr::new("a string", "文字列"),
        DeValue::Integer(_) => Tr::new("an integer", "整数"),
        DeValue::Float(_) => Tr::new("a number", "数"),
        DeValue::Boolean(_) => Tr::new("true / false", "真偽値 (true / false)"),
        DeValue::Datetime(_) => Tr::new("a date", "日付"),
        DeValue::Array(_) => Tr::new("an array", "配列"),
        DeValue::Table(_) => Tr::new("a table", "テーブル"),
    }
}

/// "must be true or false, not a string" and the like.
fn must_be(what: Tr, v: &DeValue) -> Text {
    let (Tr { en, ja }, t) = (what, type_name(v));
    let (ten, tja) = (t.en, t.ja);
    tt!("must be {en}, not {ten}", "{ja}にする ({tja}ではなく)")
}

/// "must be a list of strings, not of integers" and the like.
fn must_be_list_of_strings(v: &DeValue) -> Text {
    let t = type_name(v);
    let (ten, tja) = (t.en, t.ja);
    tt!(
        "must be a list of strings, not of {ten}",
        "文字列のリストにする ({tja}のリストではなく)"
    )
}

const TRUE_OR_FALSE: Tr = Tr::new("true or false", "true か false の値");
const A_STRING: Tr = Tr::new("a string", "文字列");
const LIST_OF_STRINGS: Tr = Tr::new("a list of strings", "文字列のリスト");
const NOT_EMPTY: Tr = Tr::new("must not be empty", "空にしない");
const NO_EMPTY_STRINGS: Tr = Tr::new("must not have empty strings", "空の文字列を入れない");
const UNKNOWN_SECTION: Tr = Tr::new("unknown section", "知らないセクション");

/// Read the config file's text. Never fails: the mistakes are returned
/// (ordered by line) and the items they are about keep their defaults.
pub fn parse(text: &str) -> (Config, Vec<ConfigError>) {
    let (doc, syntax) = DeTable::parse_recoverable(text);
    let mut ck = Checker {
        text,
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    for e in syntax {
        ck.errors.push(ConfigError {
            line: e.span().map(|s| line_of(text, s.start)),
            item: String::new(),
            // toml's own words, the same in both languages.
            reason: Text::from(e.message().trim()),
        });
    }
    let mut config = Config::default();
    let mut commands = None;
    for (section, value) in doc.get_ref() {
        let name = section.get_ref().as_ref();
        if name == "commands" {
            commands = Some(value);
            continue;
        }
        let DeValue::Table(table) = value.get_ref() else {
            let reason = if SETTINGS.iter().any(|s| s.section == name) || name == "keys" {
                tt!("must be a table ([{name}])", "テーブル ([{name}]) にする")
            } else {
                UNKNOWN_SECTION.into()
            };
            ck.error(section, name, reason);
            continue;
        };
        if name == "keys" {
            check_keys(&mut ck, table, &mut config.keys);
        } else if SETTINGS.iter().any(|s| s.section == name) {
            check_section(&mut ck, name, table, &mut config.settings);
        } else {
            ck.error(section, name, UNKNOWN_SECTION);
        }
    }
    // After the keys: a command's key must not be one [keys.filer] changes.
    if let Some(value) = commands {
        check_commands(&mut ck, value, &mut config);
    }
    // Syntax errors come first; recovering from one may give a value the
    // checks reject too, on the same line, which says nothing new.
    config.warnings = ck.warnings;
    let mut errors = ck.errors;
    errors.sort_by_key(|e| e.line);
    errors.dedup_by(|later, first| {
        first.item.is_empty() && later.line.is_some() && later.line == first.line
    });
    (config, errors)
}

/// `[general]`, `[preview]`, ...: settings of [`SETTINGS`].
fn check_section(ck: &mut Checker, section: &str, table: &DeTable, settings: &mut Settings) {
    for (key, value) in table {
        let item = format!("{section}.{}", key.get_ref());
        let Some(s) = find_setting(section, key.get_ref()) else {
            match REMOVED
                .iter()
                .find(|(sec, old, _)| (*sec, *old) == (section, key.get_ref().as_ref()))
            {
                Some((_, old, new)) => ck.warnings.push(ConfigError {
                    line: Some(line_of(ck.text, key.span().start)),
                    item,
                    reason: tt!(
                        "removed in kura 2.0 and not read: use `{new}` instead of `{old}`",
                        "kura 2.0 で外したので読まない: `{old}` の代わりに `{new}` を使う"
                    ),
                }),
                None => ck.error(key, item, Tr::new("unknown setting", "知らない設定")),
            }
            continue;
        };
        let checked = match (s.kind, value.get_ref()) {
            (Kind::Bool, DeValue::Boolean(b)) => Ok(Value::Bool(*b)),
            (Kind::Bool, v) => Err(must_be(TRUE_OR_FALSE, v)),
            (Kind::List, DeValue::Array(items)) => items
                .iter()
                .map(|i| match i.get_ref() {
                    DeValue::String(t) if (s.section, s.key) == ("ai", "allow") => {
                        match crate::guard::allow_entry_error(t) {
                            _ if t.trim().is_empty() => Err(NO_EMPTY_STRINGS.into()),
                            Some(Tr { en, ja }) => Err(tt!("\"{t}\": {en}", "\"{t}\": {ja}")),
                            None => Ok(t.to_string()),
                        }
                    }
                    DeValue::String(t)
                        if (s.section, s.key) == ("startup", "hide")
                            && !t.trim().is_empty()
                            && crate::pattern::Pattern::parse(t).is_none() =>
                    {
                        Err(tt!(
                            "\"{t}\": not a name pattern (such as \"*:Zone.Identifier\")",
                            "\"{t}\": 名前のパターンではない (\"*:Zone.Identifier\" のように書く)"
                        ))
                    }
                    DeValue::String(t) if !t.trim().is_empty() => Ok(t.to_string()),
                    DeValue::String(_) => Err(NO_EMPTY_STRINGS.into()),
                    v => Err(must_be_list_of_strings(v)),
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List),
            (Kind::List, v) => Err(must_be(LIST_OF_STRINGS, v)),
            (Kind::Percent, DeValue::Integer(i)) => i64::from_str_radix(i.as_str(), i.radix())
                .ok()
                .filter(|n| (PERCENT_MIN..=PERCENT_MAX).contains(n))
                .map(|n| Value::Text(n.to_string()))
                .ok_or_else(|| PERCENT_OUT_OF_RANGE.into()),
            (Kind::Percent, v) => Err(must_be(PERCENT_RANGE, v)),
            (Kind::WheelRows, DeValue::Integer(i)) => i64::from_str_radix(i.as_str(), i.radix())
                .ok()
                .filter(|n| (WHEEL_ROWS_MIN..=WHEEL_ROWS_MAX).contains(n))
                .map(|n| Value::Text(n.to_string()))
                .ok_or_else(|| WHEEL_ROWS_OUT_OF_RANGE.into()),
            (Kind::WheelRows, v) => Err(must_be(WHEEL_ROWS_RANGE, v)),
            (Kind::Count, DeValue::Integer(i)) => u64::from_str_radix(i.as_str(), i.radix())
                .ok()
                .filter(|&n| n > 0)
                .map(|n| Value::Text(n.to_string()))
                .ok_or_else(|| COUNT_ABOVE_ZERO.into()),
            (Kind::Count, v) => Err(must_be(COUNT, v)),
            (Kind::Scale, DeValue::Integer(i)) => i64::from_str_radix(i.as_str(), i.radix())
                .ok()
                .and_then(|n| crate::zoom::parse_scale(&n.to_string()))
                .map(|_| Value::Text(i.as_str().to_string()))
                .ok_or_else(|| SCALE_RANGE.into()),
            (Kind::Scale, DeValue::String(t)) if t == "auto" => Ok(Value::Text(t.to_string())),
            (Kind::Scale, v) => Err(must_be(SCALE_RANGE, v)),
            // Kept as text, as it is read again by `parse_size`.
            (Kind::Size, DeValue::Integer(i)) => u64::from_str_radix(i.as_str(), i.radix())
                .ok()
                .filter(|&n| n > 0)
                .map(|n| Value::Text(n.to_string()))
                .ok_or_else(|| SIZE_ABOVE_ZERO.into()),
            (Kind::Size, DeValue::String(t)) => parse_size(t).map(|_| Value::Text(t.to_string())),
            (Kind::Size, v) => Err(must_be(
                Tr::new(
                    "a size such as \"64MiB\" or a number of bytes",
                    "\"64MiB\" のような大きさかバイト数",
                ),
                v,
            )),
            // Split like `run` of `[[commands]]`: an unclosed quote is a
            // mistake now, not when the command is run.
            (Kind::Command, DeValue::String(t)) => crate::external::split_words(t)
                .and_then(command_words)
                .map(|_| Value::Text(t.to_string())),
            (Kind::Command, DeValue::Array(items)) => items
                .iter()
                .map(|i| match i.get_ref() {
                    DeValue::String(t) => Ok(t.to_string()),
                    v => Err(must_be_list_of_strings(v)),
                })
                .collect::<Result<Vec<_>, _>>()
                .and_then(command_words)
                .map(|words| Value::Text(crate::external::join_words(&words))),
            (Kind::Command, v) => Err(must_be(
                Tr::new("a string or a list of strings", "文字列か文字列のリスト"),
                v,
            )),
            (_, DeValue::String(t)) => check_text(s.kind, t).map(|()| Value::Text(t.to_string())),
            (_, v) => Err(must_be(A_STRING, v)),
        };
        match checked {
            Ok(v) => {
                settings.values.insert((s.section, s.key), v);
            }
            Err(reason) => ck.error(value, item, reason),
        }
    }
}

const PERCENT_RANGE: Tr = Tr::new("a whole number from 10 to 90", "10 から 90 までの整数");

const PERCENT_OUT_OF_RANGE: Tr = Tr::new("must be from 10 to 90", "10 から 90 までにする");

const SCALE_RANGE: Tr = Tr::new(
    "\"auto\" or a whole number from 1 to 4",
    "\"auto\" か 1 から 4 までの整数",
);

const WHEEL_ROWS_RANGE: Tr = Tr::new("a whole number from 1 to 20", "1 から 20 までの整数");

const WHEEL_ROWS_OUT_OF_RANGE: Tr = Tr::new("must be from 1 to 20", "1 から 20 までにする");

const COUNT: Tr = Tr::new("a whole number above 0", "0 より大きい整数");

const COUNT_ABOVE_ZERO: Tr = Tr::new("must be more than 0", "0 より大きくする");

const SIZE_ABOVE_ZERO: Tr = Tr::new(
    "must be more than 0 bytes (there is no unlimited: give a large size such as \"100GiB\")",
    "0 バイトより大きくする (無制限はない。\"100GiB\" のような大きな値にする)",
);

/// Units of [`Kind::Size`] (case-insensitive), with their bytes.
const SIZE_UNITS: &[(&str, u64)] = &[
    ("B", 1),
    ("KB", 1000),
    ("MB", 1000 * 1000),
    ("GB", 1000 * 1000 * 1000),
    ("KiB", 1 << 10),
    ("MiB", 1 << 20),
    ("GiB", 1 << 30),
];

/// A size: a whole number of bytes, optionally followed by a unit of
/// [`SIZE_UNITS`] (`"64MiB"`, `"200 MB"`, `"1048576"`). The error is the
/// reason for `kura config check`.
#[expect(
    clippy::map_err_ignore,
    reason = "the message names the accepted forms; the parse error adds nothing"
)]
pub fn parse_size(t: &str) -> Result<u64, Text> {
    let t = t.trim();
    let digits = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (number, unit) = t.split_at(digits);
    let unit = unit.trim_start();
    let invalid = || {
        tt!(
            "\"{t}\" is not a size such as \"64MiB\", \"200MB\" or a number of bytes (units: B, KB, MB, GB, KiB, MiB, GiB)",
            "\"{t}\" は \"64MiB\"・\"200MB\" のような大きさでもバイト数でもない (単位: B, KB, MB, GB, KiB, MiB, GiB)"
        )
    };
    let n: u64 = number.parse().map_err(|_| invalid())?;
    let scale = match unit {
        "" => 1,
        u => {
            SIZE_UNITS
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(u))
                .ok_or_else(invalid)?
                .1
        }
    };
    match n.checked_mul(scale) {
        Some(0) => Err(SIZE_ABOVE_ZERO.into()),
        Some(bytes) => Ok(bytes),
        None => Err(tt!("\"{t}\" is too large", "\"{t}\" は大きすぎる")),
    }
}

/// The words of a [`Kind::Command`], which must name a program.
fn command_words(words: Vec<String>) -> Result<Vec<String>, Text> {
    match words.first() {
        Some(program) if !program.trim().is_empty() => Ok(words),
        _ => Err(Tr::new(
            "needs the program (and its arguments)",
            "プログラム (とその引数) が要る",
        )
        .into()),
    }
}

/// Whether the string `t` is a valid value of `kind`.
fn check_text(kind: Kind, t: &str) -> Result<(), Text> {
    match kind {
        Kind::OneOf(allowed) if !allowed.contains(&t) => Err(not_one_of(t, allowed)),
        Kind::CellSize if crate::graphics::parse_cell_size(t).is_none() => Err(tt!(
            "\"{t}\" is not WIDTHxHEIGHT in pixels, e.g. \"12x32\"",
            "\"{t}\" はピクセルの 幅x高さ (例: \"12x32\") ではない"
        )),
        Kind::PageSize if crate::html::parse_size(t).is_none() => Err(tt!(
            "\"{t}\" is not WIDTHxHEIGHT in pixels from {} to {}, e.g. \"1920x1080\"",
            "\"{t}\" は {} から {} までのピクセルの 幅x高さ (例: \"1920x1080\") ではない",
            crate::html::SIZE_MIN,
            crate::html::SIZE_MAX
        )),
        Kind::Text | Kind::Path if t.trim().is_empty() => Err(NOT_EMPTY.into()),
        _ => Ok(()),
    }
}

/// "\"x\" is not one of a, b".
fn not_one_of(t: &str, allowed: &[&str]) -> Text {
    let allowed = allowed.join(", ");
    tt!(
        "\"{t}\" is not one of {allowed}",
        "\"{t}\" は {allowed} のどれでもない"
    )
}

/// `[keys.<mode>]`: `"<key>" = "<action>"` or `"none"`.
fn check_keys(ck: &mut Checker, table: &DeTable, keymap: &mut Keymap) {
    for (mode_name, value) in table {
        let item = format!("keys.{}", mode_name.get_ref());
        let Some(mode) = KeyMode::from_name(mode_name.get_ref()) else {
            let modes: Vec<&str> = KeyMode::ALL.iter().map(|m| m.name()).collect();
            let modes = modes.join(", ");
            let reason = tt!(
                "unknown mode (modes: {modes})",
                "知らないモード (モード: {modes})"
            );
            ck.error(mode_name, item, reason);
            continue;
        };
        let DeValue::Table(keys) = value.get_ref() else {
            ck.error(
                value,
                item,
                Tr::new(
                    "must be a table of \"key\" = \"action\"",
                    "\"キー\" = \"操作\" のテーブルにする",
                ),
            );
            continue;
        };
        let allowed = keymap::mode_actions(mode);
        for (key, action) in keys {
            let item = format!("{item}.{}", key.get_ref());
            let parsed = match Key::parse(key.get_ref()) {
                Ok(k) => k,
                Err(reason) => {
                    ck.error(key, item, reason);
                    continue;
                }
            };
            let DeValue::String(name) = action.get_ref() else {
                let reason = must_be(
                    Tr::new("an action name (a string)", "操作の名前 (文字列)"),
                    action.get_ref(),
                );
                ck.error(action, item, reason);
                continue;
            };
            let name = name.as_ref();
            if name == keymap::UNBIND {
                keymap.bind(mode, parsed, None);
                continue;
            }
            match keymap::action_by_name(name) {
                Some((name, cmd, _)) if allowed.contains(name) => {
                    keymap.bind(mode, parsed, Some(cmd.clone()));
                }
                Some(_) => {
                    let mode = mode.name();
                    let reason = tt!(
                        "\"{name}\" does nothing in {mode}",
                        "\"{name}\" は {mode} では何もしない"
                    );
                    ck.error(action, item, reason);
                }
                None => ck.error(
                    action,
                    item,
                    tt!("unknown action \"{name}\"", "知らない操作 \"{name}\""),
                ),
            }
        }
    }
}

/// The fields of a `[[commands]]` entry, with what they are.
pub const COMMAND_FIELDS: &[(&str, &str)] = &[
    (
        "name",
        "Shown in the menu (`:`), the key help (`?`) and the status line (required)",
    ),
    (
        "run",
        "The program and its arguments, with placeholders: a string split into words (not by a shell) or a list of strings (required)",
    ),
    (
        "key",
        "Key that runs it in the file list, written as in [keys.filer]; not one that [keys.filer] or another command uses",
    ),
    (
        "mode",
        "terminal (default): kura leaves the screen to it; background: runs without input, the status line says how it ended",
    ),
    (
        "wait",
        "For terminal: when kura waits for Enter afterwards (on_error is the default)",
    ),
    ("remote", "In a pane on an ssh host: refuse (the only value)"),
    (
        "ai",
        "true: an AI may run it with `kura msg run <name>` (default false); only with mode = \"background\". It gets only the paths its run uses, checked by the AI guard",
    ),
];

/// `[[commands]]`: the external commands ([`crate::external`]). A command
/// with a mistake is left out. Its key is bound in the file list, unless
/// `[keys.filer]` or an earlier command already uses that key.
fn check_commands(ck: &mut Checker, value: &Spanned<DeValue>, config: &mut Config) {
    let DeValue::Array(entries) = value.get_ref() else {
        ck.error(
            value,
            "commands",
            Tr::new(
                "must be a list of tables ([[commands]])",
                "テーブル ([[commands]]) のリストにする",
            ),
        );
        return;
    };
    let mut keys: Vec<Key> = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let item = format!("commands[{}]", i + 1);
        let DeValue::Table(table) = entry.get_ref() else {
            ck.error(
                entry,
                item,
                Tr::new(
                    "must be a table ([[commands]])",
                    "テーブル ([[commands]]) にする",
                ),
            );
            continue;
        };
        if let Some(cmd) = check_command(ck, &item, entry, table, &config.keys, &keys) {
            if let Some(key) = cmd.key {
                keys.push(key);
                let index = config.commands.len();
                config.keys.bind(
                    KeyMode::Filer,
                    key,
                    Some(crate::command::Command::RunExternal(index)),
                );
            }
            config.commands.push(cmd);
        }
    }
}

/// One `[[commands]]` entry; `None` (and the mistakes reported) if it has
/// one. `taken` are the keys of the earlier commands.
fn check_command(
    ck: &mut Checker,
    item: &str,
    entry: &Spanned<DeValue>,
    table: &DeTable,
    keymap: &Keymap,
    taken: &[Key],
) -> Option<External> {
    let before = ck.errors.len();
    let field = |name: &str| {
        table
            .iter()
            .find(|(k, _)| k.get_ref() == name)
            .map(|(_, v)| v)
    };
    let text = |ck: &mut Checker, name: &str| -> Option<String> {
        let v = field(name)?;
        match v.get_ref() {
            DeValue::String(t) if !t.trim().is_empty() => Some(t.to_string()),
            DeValue::String(_) => {
                ck.error(v, format!("{item}.{name}"), NOT_EMPTY);
                None
            }
            other => {
                ck.error(v, format!("{item}.{name}"), must_be(A_STRING, other));
                None
            }
        }
    };
    for (key, _) in table {
        if !COMMAND_FIELDS.iter().any(|(f, _)| f == key.get_ref()) {
            let names: Vec<&str> = COMMAND_FIELDS.iter().map(|(f, _)| *f).collect();
            let names = names.join(", ");
            let reason = tt!(
                "unknown field (fields: {names})",
                "知らない項目 (項目: {names})"
            );
            ck.error(key, format!("{item}.{}", key.get_ref()), reason);
        }
    }
    let name = text(ck, "name");
    if name.is_none() && field("name").is_none() {
        ck.error(entry, item, Tr::new("needs a name", "name が要る"));
    }
    let run = match field("run") {
        None => {
            ck.error(
                entry,
                item,
                Tr::new(
                    "needs run (the program and its arguments)",
                    "run (プログラムとその引数) が要る",
                ),
            );
            None
        }
        Some(v) => {
            let words = match v.get_ref() {
                DeValue::String(t) => crate::external::split_words(t),
                DeValue::Array(items) => items
                    .iter()
                    .map(|i| match i.get_ref() {
                        DeValue::String(t) => Ok(t.to_string()),
                        other => Err(must_be_list_of_strings(other)),
                    })
                    .collect(),
                other => Err(must_be(
                    Tr::new("a string or a list of strings", "文字列か文字列のリスト"),
                    other,
                )),
            };
            let text = match v.get_ref() {
                DeValue::String(t) => t.to_string(),
                _ => words
                    .as_ref()
                    .map(|w| crate::external::join_words(w))
                    .unwrap_or_default(),
            };
            match words.and_then(|w| Template::parse(&w)) {
                Ok(t) => Some((t, text)),
                Err(reason) => {
                    ck.error(v, format!("{item}.run"), reason);
                    None
                }
            }
        }
    };
    let key = text(ck, "key").and_then(|k| {
        let v = field("key")?;
        let key_item = format!("{item}.key");
        match Key::parse(&k) {
            Err(reason) => {
                ck.error(v, key_item, reason);
                None
            }
            Ok(key) if taken.contains(&key) => {
                let reason = tt!(
                    "\"{k}\" is already the key of another command",
                    "\"{k}\" はもう別のコマンドのキー"
                );
                ck.error(v, key_item, reason);
                None
            }
            // The earlier commands' keys are bound by now.
            Ok(key) if keymap.lookup(KeyMode::Filer, key).is_some() => {
                let reason = tt!(
                    "\"{k}\" is already changed in [keys.filer]",
                    "\"{k}\" はもう [keys.filer] で変えてある"
                );
                ck.error(v, key_item, reason);
                None
            }
            Ok(key) => Some(key),
        }
    });
    let one_of = |ck: &mut Checker, name: &str, allowed: &[&str]| -> Option<String> {
        let t = text(ck, name)?;
        if allowed.contains(&t.as_str()) {
            return Some(t);
        }
        ck.error(
            field(name)?,
            format!("{item}.{name}"),
            not_one_of(&t, allowed),
        );
        None
    };
    let mode = one_of(ck, "mode", RunMode::NAMES)
        .and_then(|m| RunMode::from_name(&m))
        .unwrap_or(RunMode::Terminal);
    let wait = one_of(ck, "wait", crate::external::Wait::NAMES)
        .and_then(|w| crate::external::Wait::from_name(&w))
        .unwrap_or(crate::external::Wait::OnError);
    let remote = one_of(ck, "remote", crate::external::Remote::NAMES)
        .and_then(|r| crate::external::Remote::from_name(&r))
        .unwrap_or(crate::external::Remote::Refuse);
    let ai = match field("ai") {
        None => false,
        Some(v) => match v.get_ref() {
            // An AI may not take over the user's screen.
            DeValue::Boolean(true) if mode != RunMode::Background => {
                let reason = Tr::new(
                    "ai = true needs mode = \"background\"",
                    "ai = true には mode = \"background\" が要る",
                );
                ck.error(v, format!("{item}.ai"), reason);
                false
            }
            DeValue::Boolean(b) => *b,
            other => {
                ck.error(v, format!("{item}.ai"), must_be(TRUE_OR_FALSE, other));
                false
            }
        },
    };
    if ck.errors.len() > before {
        return None;
    }
    let (run, run_text) = run?;
    Some(External {
        name: name?,
        run,
        run_text,
        key,
        mode,
        wait,
        remote,
        ai,
    })
}

/// Where the config file is, and whether it was named by [`CONFIG_ENV`].
/// Empty values count as unset.
pub fn config_path(
    explicit: Option<&OsStr>,
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<(PathBuf, bool)> {
    let set = |v: Option<&OsStr>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(p) = set(explicit) {
        return Some((p, true));
    }
    let base = set(xdg_config_home).or_else(|| set(home).map(|h| h.join(".config")))?;
    Some((base.join("kura").join("config.toml"), false))
}

/// [`config_path`] from the environment.
pub fn path_from_env() -> Option<(PathBuf, bool)> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    config_path(
        std::env::var_os(CONFIG_ENV).as_deref(),
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        home.as_deref(),
    )
}

/// Read and check the config file at `path`. A missing file is no mistake
/// unless it was named (`explicit`).
pub fn read_file(path: &Path, explicit: bool) -> (Config, Vec<ConfigError>) {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound && !explicit => (Config::default(), vec![]),
        Err(e) => {
            let error = ConfigError {
                line: None,
                item: String::new(),
                // "No such file or directory: config.toml" without the name,
                // which the status line shows first.
                reason: crate::app::fs_error_message(&e, Path::new(""))
                    .trim_end_matches(": ")
                    .into(),
            };
            (Config::default(), vec![error])
        }
    }
}

/// One mistake as `kura config check` prints it: `file:line: item:
/// reason` (without the line or item when it has none).
pub fn error_line(file: &Path, e: &ConfigError) -> String {
    let mut text = file.display().to_string();
    if let Some(line) = e.line {
        text.push_str(&format!(":{line}"));
    }
    text.push_str(": ");
    if !e.item.is_empty() {
        text.push_str(&format!("{}: ", e.item));
    }
    text.push_str(&e.reason.en);
    text
}

/// The status line text for the config file's mistakes: the first one
/// and how many more there are. Made in both languages, as the config
/// file is read before the language is chosen.
pub fn errors_summary(path: Option<&Path>, errors: &[ConfigError]) -> Option<Text> {
    let first = errors.first()?;
    let file = path
        .and_then(Path::file_name)
        .map_or_else(|| "config".into(), |n| n.to_string_lossy().into_owned());
    let mut place = match first.line {
        Some(line) => format!("{file}:{line}: "),
        None => format!("{file}: "),
    };
    if !first.item.is_empty() {
        place.push_str(&format!("{}: ", first.item));
    }
    let (en, ja) = (&first.reason.en, &first.reason.ja);
    let mut text = tt!("{place}{en}", "{place}{ja}");
    if errors.len() > 1 {
        let n = errors.len() - 1;
        let more = tt!(" (+{n} more)", " (ほか {n} 件)");
        text.en.push_str(&more.en);
        text.ja.push_str(&more.ja);
    }
    Some(text)
}

/// The config file kura uses, for reading it again (`reload_config`, see
/// [`crate::reload`]).
#[derive(Clone, Debug, Default)]
pub struct InUse {
    /// Where it is and whether [`CONFIG_ENV`] named it; `None` when there
    /// is no place for it (and in tests, unless they set one).
    pub path: Option<(PathBuf, bool)>,
    /// Its settings now in use.
    pub settings: Settings,
    /// The home folder, for the AI guard's rules.
    pub home: Option<PathBuf>,
    /// A mistake in it made the AI guard refuse every request from an AI
    /// ([`ai_deny_unsure`]).
    pub ai_unsure: bool,
}

/// What kura took from the config file at startup.
pub struct Loaded {
    /// Where the file is, and whether [`CONFIG_ENV`] named it (for
    /// reading it again).
    pub path: Option<(PathBuf, bool)>,
    /// The settings in use (also given to [`init`]).
    pub settings: Settings,
    pub keys: Keymap,
    /// External commands (`[[commands]]`).
    pub commands: Vec<External>,
    /// The mistakes for the status line (see [`errors_summary`]).
    pub errors: Option<Text>,
    /// The warnings for the status line, the same way.
    pub warnings: Option<Text>,
    /// Why `[ai] deny` may be missing ([`ai_deny_unsure`]); the AI guard
    /// then refuses every request from an AI.
    pub ai_unsure: Option<String>,
}

/// Whether a mistake may have dropped `[ai] deny`: a mistake in it or in
/// `[ai]`, a syntax error (which may hide it) or a file that could not be
/// read. Then nobody knows what is denied, and the AI guard refuses
/// everything (see [`crate::guard`]).
pub fn ai_deny_unsure(errors: &[ConfigError]) -> Option<String> {
    errors
        .iter()
        .find(|e| e.item.is_empty() || e.item == "ai" || e.item == "ai.deny")
        .map(ToString::to_string)
}

impl Loaded {
    /// [`load`] the config file and [`init`] its settings.
    pub fn read() -> Loaded {
        let path = path_from_env();
        let (config, errors) = match &path {
            Some((p, explicit)) => read_file(p, *explicit),
            None => (Config::default(), Vec::new()),
        };
        let path_only = path.as_ref().map(|(p, _)| p.as_path());
        init(config.settings.clone());
        Loaded {
            errors: errors_summary(path_only, &errors),
            warnings: errors_summary(path_only, &config.warnings),
            path,
            settings: config.settings,
            keys: config.keys,
            commands: config.commands,
            ai_unsure: ai_deny_unsure(&errors),
        }
    }
}

static SETTINGS_IN_USE: RwLock<Option<&'static Settings>> = RwLock::new(None);
static NO_SETTINGS: Settings = Settings::empty();

/// Use these settings from now on: at startup, and when the config file
/// is read again. Each one is kept for good (a few bytes per reload), so
/// that [`settings`] can hand out plain references.
pub fn init(settings: Settings) {
    let settings: &'static Settings = Box::leak(Box::new(settings));
    if let Ok(mut s) = SETTINGS_IN_USE.write() {
        *s = Some(settings);
    }
}

/// The settings of the config file; none before [`init`] (and in tests).
pub fn settings() -> &'static Settings {
    SETTINGS_IN_USE
        .read()
        .ok()
        .and_then(|s| *s)
        .unwrap_or(&NO_SETTINGS)
}

/// What reading the config file again would change that widens what can
/// run or what an AI may touch, one line each, for the confirmation:
/// `[ai]` (allow and deny entries added or removed, `claude_settings`),
/// `[log]` (`private` entries removed, `human_changes` turned on),
/// `[general] opener` (the program `o` runs), `[preview] video_player`
/// (the one `w` runs), `[preview] html_renderer` (the one HTML previews
/// run) and the `[[commands]]` added
/// or changed (name and run). Empty when
/// only other settings or keys change, or commands are only removed.
pub fn guarded_changes(
    old: &Settings,
    old_commands: &[External],
    new: &Settings,
    new_commands: &[External],
) -> Vec<String> {
    let mut lines = Vec::new();
    for key in ["allow", "deny"] {
        let (before, after) = (old.list("ai", key), new.list("ai", key));
        for added in after.iter().filter(|e| !before.contains(e)) {
            lines.push(format!("[ai] {key} + \"{added}\""));
        }
        for removed in before.iter().filter(|e| !after.contains(e)) {
            lines.push(format!("[ai] {key} - \"{removed}\""));
        }
    }
    let (before, after) = (old.ai_claude_settings(), new.ai_claude_settings());
    if before != after {
        lines.push(format!("[ai] claude_settings: {before} -> {after}"));
    }
    // What the log for AI may write ([`crate::human_log`]): places that
    // stop being private, and the log turned on.
    let (before, after) = (old.list("log", "private"), new.list("log", "private"));
    for removed in before.iter().filter(|e| !after.contains(e)) {
        lines.push(format!("[log] private - \"{removed}\""));
    }
    let (before, after) = (old.log_human_changes(), new.log_human_changes());
    if !before && after {
        lines.push("[log] human_changes: false -> true".to_string());
    }
    // `o`, `w` and the HTML preview run them, like an external command.
    for (section, key) in [
        ("general", "opener"),
        ("preview", "video_player"),
        ("preview", "html_renderer"),
    ] {
        let (before, after) = (old.text(section, key), new.text(section, key));
        if before != after {
            let show = |v: Option<&str>| {
                v.map_or(
                    crate::i18n::Tr::new("(default)", "(既定)")
                        .get()
                        .to_string(),
                    |v| format!("\"{v}\""),
                )
            };
            lines.push(format!(
                "[{section}] {key}: {} -> {}",
                show(before),
                show(after)
            ));
        }
    }
    for cmd in new_commands {
        let same_name: Vec<&External> =
            old_commands.iter().filter(|c| c.name == cmd.name).collect();
        if same_name.contains(&cmd) {
            continue;
        }
        let ai = if cmd.ai { " (ai = true)" } else { "" };
        let (name, run) = (&cmd.name, &cmd.run_text);
        lines.push(if same_name.is_empty() {
            crate::i18n::tf!(
                "new command \"{name}\": {run}{ai}",
                "新しいコマンド \"{name}\": {run}{ai}"
            )
        } else {
            crate::i18n::tf!(
                "changed command \"{name}\": {run}{ai}",
                "変わったコマンド \"{name}\": {run}{ai}"
            )
        });
    }
    lines
}

/// The environment variable `env` if it is set (and not empty), else the
/// config file's setting for it.
pub fn env_or(env: &str) -> Option<String> {
    env_os_or(env).map(|v| v.to_string_lossy().into_owned())
}

/// [`env_or`] for a path.
pub fn env_os_or(env: &str) -> Option<OsString> {
    env_or_origin(env).map(|(v, _)| v)
}

/// [`env_os_or`] and where the value came from.
pub fn env_or_origin(env: &str) -> Option<(OsString, Origin)> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    pick(env, std::env::var_os(env), settings(), home.as_deref())
}

/// Where a value of [`env_or_origin`] came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The environment variable.
    Env,
    /// The config file's setting `section.key`.
    Config {
        section: &'static str,
        key: &'static str,
    },
}

impl Origin {
    /// What the UI says about a value of `env`: `KURA_IMAGE_PROTOCOL`,
    /// or `preview.image_protocol in the config file`.
    pub fn describe(self, env: &str) -> String {
        match self {
            Origin::Env => env.to_string(),
            Origin::Config { section, key } => crate::i18n::tf!(
                "{section}.{key} in the config file",
                "設定ファイルの {section}.{key}"
            ),
        }
    }
}

/// The value of `env` (the variable's value `from_env`) or else the
/// setting for it, and where it came from. An empty variable counts as
/// unset.
fn pick(
    env: &str,
    from_env: Option<OsString>,
    settings: &Settings,
    home: Option<&OsStr>,
) -> Option<(OsString, Origin)> {
    if let Some(v) = from_env.filter(|v| !v.is_empty()) {
        return Some((v, Origin::Env));
    }
    let setting = SETTINGS.iter().find(|s| s.env == Some(env))?;
    let value = settings.env_value(env, home)?;
    let origin = Origin::Config {
        section: setting.section,
        key: setting.key,
    };
    Some((value, origin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use crossterm::event::KeyCode;

    fn errors(text: &str) -> Vec<ConfigError> {
        parse(text).1
    }

    #[test]
    fn empty_file_is_the_defaults() {
        let (config, errs) = parse("");
        assert_eq!(config, Config::default());
        assert!(errs.is_empty());
        assert!(config.keys.is_empty());
        assert_eq!(
            config.settings.input_source(),
            Some(crate::input_source::ASCII_INPUT_SOURCE)
        );
    }

    #[test]
    fn settings_are_read() {
        let (config, errs) = parse(
            r#"
[general]
opener = "code -r"
watch = "poll"
input_source = "off"

[preview]
image_protocol = "kitty"
cell_size = "12x32"

[agent]
clipboard = "osc52"
at_path = "absolute"
send_confirm = "always"
log = "~/agent.log"

[startup]
sort = "mtime"
reverse = true
hidden = false
"#,
        );
        assert_eq!(errs, []);
        let s = &config.settings;
        let env = |name| s.env_value(name, Some(OsStr::new("/home/u")));
        assert_eq!(env("KURA_OPENER"), Some("code -r".into()));
        assert_eq!(env("KURA_WATCH"), Some("poll".into()));
        assert_eq!(env("KURA_IMAGE_PROTOCOL"), Some("kitty".into()));
        assert_eq!(env("KURA_CELL_SIZE"), Some("12x32".into()));
        assert_eq!(env("KURA_CLIPBOARD"), Some("osc52".into()));
        assert_eq!(env("KURA_AT_PATH"), Some("absolute".into()));
        assert_eq!(env("KURA_SEND_CONFIRM"), Some("always".into()));
        assert_eq!(env("KURA_AGENT_LOG"), Some("/home/u/agent.log".into()));
        assert_eq!(env("KURA_SOCKET"), None);
        assert_eq!(s.input_source(), None);
    }

    #[test]
    fn every_env_setting_names_a_kura_variable() {
        for s in SETTINGS {
            if let Some(env) = s.env {
                assert!(env.starts_with("KURA_"), "{env}");
            }
        }
    }

    #[test]
    fn input_source_can_be_another_id() {
        let (config, _) = parse("[general]\ninput_source = \"com.apple.keylayout.US\"\n");
        assert_eq!(
            config.settings.input_source(),
            Some("com.apple.keylayout.US")
        );
        let (config, _) = parse("[general]\ninput_source = \"OFF\"\n");
        assert_eq!(config.settings.input_source(), None);
    }

    #[test]
    fn wrong_settings_are_reported_with_their_line() {
        let errs = errors(
            r#"[general]
watch = "sometimes"
opener = 3
colour = "red"

[startup]
hidden = "yes"
sort = "date"

[preview]
cell_size = "big"

[theme]
x = 1
"#,
        );
        let got: Vec<(Option<usize>, &str)> =
            errs.iter().map(|e| (e.line, e.item.as_str())).collect();
        assert_eq!(
            got,
            [
                (Some(2), "general.watch"),
                (Some(3), "general.opener"),
                (Some(4), "general.colour"),
                (Some(7), "startup.hidden"),
                (Some(8), "startup.sort"),
                (Some(11), "preview.cell_size"),
                (Some(13), "theme"),
            ]
        );
        assert!(
            errs[0].reason.en.contains("native, poll, off"),
            "{}",
            errs[0]
        );
        assert_eq!(errs[2].reason.en, "unknown setting");
        assert_eq!(errs[6].reason.en, "unknown section");
    }

    #[test]
    fn a_wrong_item_keeps_its_default_and_the_rest_is_used() {
        let (config, errs) = parse("[general]\nwatch = \"sometimes\"\nopener = \"zed\"\n");
        assert_eq!(errs.len(), 1);
        let env = |name| config.settings.env_value(name, None);
        assert_eq!(env("KURA_WATCH"), None);
        assert_eq!(env("KURA_OPENER"), Some("zed".into()));
    }

    #[test]
    fn syntax_errors_have_a_line_and_the_rest_is_still_read() {
        let (config, errs) =
            parse("[general]\nopener = \"zed\"\nwatch = \n[keys.filer]\nQ = \"quit\"\n");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].line, Some(3));
        assert_eq!(
            config.settings.env_value("KURA_OPENER", None),
            Some("zed".into())
        );
        assert_eq!(
            config
                .keys
                .lookup(KeyMode::Filer, Key::plain(KeyCode::Char('Q'))),
            Some(Some(Command::Quit))
        );
    }

    #[test]
    fn keys_are_read() {
        let (config, errs) = parse(
            r#"
[keys.filer]
"c" = "copy_to_other"
"Q" = "quit"
"q" = "none"
"ctrl-n" = "move_down"
"F2" = "rename_start"

[keys.viewer]
"space" = "page_down"
"#,
        );
        assert_eq!(errs, []);
        let k = &config.keys;
        let key = |s| Key::parse(s).unwrap();
        assert_eq!(
            k.lookup(KeyMode::Filer, key("c")),
            Some(Some(Command::CopyToOther))
        );
        assert_eq!(k.lookup(KeyMode::Filer, key("q")), Some(None));
        assert_eq!(
            k.lookup(KeyMode::Filer, key("ctrl-n")),
            Some(Some(Command::MoveDown(1)))
        );
        assert_eq!(
            k.lookup(KeyMode::Filer, key("F2")),
            Some(Some(Command::RenameStart))
        );
        assert_eq!(
            k.lookup(KeyMode::Viewer, key("space")),
            Some(Some(Command::PageDown(1)))
        );
        assert_eq!(k.lookup(KeyMode::Viewer, key("c")), None);
    }

    #[test]
    fn wrong_keys_are_reported_with_their_line() {
        let errs = errors(
            r#"[keys.filer]
"c" = "copy_everything"
"shift-x" = "delete"
"v" = 1

[keys.viewer]
"x" = "paste"

[keys.dialog]
"y" = "quit"

[keys]
filer2 = "quit"
"#,
        );
        let got: Vec<(Option<usize>, &str, &str)> = errs
            .iter()
            .map(|e| (e.line, e.item.as_str(), e.reason.en.as_str()))
            .collect();
        assert_eq!(got.len(), 6, "{got:?}");
        assert_eq!(got[0].0, Some(2));
        assert_eq!(got[0].2, "unknown action \"copy_everything\"");
        assert_eq!((got[1].0, got[1].1), (Some(3), "keys.filer.shift-x"));
        assert_eq!(got[2].0, Some(4));
        assert_eq!(
            (got[3].0, got[3].2),
            (Some(7), "\"paste\" does nothing in viewer")
        );
        assert_eq!((got[4].0, got[4].1), (Some(9), "keys.dialog"));
        assert_eq!((got[5].0, got[5].1), (Some(13), "keys.filer2"));
    }

    /// Every reason `kura config check` gives in English is shown in
    /// Japanese on a Japanese screen (toml's own words aside).
    #[test]
    fn every_mistake_has_a_japanese_reason() {
        let docs = [
            "general = 1\nnothing = 1\n[nothing2]\n",
            "[general]\nwatch = \"x\"\nopener = \" \"\nlang = 1\nwhat = 1\n",
            "[startup]\nhidden = \"yes\"\n",
            "[ai]\nallow = [\"src/*\", \" \", 1]\ndeny = \"x\"\n",
            "[preview]\ncell_size = \"12\"\nremote_max_size = 0\n",
            "[preview]\nremote_max_size = \"1 parsec\"\n",
            "[preview]\nremote_max_size = \"99999999999GiB\"\n",
            "[preview]\nremote_max_size = true\n",
            "[keys]\nfiler2 = {}\nviewer = 1\n",
            "[keys.filer]\n\"shift-x\" = \"quit\"\n\"a\" = 1\n\"b\" = \"nope\"\n",
            "[keys.viewer]\n\"x\" = \"paste\"\n",
            "commands = 1\n",
            "commands = [1]\n",
            "[[commands]]\nfoo = 1\n",
            "[[commands]]\nname = 1\nrun = 1\n",
            "[[commands]]\nname = \"\"\nrun = [1]\n",
            "[[commands]]\nname = \"a\"\nrun = \"x 'y\"\n",
            "[[commands]]\nname = \"a\"\nrun = \"x \\\"y\"\n",
            "[[commands]]\nname = \"a\"\nrun = \"x \\\\\"\n",
            "[[commands]]\nname = \"a\"\nrun = \"x {nope}\"\n",
            "[[commands]]\nname = \"a\"\nrun = \"x {file\"\n",
            "[[commands]]\nname = \"a\"\nrun = \"x a}b\"\n",
            "[[commands]]\nname = \"a\"\nrun = \"x a{files}\"\n",
            "[[commands]]\nname = \"a\"\nrun = \"{files}\"\n",
            "[[commands]]\nname = \"a\"\nrun = [\"\"]\n",
            "[[commands]]\nname = \"a\"\nrun = \"x\"\nkey = \"shift-x\"\nmode = \"x\"\nai = 1\n",
            "[[commands]]\nname = \"a\"\nrun = \"x\"\nai = true\n",
            "[keys.filer]\n\"z\" = \"quit\"\n[[commands]]\nname = \"a\"\nrun = \"x\"\nkey = \"z\"\n",
            "[[commands]]\nname = \"a\"\nrun = \"x\"\nkey = \"z\"\n[[commands]]\nname = \"b\"\nrun = \"x\"\nkey = \"z\"\n",
        ];
        let mut count = 0;
        for doc in docs {
            let errs = errors(doc);
            assert!(!errs.is_empty(), "{doc}");
            for e in errs {
                count += 1;
                assert_ne!(e.reason.en, e.reason.ja, "{doc}");
                assert!(e.reason.en.is_ascii(), "{e}");
                assert!(!e.reason.ja.is_ascii(), "{doc}: {}", e.reason.ja);
            }
        }
        assert!(count > 40, "{count}");
    }

    #[test]
    fn commands_are_read() {
        let (config, errs) = parse(
            r#"
[[commands]]
name = "Zip"
run = "zip -r 'my archive.zip' {files}"
key = "ctrl-z"
mode = "background"
wait = "always"

[[commands]]
name = "Shell"
run = ["sh", "-c", "convert \"$KURA_FILE\" -resize 50% \"small-$1\"", "sh", "{name}"]
remote = "refuse"
"#,
        );
        assert!(errs.is_empty(), "{errs:?}");
        let [zip, shell] = &*config.commands else {
            panic!("{:?}", config.commands);
        };
        assert_eq!(zip.name, "Zip");
        assert_eq!(zip.run_text, "zip -r 'my archive.zip' {files}");
        assert_eq!(zip.run.args.len(), 4);
        assert_eq!(
            zip.run.args[2],
            [crate::external::Piece::Text("my archive.zip".into())]
        );
        assert_eq!(zip.key, Some(Key::ctrl(KeyCode::Char('z'))));
        assert_eq!(zip.mode, RunMode::Background);
        assert_eq!(
            config
                .keys
                .lookup(KeyMode::Filer, Key::ctrl(KeyCode::Char('z'))),
            Some(Some(Command::RunExternal(0)))
        );
        assert_eq!(zip.wait, crate::external::Wait::Always);
        assert_eq!(shell.wait, crate::external::Wait::OnError);
        assert_eq!(shell.mode, RunMode::Terminal);
        assert_eq!(shell.key, None);
        assert_eq!(shell.run.args.len(), 5);
        assert!(shell.run.uses(crate::external::Var::Name));
        assert!(!zip.ai && !shell.ai);
    }

    #[test]
    fn ai_marks_commands_an_ai_may_run() {
        let text = "[[commands]]\nname = \"A\"\nrun = \"true\"\nmode = \"background\"\nai = true\n";
        let (config, errs) = parse(text);
        assert!(errs.is_empty(), "{errs:?}");
        assert!(config.commands[0].ai);
        let errs = errors("[[commands]]\nname = \"A\"\nrun = \"true\"\nai = \"yes\"\n");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].item, "commands[1].ai");
        assert!(errs[0].reason.en.contains("true or false"), "{errs:?}");
        // Only background commands: an AI may not take over the screen.
        for mode in ["", "mode = \"terminal\"\n"] {
            let text = format!("[[commands]]\nname = \"A\"\nrun = \"true\"\n{mode}ai = true\n");
            let errs = errors(&text);
            assert_eq!(errs.len(), 1, "{errs:?}");
            assert_eq!(errs[0].item, "commands[1].ai");
            assert_eq!(errs[0].line, Some(if mode.is_empty() { 4 } else { 5 }));
            assert!(errs[0].reason.en.contains("background"), "{errs:?}");
        }
        let (config_off, errs) = parse("[[commands]]\nname = \"A\"\nrun = \"true\"\nai = false\n");
        assert!(errs.is_empty() && !config_off.commands[0].ai);
        // Turning it on asks before the reloaded file is used.
        let (old, _) = parse("[[commands]]\nname = \"A\"\nrun = \"true\"\nmode = \"background\"\n");
        let lines = guarded_changes(
            &old.settings,
            &old.commands,
            &config.settings,
            &config.commands,
        );
        assert_eq!(lines, ["changed command \"A\": true (ai = true)"]);
        // Turning it off is shown too, like any change of a command.
        let lines = guarded_changes(
            &config.settings,
            &config.commands,
            &old.settings,
            &old.commands,
        );
        assert_eq!(lines, ["changed command \"A\": true"]);
    }

    #[test]
    fn places_that_stop_being_private_in_the_log_ask_first() {
        let (old, _) = parse("[log]\nprivate = [\"~/hr\", \"*.key\"]\nhuman_changes = false\n");
        let (new, _) = parse("[log]\nprivate = [\"*.key\", \"~/tax\"]\nkeep_days = 3\n");
        let lines = guarded_changes(&old.settings, &[], &new.settings, &[]);
        assert_eq!(
            lines,
            [
                "[log] private - \"~/hr\"",
                "[log] human_changes: false -> true"
            ]
        );
        // A private place added, or the log turned off: nothing to ask.
        assert_eq!(
            guarded_changes(&new.settings, &[], &old.settings, &[]),
            ["[log] private - \"~/tax\""]
        );
        assert_eq!(new.settings.log_keep().days, 3);
        assert_eq!(new.settings.log_keep().lines, crate::human_log::KEEP_LINES);
        assert!(errors("[log]\nkeep_lines = 0\n")[0]
            .reason
            .en
            .contains("more than 0"));
    }

    #[test]
    fn wrong_commands_are_reported_with_their_line_and_left_out() {
        let text = r#"[keys.filer]
"z" = "quit"

[[commands]]
name = "Ok"
run = "true"
key = "k"

[[commands]]
name = "Bad placeholder"
run = "cp {flie} {other_dir}"

[[commands]]
name = "Taken by keys.filer"
run = "true"
key = "z"

[[commands]]
name = "Taken by a command"
run = "true"
key = "k"

[[commands]]
run = ["echo", 1]
mode = "fast"
colour = "red"

[[commands]]
name = "Quote"
run = "echo 'oops"
remote = "run"

[[commands]]
name = "Files inside"
run = "tar --files={files}"
"#;
        let (config, errs) = parse(text);
        let got: Vec<(Option<usize>, &str)> =
            errs.iter().map(|e| (e.line, e.item.as_str())).collect();
        assert_eq!(
            got,
            [
                (Some(11), "commands[2].run"),
                (Some(16), "commands[3].key"),
                (Some(21), "commands[4].key"),
                (Some(23), "commands[5]"),
                (Some(24), "commands[5].run"),
                (Some(25), "commands[5].mode"),
                (Some(26), "commands[5].colour"),
                (Some(30), "commands[6].run"),
                (Some(31), "commands[6].remote"),
                (Some(35), "commands[7].run"),
            ],
            "{errs:#?}"
        );
        let reasons: Vec<&str> = errs.iter().map(|e| e.reason.en.as_str()).collect();
        assert!(reasons[0].starts_with("unknown placeholder {flie}"));
        assert_eq!(reasons[1], "\"z\" is already changed in [keys.filer]");
        assert_eq!(reasons[2], "\"k\" is already the key of another command");
        assert_eq!(reasons[3], "needs a name");
        assert_eq!(reasons[5], "\"fast\" is not one of terminal, background");
        assert_eq!(reasons[8], "\"run\" is not one of refuse");
        // Only the good one is kept, with its key; `z` stays as keys.filer says.
        let names: Vec<&str> = config.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Ok"]);
        assert_eq!(
            config
                .keys
                .lookup(KeyMode::Filer, Key::plain(KeyCode::Char('k'))),
            Some(Some(Command::RunExternal(0)))
        );
        assert_eq!(
            config
                .keys
                .lookup(KeyMode::Filer, Key::plain(KeyCode::Char('z'))),
            Some(Some(Command::Quit))
        );
        // A mistake in a command does not make the AI guard refuse all.
        assert_eq!(ai_deny_unsure(&errs), None);
        // Neither does a [[commands]] that is not a list of tables.
        let errs = errors("commands = \"zip\"\n");
        assert_eq!(errs[0].item, "commands");
        assert_eq!(ai_deny_unsure(&errs), None);
    }

    #[test]
    fn a_command_key_may_come_before_the_keys_it_conflicts_with() {
        let (config, errs) = parse(
            "[[commands]]\nname = \"A\"\nrun = \"true\"\nkey = \"z\"\n\n[keys.filer]\n\"z\" = \"quit\"\n",
        );
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(
            (errs[0].line, errs[0].item.as_str()),
            (Some(4), "commands[1].key")
        );
        assert!(config.commands.is_empty());
    }

    #[test]
    fn dialog_and_text_input_commands_are_no_actions() {
        let errs = errors("[keys.filer]\n\"y\" = \"confirm_delete\"\n\"z\" = \"insert_char\"\n");
        assert_eq!(errs.len(), 2);
        assert!(errs
            .iter()
            .all(|e| e.reason.en.starts_with("unknown action")));
    }

    #[test]
    fn config_path_prefers_kura_config_then_xdg_then_home() {
        let os = |s: &'static str| Some(OsStr::new(s));
        assert_eq!(
            config_path(os("/c/k.toml"), os("/x"), os("/h")),
            Some((PathBuf::from("/c/k.toml"), true))
        );
        assert_eq!(
            config_path(None, os("/x"), os("/h")),
            Some((PathBuf::from("/x/kura/config.toml"), false))
        );
        assert_eq!(
            config_path(os(""), os(""), os("/h")),
            Some((PathBuf::from("/h/.config/kura/config.toml"), false))
        );
        assert_eq!(config_path(None, None, None), None);
    }

    #[test]
    fn errors_summary_shows_the_first_and_the_count() {
        let errs = errors("[general]\nwatch = 1\nopener = 2\n");
        let path = Path::new("/h/.config/kura/config.toml");
        let summary = errors_summary(Some(path), &errs).unwrap();
        assert_eq!(
            summary.en,
            "config.toml:2: general.watch: must be a string, not an integer (+1 more)"
        );
        // The status line of a Japanese screen; `kura config check` stays
        // English.
        assert_eq!(
            summary.ja,
            "config.toml:2: general.watch: 文字列にする (整数ではなく) (ほか 1 件)"
        );
        assert_eq!(
            error_line(path, &errs[0]),
            "/h/.config/kura/config.toml:2: general.watch: must be a string, not an integer"
        );
        assert_eq!(
            errs[0].to_string(),
            "line 2: general.watch: must be a string, not an integer"
        );
        assert_eq!(errors_summary(Some(path), &[]), None);
    }

    #[test]
    fn startup_settings_apply_to_a_pane() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".hidden"), "").unwrap();
        std::fs::write(tmp.path().join("b.txt"), "").unwrap();
        std::fs::write(tmp.path().join("a.rs"), "").unwrap();
        let mut pane = crate::app::Pane::new(tmp.path().to_path_buf()).unwrap();
        assert_eq!(pane.items.len(), 3);
        let (config, errs) =
            parse("[startup]\nsort = \"ext\"\nreverse = true\nhidden = false\ncolumns = false\n");
        assert_eq!(errs, []);
        config.settings.apply_startup(&mut pane).unwrap();
        assert_eq!(pane.sort, Some(SortBy::Extension));
        assert!(pane.reverse && !pane.show_columns);
        assert_eq!(pane.hiding, crate::app::Hiding::All);
        let names: Vec<String> = pane
            .items
            .iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["b.txt", "a.rs"]);
    }

    #[test]
    fn startup_hide_defaults_to_zone_identifier_and_can_be_empty() {
        let sources = |text: &str| -> Vec<String> {
            let (config, errs) = parse(text);
            assert_eq!(errs, []);
            config
                .settings
                .hide_patterns()
                .iter()
                .map(|p| p.as_str().to_string())
                .collect()
        };
        assert_eq!(sources(""), ["*:Zone.Identifier"]);
        assert_eq!(
            sources("[startup]\nsort = \"ext\"\n"),
            ["*:Zone.Identifier"]
        );
        assert_eq!(sources("[startup]\nhide = []\n"), Vec::<String>::new());
        assert_eq!(
            sources("[startup]\nhide = [\"*:Zone.Identifier\", \".DS_Store\", \"__MACOSX/\"]\n"),
            ["*:Zone.Identifier", ".DS_Store", "__MACOSX/"]
        );
        // Not a pattern: reported, and the default is kept.
        let (config, errs) = parse("[startup]\nhide = [\".DS_Store\", \";\"]\n");
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].item, "startup.hide");
        assert!(errs[0].reason.en.contains("not a name pattern"), "{errs:?}");
        assert_eq!(config.settings.hide_patterns().len(), 1);
        let (_, errs) = parse("[startup]\nhide = [\"\"]\n");
        assert_eq!(errs.len(), 1);
        let (_, errs) = parse("[startup]\nhide = \"*.tmp\"\n");
        assert_eq!(errs.len(), 1);
    }

    #[test]
    fn startup_hide_applies_to_a_pane() {
        let tmp = tempfile::tempdir().unwrap();
        for n in [".env", "a", "a:Zone.Identifier", "Thumbs.db"] {
            std::fs::write(tmp.path().join(n), "").unwrap();
        }
        let names = |pane: &crate::app::Pane| -> Vec<String> {
            pane.items
                .iter()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        };
        let mut pane = crate::app::Pane::new(tmp.path().to_path_buf()).unwrap();
        // Without a config file: the default.
        assert_eq!(names(&pane), [".env", "Thumbs.db", "a"]);
        let (config, _) = parse("[startup]\nhide = [\"Thumbs.db\"]\n");
        config.settings.apply_startup(&mut pane).unwrap();
        assert_eq!(names(&pane), [".env", "a", "a:Zone.Identifier"]);
        // `hidden = false` starts with both hidden.
        let (config, _) = parse("[startup]\nhidden = false\n");
        config.settings.apply_startup(&mut pane).unwrap();
        assert_eq!(pane.hiding, crate::app::Hiding::All);
        assert_eq!(names(&pane), ["Thumbs.db", "a"]);
    }

    #[test]
    fn no_startup_settings_leave_the_pane_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let mut pane = crate::app::Pane::new(tmp.path().to_path_buf()).unwrap();
        Settings::default().apply_startup(&mut pane).unwrap();
        assert_eq!(pane.sort, None);
        // The columns are shown by default (#205).
        assert!(pane.dirs_first && pane.show_columns && !pane.reverse);
        assert_eq!(pane.hiding, crate::app::Hiding::Matches);
    }

    #[test]
    fn sizes_take_an_integer_or_a_unit() {
        for (text, bytes) in [
            ("64MiB", 64 << 20),
            ("200MB", 200_000_000),
            ("200 mb", 200_000_000),
            ("1GiB", 1 << 30),
            ("3kb", 3000),
            ("2KiB", 2048),
            ("512B", 512),
            ("1048576", 1 << 20),
        ] {
            assert_eq!(parse_size(text), Ok(bytes), "{text}");
        }
        for text in ["", "MiB", "64M", "1.5GiB", "-1", "64 MiBs", "0", "0MiB"] {
            assert!(parse_size(text).is_err(), "{text}");
        }
        assert!(parse_size("99999999999GiB")
            .unwrap_err()
            .en
            .contains("too large"));
        assert!(parse_size("0").unwrap_err().en.contains("no unlimited"));
    }

    #[test]
    fn html_settings_are_checked() {
        let (config, errs) = parse(
            "[preview]\nhtml = false\nhtml_size = \"1280x720\"\nhtml_renderer = [\"shot\", \"{path}\", \"{out}\"]\n",
        );
        assert!(errs.is_empty(), "{errs:?}");
        assert!(!config.settings.preview_html());
        assert_eq!(config.settings.html_size(), (1280, 720));
        assert_eq!(
            config.settings.html_renderer().unwrap(),
            ["shot", "{path}", "{out}"]
        );
        let defaults = Settings::default();
        assert!(defaults.preview_html());
        assert_eq!(defaults.html_size(), crate::html::DEFAULT_SIZE);
        assert_eq!(defaults.html_renderer(), None);
        for bad in ["\"big\"", "\"50x50\"", "1920"] {
            let (config, errs) = parse(&format!("[preview]\nhtml_size = {bad}\n"));
            assert_eq!(errs.len(), 1, "{bad}");
            assert_eq!(errs[0].item, "preview.html_size");
            assert_eq!(config.settings.html_size(), crate::html::DEFAULT_SIZE);
        }
        // Without a browser or a command, nothing draws HTML.
        assert_eq!(crate::html::choose_renderer(&defaults, None), None);
        let browser = crate::html::Browser {
            program: "/b/chrome".into(),
        };
        assert_eq!(
            crate::html::choose_renderer(&defaults, Some(&browser)),
            Some(crate::html::Renderer::Browser(browser.clone()))
        );
        assert_eq!(
            crate::html::choose_renderer(&config.settings, Some(&browser)),
            None,
            "html = false"
        );
        let (custom, _) = parse("[preview]\nhtml_renderer = \"shot {out}\"\n");
        assert_eq!(
            crate::html::choose_renderer(&custom.settings, Some(&browser)),
            Some(crate::html::Renderer::Custom(vec![
                "shot".into(),
                "{out}".into()
            ]))
        );
    }

    #[test]
    fn video_player_is_split_into_words_when_read() {
        let (config, errs) =
            parse("[preview]\nvideo_player = \"mpv --vo=tct '--title=a b' -- {path}\"\n");
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(
            config.settings.video_player().unwrap(),
            ["mpv", "--vo=tct", "--title=a b", "--", "{path}"]
        );
        assert_eq!(Settings::default().video_player(), None);
        // A list, like `run`.
        let (config, errs) =
            parse("[preview]\nvideo_player = [\"mpv\", \"--title=a b\", \"{path}\"]\n");
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(
            config.settings.video_player().unwrap(),
            ["mpv", "--title=a b", "{path}"]
        );
        for bad in [
            "\"mpv 'oops\"",
            "\" \"",
            "[]",
            "[\"\"]",
            "[\"mpv\", 1]",
            "1",
        ] {
            let (config, errs) = parse(&format!("[preview]\nvideo_player = {bad}\n"));
            assert_eq!(errs.len(), 1, "{bad}: {errs:?}");
            assert_eq!(errs[0].item, "preview.video_player");
            assert_eq!(errs[0].line, Some(2));
            assert_eq!(config.settings.video_player(), None);
        }
    }

    #[test]
    fn remote_max_size_is_checked_with_its_line() {
        let (config, errs) = parse("[preview]\nremote_max_size = \"200MB\"\n");
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(config.settings.remote_preview_max(), 200_000_000);
        let (config, _) = parse("[preview]\nremote_max_size = 1048576\n");
        assert_eq!(config.settings.remote_preview_max(), 1 << 20);
        assert_eq!(
            Settings::default().remote_preview_max(),
            crate::preview::REMOTE_PREVIEW_MAX
        );
        for (value, reason) in [
            ("0", "must be more than 0 bytes"),
            ("-5", "must be more than 0 bytes"),
            ("\"0MiB\"", "must be more than 0 bytes"),
            ("\"64M\"", "is not a size such as"),
            (
                "1.5",
                "must be a size such as \"64MiB\" or a number of bytes, not a number",
            ),
            ("true", "not true / false"),
        ] {
            let text =
                format!("[general]\nwatch = \"poll\"\n[preview]\nremote_max_size = {value}\n");
            let (config, errs) = parse(&text);
            assert_eq!(errs.len(), 1, "{value}: {errs:?}");
            assert_eq!(errs[0].line, Some(4), "{value}");
            assert_eq!(errs[0].item, "preview.remote_max_size");
            assert!(errs[0].reason.en.contains(reason), "{value}: {}", errs[0]);
            // The default stays.
            assert_eq!(
                config.settings.remote_preview_max(),
                crate::preview::REMOTE_PREVIEW_MAX
            );
        }
    }

    #[test]
    fn every_sort_name_is_a_sort_order() {
        for name in SORT_NAMES {
            assert!(sort_by_name(name).is_some(), "{name}");
        }
    }

    #[test]
    fn the_removed_name_of_pane_zoom_is_not_read_and_says_the_new_name() {
        // Not read: the pane zoom keeps its default.
        let (config, errs) = parse("[preview]\nherdr_zoom = false\n");
        assert_eq!(errs, [], "a warning, so the rest of the file is used");
        assert!(config.settings.preview_pane_zoom());
        assert_eq!(config.warnings.len(), 1);
        let warning = &config.warnings[0];
        assert_eq!(warning.item, "preview.herdr_zoom");
        assert_eq!(warning.line, Some(2));
        // Not just "unknown setting": it says 2.0 removed it and what to use.
        for reason in [&warning.reason.en, &warning.reason.ja] {
            assert!(reason.contains("2.0"), "{reason}");
            assert!(reason.contains("`pane_zoom`"), "{reason}");
            assert!(!reason.contains("unknown") && !reason.contains("知らない"));
        }
        // Whatever its value is: it is not checked as a setting.
        let (config, errs) = parse("[preview]\nherdr_zoom = 3\nfullscreen = true\n");
        assert_eq!(errs, []);
        assert_eq!(config.warnings.len(), 1);
        assert_eq!(config.settings.flag("preview", "fullscreen"), Some(true));
        // The new name: no warning, and the old one beside it changes nothing.
        let (config, _) = parse("[preview]\npane_zoom = false\n");
        assert!(!config.settings.preview_pane_zoom());
        assert_eq!(config.warnings, []);
        let (config, _) = parse("[preview]\npane_zoom = true\nherdr_zoom = false\n");
        assert!(config.settings.preview_pane_zoom());
        assert!(parse("").0.settings.preview_pane_zoom());
        // Only in its own section, and other unknown names stay mistakes.
        let (config, errs) = parse("[general]\nherdr_zoom = false\n[preview]\nzoom = 1\n");
        assert_eq!(config.warnings, []);
        assert_eq!(errs.len(), 2);
        assert!(errs.iter().all(|e| e.reason.en == "unknown setting"));
        // A removed name is no setting, and its new name is one.
        for (section, old, new) in REMOVED {
            assert!(find_setting(section, old).is_none(), "{old}");
            assert!(find_setting(section, new).is_some(), "{new}");
        }
    }

    #[test]
    fn the_docs_list_every_setting_mode_and_action() {
        let docs = [
            ("config.md", include_str!("../site/content/docs/config.md")),
            (
                "config.ja.md",
                include_str!("../site/content/docs/config.ja.md"),
            ),
        ];
        for (file, doc) in docs {
            let names = KeyMode::ALL
                .iter()
                .map(|m| m.name())
                .chain(keymap::ACTIONS.iter().map(|(n, _, _)| *n));
            for name in names {
                assert!(doc.contains(&format!("`{name}`")), "{file}: {name}");
            }
            for s in SETTINGS {
                assert!(doc.contains(&format!("[{}]", s.section)), "{file}: {s:?}");
                assert!(doc.contains(s.key), "{file}: {s:?}");
                if let Some(env) = s.env {
                    assert!(doc.contains(env), "{file}: {env}");
                }
            }
        }
    }

    #[test]
    fn the_docs_list_every_placeholder_and_variable_of_the_commands() {
        let docs = [
            include_str!("../site/content/docs/config.md"),
            include_str!("../site/content/docs/config.ja.md"),
        ];
        for doc in docs {
            for (name, _) in crate::external::VARS {
                assert!(doc.contains(&format!("`{{{name}}}`")), "{name}");
            }
            for var in crate::external::ENV_VARS {
                assert!(doc.contains(var), "{var}");
            }
        }
    }

    #[test]
    fn mistakes_that_may_drop_ai_deny_are_found() {
        assert_eq!(ai_deny_unsure(&errors("[ai]\ndeny = [\".env\"]\n")), None);
        // A bad allow only narrows what AI may use.
        assert_eq!(ai_deny_unsure(&errors("[ai]\nallow = 1\n")), None);
        assert_eq!(ai_deny_unsure(&errors("[general]\nwatch = \"x\"\n")), None);
        for text in [
            "[ai]\ndeny = \".env\"\n",
            "ai = 1\n",
            "[ai]\ndeny = [\".env\"\n",
        ] {
            assert!(ai_deny_unsure(&errors(text)).is_some(), "{text}");
        }
    }

    #[test]
    fn the_ai_section_takes_lists() {
        let text = "[ai]\nallow = [\"~/notes\", \"srv:/app\"]\ndeny = [\".env\"]\nclaude_settings = false\n";
        let (config, errs) = parse(text);
        assert!(errs.is_empty(), "{errs:?}");
        let s = &config.settings;
        assert_eq!(s.list("ai", "allow"), ["~/notes", "srv:/app"]);
        assert_eq!(s.list("ai", "deny"), [".env"]);
        assert!(!s.ai_claude_settings());
        // Defaults.
        let (config, _) = parse("");
        assert!(config.settings.list("ai", "deny").is_empty());
        assert!(config.settings.ai_claude_settings());
        // Mistakes keep the default.
        let errs = errors("[ai]\nallow = \"~/x\"\ndeny = [1]\n");
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert_eq!(errs[0].reason.en, "must be a list of strings, not a string");
        assert_eq!(
            errs[1].reason.en,
            "must be a list of strings, not of an integer"
        );
        assert_eq!(errors("[ai]\ndeny = [\" \"]\n").len(), 1);
    }

    #[test]
    fn environment_variables_win_over_the_file() {
        let (config, _) = parse("[general]\nopener = \"zed\"\n[agent]\nlog = \"~/a.log\"\n");
        let s = &config.settings;
        let home = Some(OsStr::new("/home/u"));
        let pick = |env, value: Option<&str>| {
            pick(env, value.map(OsString::from), s, home).map(|(v, _)| v)
        };
        assert_eq!(pick("KURA_OPENER", Some("code")), Some("code".into()));
        assert_eq!(pick("KURA_OPENER", Some("")), Some("zed".into()));
        assert_eq!(pick("KURA_OPENER", None), Some("zed".into()));
        assert_eq!(pick("KURA_WATCH", None), None);
        assert_eq!(pick("KURA_WATCH", Some("off")), Some("off".into()));
        assert_eq!(pick("KURA_AGENT_LOG", None), Some("/home/u/a.log".into()));
        assert_eq!(pick("KURA_AGENT_LOG", Some("/x")), Some("/x".into()));
    }

    #[test]
    fn agent_on_done_defaults_to_notify() {
        let on_done = |text: &str| {
            let (config, errs) = parse(text);
            (config.settings.agent_on_done(), errs.len())
        };
        assert_eq!(on_done(""), (OnDone::Notify, 0));
        assert_eq!(
            on_done("[agent]\non_done = \"notify\"\n"),
            (OnDone::Notify, 0)
        );
        assert_eq!(
            on_done("[agent]\non_done = \"open_changes\"\n"),
            (OnDone::OpenChanges, 0)
        );
        assert_eq!(on_done("[agent]\non_done = \"off\"\n"), (OnDone::Off, 0));
        // A mistake is reported and keeps the default.
        let errs = errors("[agent]\non_done = \"open\"\n");
        assert_eq!(errs[0].item, "agent.on_done");
        assert_eq!(on_done("[agent]\non_done = \"open\"\n").0, OnDone::Notify);
    }

    #[test]
    fn mouse_and_pane_ratio_settings() {
        use crate::mouse::mouse_enabled;
        let on = |text: &str, var: Option<&str>| {
            let (config, errs) = parse(text);
            assert_eq!(errs, [], "{text}");
            let v = pick(
                "KURA_MOUSE",
                var.map(OsString::from),
                &config.settings,
                None,
            );
            mouse_enabled(v.map(|(v, _)| v.to_string_lossy().into_owned()).as_deref())
        };
        // Off by default.
        assert!(!on("", None));
        assert!(on("[general]\nmouse = true\n", None));
        assert!(!on("[general]\nmouse = false\n", None));
        // The variable wins, either way.
        assert!(on("", Some("on")));
        assert!(!on("[general]\nmouse = true\n", Some("off")));
        assert!(on("[general]\nmouse = false\n", Some("true")));
        let ratio = |text: &str| parse(text).0.settings.pane_ratio();
        assert_eq!(ratio(""), 500);
        assert_eq!(ratio("[startup]\npane_ratio = 30\n"), 300);
        for bad in ["5", "95", "\"40\""] {
            let text = format!("[startup]\npane_ratio = {bad}\n");
            let errs = errors(&text);
            assert_eq!(errs[0].item, "startup.pane_ratio", "{bad}");
            assert_eq!(ratio(&text), 500);
        }
    }

    #[test]
    fn image_scale_is_auto_or_1_to_4() {
        use crate::zoom::Scale;
        let scale = |text: &str| parse(text).0.settings.image_scale();
        assert_eq!(scale(""), Scale::Auto);
        assert_eq!(scale("[preview]\nimage_scale = \"auto\"\n"), Scale::Auto);
        for n in 1..=4u8 {
            let text = format!("[preview]\nimage_scale = {n}\n");
            assert_eq!(errors(&text), [], "{n}");
            assert_eq!(scale(&text), Scale::Fixed(n));
        }
        for bad in ["0", "5", "-1", "\"2\"", "1.5", "true", "\"big\""] {
            let text = format!("[preview]\nimage_scale = {bad}\n");
            let errs = errors(&text);
            assert_eq!(errs[0].item, "preview.image_scale", "{bad}");
            assert_eq!(scale(&text), Scale::Auto, "{bad}");
        }
    }

    #[test]
    fn line_numbers_are_relative_unless_set() {
        use crate::line_numbers::LineNumbers;
        let mode = |text: &str| parse(text).0.settings.line_numbers();
        assert_eq!(mode(""), LineNumbers::Relative);
        for (name, want) in [
            ("relative", LineNumbers::Relative),
            ("absolute", LineNumbers::Absolute),
            ("off", LineNumbers::Off),
        ] {
            let text = format!("[general]\nline_numbers = \"{name}\"\n");
            assert_eq!(errors(&text), [], "{name}");
            assert_eq!(mode(&text), want);
        }
        // A mistake is reported and keeps the default.
        let text = "[general]\nline_numbers = \"on\"\n";
        assert_eq!(errors(text)[0].item, "general.line_numbers");
        assert_eq!(mode(text), LineNumbers::Relative);
    }

    #[test]
    fn wheel_rows_is_from_1_to_20() {
        let rows = |text: &str| parse(text).0.settings.wheel_rows();
        // One row by default.
        assert_eq!(rows(""), 1);
        for n in [1, 5, 20] {
            let text = format!("[general]\nwheel_rows = {n}\n");
            assert_eq!(errors(&text), [], "{n}");
            assert_eq!(rows(&text), n);
        }
        // A mistake is reported and keeps the default.
        for bad in ["0", "21", "-3", "\"3\"", "1.5"] {
            let text = format!("[general]\nwheel_rows = {bad}\n");
            let errs = errors(&text);
            assert_eq!(errs[0].item, "general.wheel_rows", "{bad}");
            assert_eq!(rows(&text), 1, "{bad}");
        }
    }

    #[test]
    fn the_history_is_kept_unless_turned_off() {
        let kept = |text: &str| parse(text).0.settings.history_persist();
        assert!(kept(""));
        assert!(kept("[general]\nhistory_persist = true\n"));
        assert!(!kept("[general]\nhistory_persist = false\n"));
        let errs = errors("[general]\nhistory_persist = \"no\"\n");
        assert_eq!(errs[0].item, "general.history_persist");
    }

    #[test]
    fn free_space_is_shown_unless_turned_off() {
        let shown = |text: &str| parse(text).0.settings.free_space();
        assert!(shown(""));
        assert!(shown("[general]\nfree_space = true\n"));
        assert!(!shown("[general]\nfree_space = false\n"));
        let errs = errors("[general]\nfree_space = \"off\"\n");
        assert_eq!(errs[0].item, "general.free_space");
        assert!(shown("[general]\nfree_space = \"off\"\n"));
    }

    #[test]
    fn zoxide_add_comes_from_the_file_or_the_variable() {
        use crate::zoxide::add_enabled;
        let on = |text: &str, var: Option<&str>| {
            let (config, errs) = parse(text);
            assert_eq!(errs, [], "{text}");
            let v = pick(
                "KURA_ZOXIDE_ADD",
                var.map(OsString::from),
                &config.settings,
                None,
            );
            add_enabled(v.map(|(v, _)| v.to_string_lossy().into_owned()).as_deref())
        };
        assert!(!on("", None));
        assert!(on("[general]\nzoxide_add = true\n", None));
        assert!(!on("[general]\nzoxide_add = false\n", None));
        // The variable wins, either way.
        assert!(!on("[general]\nzoxide_add = true\n", Some("false")));
        assert!(on("[general]\nzoxide_add = false\n", Some("1")));
        assert!(on("", Some("true")));
        // Only true / false in the file.
        let errs = errors("[general]\nzoxide_add = \"yes\"\n");
        assert_eq!(errs[0].item, "general.zoxide_add");
        assert_eq!(errs[0].reason.en, "must be true or false, not a string");
    }

    #[test]
    fn the_origin_says_where_a_value_came_from() {
        let (config, _) = parse("[preview]\nimage_protocol = \"sixel\"\n");
        let s = &config.settings;
        let pick =
            |value: Option<&str>| pick("KURA_IMAGE_PROTOCOL", value.map(OsString::from), s, None);
        let env = pick(Some("kitty")).unwrap();
        assert_eq!(env, ("kitty".into(), Origin::Env));
        assert_eq!(env.1.describe("KURA_IMAGE_PROTOCOL"), "KURA_IMAGE_PROTOCOL");
        let file = pick(None).unwrap();
        assert_eq!(file.0, "sixel");
        assert_eq!(
            file.1.describe("KURA_IMAGE_PROTOCOL"),
            "preview.image_protocol in the config file"
        );
        assert_eq!(pick(Some("")).unwrap().1, file.1);
        let none = parse("").0.settings;
        assert_eq!(super::pick("KURA_CELL_SIZE", None, &none, None), None);
    }

    #[test]
    fn tests_see_no_settings() {
        assert_eq!(settings(), &Settings::default());
    }
}
