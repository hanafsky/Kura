//! The AI guard: what operations that come from an AI may touch, so that
//! kura (which runs with the user's rights, outside any agent sandbox)
//! cannot be used to carry files an agent may not read to where it can.
//!
//! - Requests from an AI ([`Origin::Agent`]: `kura msg`, the external
//!   commands it runs, later plans) may only touch the *allowed* folders: the folder
//!   kura was started in, its git worktrees and `[ai] allow` of the config
//!   file (`host:/path` for an ssh host). Inside them, the *denied* places
//!   are refused: `[ai] deny` and the `Read(...)` rules of Claude Code's
//!   `permissions.deny` ([`ClaudeFile`]).
//! - Keys pressed by the user ([`Origin::User`]) are never refused, but
//!   handing a denied file to an agent (`Y`) or copying one into an
//!   allowed folder (`c` / `m` / `p`) asks first.
//!
//! Every path is checked as given (its parent resolved) *and* as its real
//! target (symbolic links resolved, `..` removed); a deny rule that
//! matches either refuses, and both must lie in an allowed folder. A path
//! that does not exist yet (a destination) is checked through its nearest
//! existing ancestor.
//!
//! The checks are plain functions of a [`Policy`], built once at startup
//! ([`Policy::build`]) from paths that tests replace. What an AI is told
//! when it is refused ([`Refusal::message`]) never names the place; the
//! log ([`log_line`]) does.

use std::io;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::i18n::{tt, Text, Tr};

/// Who asked for an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A key pressed in kura.
    User,
    /// `kura msg`, the external commands it runs (and later plans).
    Agent,
}

/// The longest walk through a folder that is about to be copied, looking
/// for denied entries in it ([`Policy::denied_inside`]). A larger folder
/// counts as containing one.
pub const WALK_LIMIT: usize = 20_000;

/// Where a deny rule comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleSource {
    /// `[ai] deny` of kura's config file.
    Config,
    /// `permissions.deny` of a Claude Code settings file (shown as given,
    /// e.g. `~/.claude/settings.json`).
    Claude(String),
    /// `[log] private` of kura's config file, or a place kura keeps out of
    /// its log by default (`~/.ssh`, ...): only for the log of what the
    /// user did ([`crate::human_log`]).
    Private,
}

impl RuleSource {
    /// Where the rule is written, e.g. `~/.claude/settings.json`.
    pub fn label(&self) -> &str {
        match self {
            RuleSource::Config => "kura config [ai] deny",
            RuleSource::Claude(file) => file,
            RuleSource::Private => "kura config [log] private",
        }
    }

    fn describe(&self) -> Text {
        match self {
            RuleSource::Config => "[ai] deny".into(),
            RuleSource::Private => "[log] private".into(),
            RuleSource::Claude(file) => tt!(
                "a Claude Code Read rule ({file})",
                "Claude Code の Read の規則 ({file})"
            ),
        }
    }
}

/// One path segment of a [`Pattern`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seg {
    /// `**`: any number of segments (none too).
    Any,
    /// A name, maybe with `*` (any characters) and `?` (one character).
    Glob(String),
}

impl Seg {
    fn is_literal(&self) -> bool {
        matches!(self, Seg::Glob(g) if !g.contains(['*', '?']))
    }
}

/// A gitignore-like pattern, anchored at the root (a relative pattern is
/// stored with a leading `**`). It matches a path when it matches the path
/// or one of its ancestors: a matched folder covers everything in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    segs: Vec<Seg>,
}

/// Characters of glob syntax kura does not understand. A segment that has
/// one is dropped together with everything after it, so the rule covers
/// the whole folder before it (the safe side).
const UNKNOWN_SYNTAX: [char; 5] = ['[', ']', '{', '}', '\\'];

impl Pattern {
    /// Everything.
    fn everything() -> Pattern {
        Pattern { segs: vec![] }
    }

    /// Parse `glob`, `/`-separated. `relative` puts `**` in front (any
    /// depth). `.` segments are dropped and `..` removes the segment
    /// before it when that is a plain name.
    fn parse(glob: &str, relative: bool) -> Pattern {
        let mut segs = Vec::new();
        if relative {
            segs.push(Seg::Any);
        }
        for part in glob.split('/') {
            match part {
                "" | "." => {}
                ".." => match segs.last() {
                    Some(s) if s.is_literal() => {
                        segs.pop();
                    }
                    // `**/..` or `*/..`: unknown; cover what came before.
                    _ => break,
                },
                "**" => segs.push(Seg::Any),
                p if p.contains(UNKNOWN_SYNTAX) => break,
                p => segs.push(Seg::Glob(p.to_string())),
            }
        }
        // A trailing `**` adds nothing: a match covers what is inside.
        while segs.len() > 1 && segs.last() == Some(&Seg::Any) {
            segs.pop();
        }
        if segs == [Seg::Any] {
            segs.clear();
        }
        Pattern { segs }
    }

    /// The pattern anchored at `base` (an absolute path).
    fn under(base: &Path, rest: &str) -> Pattern {
        let mut text = base.to_string_lossy().into_owned();
        text.push('/');
        text.push_str(rest);
        Pattern::parse(&text, false)
    }

    /// The leading plain names, as a path (`/` if none).
    fn literal_prefix(&self) -> (PathBuf, usize) {
        let mut path = PathBuf::from("/");
        let mut n = 0;
        for seg in &self.segs {
            match seg {
                Seg::Glob(g) if seg.is_literal() => path.push(g),
                _ => break,
            }
            n += 1;
        }
        (path, n)
    }

    /// The same pattern with its leading plain names replaced by their
    /// real path (`/tmp/x` → `/private/tmp/x` on macOS), if that differs.
    fn real_variant(&self) -> Option<Pattern> {
        let (prefix, n) = self.literal_prefix();
        if n == 0 {
            return None;
        }
        let real = real_path(&prefix).ok()?;
        if real == prefix {
            return None;
        }
        let mut segs: Vec<Seg> = components(&real).into_iter().map(Seg::Glob).collect();
        segs.extend_from_slice(&self.segs[n..]);
        Some(Pattern { segs })
    }

    /// Whether the pattern matches `path` (absolute) or an ancestor of it.
    pub fn matches(&self, path: &Path) -> bool {
        let comps = components(path);
        (0..=comps.len()).any(|k| match_segs(&self.segs, &comps[..k]))
    }
}

/// The names of the normal components of `path`.
fn components(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

fn match_segs(segs: &[Seg], comps: &[String]) -> bool {
    match segs.split_first() {
        None => comps.is_empty(),
        Some((Seg::Any, rest)) => (0..=comps.len()).any(|i| match_segs(rest, &comps[i..])),
        Some((Seg::Glob(g), rest)) => match comps.split_first() {
            Some((c, more)) => glob_match(g, c) && match_segs(rest, more),
            None => false,
        },
    }
}

/// `*` and `?` within one name. On macOS, whose disks usually ignore case,
/// case is ignored too (a deny rule for `.env` also covers `.ENV`).
fn glob_match(glob: &str, name: &str) -> bool {
    let fold = |s: &str| -> Vec<char> {
        if cfg!(target_os = "macos") {
            s.to_lowercase().chars().collect()
        } else {
            s.chars().collect()
        }
    };
    let (g, n) = (fold(glob), fold(name));
    let (mut gi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if gi < g.len() && (g[gi] == '?' || g[gi] == n[ni]) {
            gi += 1;
            ni += 1;
        } else if gi < g.len() && g[gi] == '*' {
            star = Some((gi, ni));
            gi += 1;
        } else if let Some((sg, sn)) = star {
            gi = sg + 1;
            ni = sn + 1;
            star = Some((sg, sn + 1));
        } else {
            return false;
        }
    }
    g[gi..].iter().all(|&c| c == '*')
}

/// A deny rule: a pattern and where it was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// The rule as written, for the log.
    pub text: String,
    pub source: RuleSource,
    patterns: Vec<Pattern>,
}

impl Rule {
    fn new(text: impl Into<String>, source: RuleSource, pattern: Pattern) -> Rule {
        let mut patterns = vec![pattern];
        if let Some(real) = patterns[0].real_variant() {
            patterns.push(real);
        }
        Rule {
            text: text.into(),
            source,
            patterns,
        }
    }

    fn matches(&self, path: &Path) -> bool {
        self.patterns.iter().any(|p| p.matches(path))
    }
}

/// A Claude Code settings file to read the `Read(...)` deny rules of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeFile {
    pub path: PathBuf,
    /// How the file is named in messages, e.g. `~/.claude/settings.json`.
    pub label: String,
    /// What a rule starting with one `/` is relative to: `~/.claude` for
    /// the user's settings, the start folder for a project's.
    pub base: PathBuf,
}

/// The Claude Code settings files kura reads: the user's and the start
/// folder's (shared and local).
pub fn claude_files(home: Option<&Path>, launch_dir: &Path) -> Vec<ClaudeFile> {
    let mut files = Vec::new();
    if let Some(home) = home {
        let base = home.join(".claude");
        files.push(ClaudeFile {
            path: base.join("settings.json"),
            label: "~/.claude/settings.json".into(),
            base,
        });
    }
    for name in ["settings.json", "settings.local.json"] {
        files.push(ClaudeFile {
            path: launch_dir.join(".claude").join(name),
            label: format!(".claude/{name}"),
            base: launch_dir.to_path_buf(),
        });
    }
    files
}

/// The `Read` rules of a `permissions.deny` list, as patterns. Bare
/// `Read`, `Read()` and `Read(*)` deny everything. Other tools' rules
/// (`Edit(...)`, `Bash(...)`) are not about reading and are skipped.
pub fn claude_read_patterns(
    deny: &[String],
    base: &Path,
    home: Option<&Path>,
) -> Vec<(String, Pattern)> {
    deny.iter()
        .filter_map(|rule| {
            let rule = rule.trim();
            let inner = if rule == "Read" {
                ""
            } else {
                rule.strip_prefix("Read(")?.strip_suffix(')')?
            };
            Some((rule.to_string(), claude_pattern(inner.trim(), base, home)))
        })
        .collect()
}

/// One `Read(...)` path: `//abs`, `~/home`, `/relative-to-base`, or a
/// pattern relative to the working folder. kura applies relative patterns
/// at any depth everywhere (stricter than Claude Code, which applies them
/// under its working folder).
fn claude_pattern(inner: &str, base: &Path, home: Option<&Path>) -> Pattern {
    if inner.is_empty() || inner == "*" || inner == "**" {
        return Pattern::everything();
    }
    // A negation (`!`) carves an exception out of other rules; ignoring it
    // keeps those rules whole.
    if inner.starts_with('!') {
        return Pattern::everything();
    }
    if let Some(abs) = inner.strip_prefix("//") {
        return Pattern::parse(abs, false);
    }
    if inner == "~" || inner.starts_with("~/") {
        return match home {
            Some(home) => Pattern::under(home, &inner[1..]),
            None => Pattern::everything(),
        };
    }
    if inner.starts_with('~') {
        // `~user/...`: not documented.
        return Pattern::everything();
    }
    if let Some(rest) = inner.strip_prefix('/') {
        return Pattern::under(base, rest);
    }
    let rest = inner.trim_start_matches("./");
    if rest.split('/').any(|s| s == "..") {
        // Relative to the working folder, which kura takes to be `base`.
        return Pattern::under(base, rest);
    }
    Pattern::parse(rest, true)
}

/// The `permissions.deny` strings of a Claude Code settings file's text.
pub fn parse_claude_settings(text: &str) -> Result<Vec<String>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let Some(deny) = value.get("permissions").and_then(|p| p.get("deny")) else {
        return Ok(Vec::new());
    };
    let list = deny
        .as_array()
        .ok_or("permissions.deny is not a list")?
        .iter()
        .map(|v| v.as_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()
        .ok_or("permissions.deny has an entry that is not a string")?;
    Ok(list)
}

/// A place on an ssh host, from `host:/path`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RemoteRoot {
    host: String,
    path: PathBuf,
}

/// `host:/path` when `entry` is one: a `:` before the first `/`.
fn split_remote(entry: &str) -> Option<(&str, &str)> {
    let colon = entry.find(':')?;
    let slash = entry.find('/').unwrap_or(entry.len());
    (colon < slash && colon > 0).then(|| (&entry[..colon], &entry[colon + 1..]))
}

/// What is wrong with an `[ai] allow` entry, when its text alone tells
/// (`kura config check` reports it too): a `host:` path that is not
/// absolute, or a pattern.
pub fn allow_entry_error(entry: &str) -> Option<Tr> {
    let entry = entry.trim();
    if let Some((_, path)) = split_remote(entry) {
        return lexical(Path::new(path)).is_none().then_some(Tr::new(
            "not host:/absolute/path",
            "host:/絶対パス になっていない",
        ));
    }
    (entry.contains(['*', '?']) || entry.contains(UNKNOWN_SYNTAX))
        .then_some(Tr::new("patterns are not allowed", "パターンは使えない"))
}

/// `path` with `.` and `..` removed by their text (for ssh hosts, whose
/// paths kura cannot resolve). `None` if `..` would leave the root or the
/// path is not absolute.
fn lexical(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::from("/");
    for c in path.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::ParentDir if !out.pop() => return None,
            _ => {}
        }
    }
    Some(out)
}

/// Rules for entries written like `[ai] deny`: `~/x`, `/abs`, a pattern
/// at any depth, or `host:/path` for an ssh host (the second list, with
/// the host).
pub fn place_rules(
    entries: &[String],
    home: Option<&Path>,
    source: RuleSource,
) -> (Vec<Rule>, Vec<(String, Rule)>) {
    let (mut local, mut remote) = (Vec::new(), Vec::new());
    for entry in entries {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if let Some((host, path)) = split_remote(entry) {
            let rule = Rule::new(entry, source.clone(), Pattern::parse(path, false));
            remote.push((host.to_string(), rule));
            continue;
        }
        let pattern = if let Some(rest) = entry.strip_prefix("~/") {
            match home {
                Some(h) => Pattern::under(h, rest),
                None => Pattern::everything(),
            }
        } else if entry.starts_with('/') {
            Pattern::parse(entry, false)
        } else {
            Pattern::parse(entry.trim_start_matches("./"), true)
        };
        local.push(Rule::new(entry, source.clone(), pattern));
    }
    (local, remote)
}

/// What [`Policy::build`] reads.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub launch_dir: PathBuf,
    pub home: Option<PathBuf>,
    /// The git worktrees of the start folder.
    pub worktrees: Vec<PathBuf>,
    /// `[ai] allow`.
    pub allow: Vec<String>,
    /// `[ai] deny`.
    pub deny: Vec<String>,
    /// `[ai] claude_settings` (default true).
    pub claude_settings: bool,
    pub claude_files: Vec<ClaudeFile>,
    /// A mistake in the config file that may have dropped `[ai] deny`:
    /// every request from an AI is refused.
    pub config_unsure: Option<String>,
}

impl Sources {
    /// What the guard of kura started in `launch_dir` is built from: its
    /// worktrees, `[ai]` of `settings` and Claude Code's settings files
    /// (the user's under `home`).
    pub fn new(
        launch_dir: &Path,
        home: Option<PathBuf>,
        settings: &crate::config::Settings,
        config_unsure: Option<String>,
    ) -> Sources {
        Sources {
            launch_dir: launch_dir.to_path_buf(),
            worktrees: crate::worktrees::other_worktrees(launch_dir),
            allow: settings.list("ai", "allow"),
            deny: settings.list("ai", "deny"),
            claude_settings: settings.ai_claude_settings(),
            claude_files: claude_files(home.as_deref(), launch_dir),
            home,
            config_unsure,
        }
    }
}

/// Why a request from an AI was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not in an allowed folder.
    Outside,
    /// In a denied place.
    Denied(Rule),
    /// On an ssh host that `[ai] allow` does not name.
    Remote,
    /// The path cannot be checked (relative, or `..` after a missing
    /// folder).
    Unresolvable,
    /// The rules could not be read, so nothing from an AI is allowed.
    Broken(String),
    /// Not an operation AI may ask for (`kura msg do` / `run`).
    NotExposed,
}

impl Refusal {
    /// Why, without naming the place: English for the AI and the log,
    /// both languages for the screen.
    pub fn why(&self) -> Text {
        match self {
            Refusal::Outside => Tr::new(
                "the path is outside the folders AI may use (start folder, its worktrees, [ai] allow)",
                "AI が使えるフォルダ (起動したフォルダ・その worktree・[ai] allow) の外",
            )
            .into(),
            Refusal::Denied(rule) => {
                let Text { en, ja } = rule.source.describe();
                tt!("the path is denied by {en}", "{ja} で禁じられた場所")
            }
            Refusal::Remote => Tr::new(
                "ssh hosts are not allowed for AI ([ai] allow \"host:/path\")",
                "ssh の接続先は AI に許されていない ([ai] allow \"host:/path\")",
            )
            .into(),
            Refusal::Unresolvable => {
                Tr::new("the path cannot be checked", "パスを確かめられない").into()
            }
            Refusal::Broken(_) => Tr::new(
                "kura could not read its AI rules (see the start-up error)",
                "kura が AI の規則を読めなかった (起動時のエラーを見る)",
            )
            .into(),
            Refusal::NotExposed => Tr::new(
                "not an operation AI may use (see kura agent-guide)",
                "AI が使える操作ではない (kura agent-guide を見る)",
            )
            .into(),
        }
    }

    /// What the AI (`.en`) and the status line are told: why, without
    /// naming the place.
    pub fn message(&self, op: &str) -> Text {
        let Text { en, ja } = self.why();
        tt!(
            "AI guard refused {op}: {en}",
            "AI ガードが {op} を拒否: {ja}"
        )
    }

    /// One word for programs (the `reason` of a `kura msg` answer).
    pub fn reason(&self) -> &'static str {
        match self {
            Refusal::Outside | Refusal::Remote => "outside",
            Refusal::Denied(_) => "denied",
            Refusal::Unresolvable => "unresolvable",
            Refusal::Broken(_) => "broken",
            Refusal::NotExposed => "not_exposed",
        }
    }

    /// The [`Refusal::reason`] for a row of the approval screen, in both
    /// languages.
    pub fn label(&self) -> Tr {
        match self {
            Refusal::Outside | Refusal::Remote => Tr::new("outside", "範囲外"),
            Refusal::Denied(_) => Tr::new("denied", "禁止の場所"),
            Refusal::Unresolvable => Tr::new("unresolvable", "確かめられない"),
            Refusal::Broken(_) => Tr::new("broken", "規則が読めない"),
            Refusal::NotExposed => Tr::new("not_exposed", "AI が使えない操作"),
        }
    }

    /// For the log: with the rule that matched.
    pub fn detail(&self) -> String {
        match self {
            Refusal::Denied(rule) => {
                format!("denied by {}: {}", rule.source.describe().en, rule.text)
            }
            Refusal::Broken(why) => format!("rules unreadable: {why}"),
            other => other.why().en,
        }
    }
}

/// A path as given (the parent resolved, the last name kept) and as its
/// real target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub apparent: PathBuf,
    pub real: PathBuf,
}

/// The real path of `path`, which need not exist: its nearest existing
/// ancestor resolved, the rest appended. `..` in the missing rest cannot
/// be resolved and is an error.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(p) => return Ok(p),
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            // e.g. a component is not a folder: resolve what exists.
            if path.symlink_metadata().is_ok() {
                return Err(e);
            }
        }
        Err(_) => {}
    }
    let mut missing = Vec::new();
    let mut cur = path;
    loop {
        let name = cur.file_name();
        let parent = cur.parent();
        match (parent, name) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                cur = parent;
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad path")),
        }
        if cur.symlink_metadata().is_ok() {
            break;
        }
    }
    if path
        .components()
        .rev()
        .take(missing.len() + 1)
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "`..` after a missing folder",
        ));
    }
    let mut real = cur.canonicalize()?;
    for name in missing.into_iter().rev() {
        real.push(name);
    }
    Ok(real)
}

/// [`Resolved`] for an absolute `path`.
#[expect(
    clippy::map_err_ignore,
    reason = "a path that cannot be resolved is refused the same way, whatever failed"
)]
pub fn resolve(path: &Path) -> Result<Resolved, Refusal> {
    if !path.is_absolute() {
        return Err(Refusal::Unresolvable);
    }
    let real = real_path(path).map_err(|_| Refusal::Unresolvable)?;
    let apparent = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => real_path(parent)
            .map_err(|_| Refusal::Unresolvable)?
            .join(name),
        // `/`, or a path ending in `..`.
        _ => real.clone(),
    };
    Ok(Resolved { apparent, real })
}

/// What an AI may touch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// Real paths of the allowed folders.
    allow: Vec<PathBuf>,
    allow_remote: Vec<RemoteRoot>,
    deny: Vec<Rule>,
    /// `[ai] deny` rules for ssh hosts.
    deny_remote: Vec<(String, Rule)>,
    /// Set when a rule source could not be read: everything is refused.
    broken: Option<String>,
}

impl Policy {
    /// Only `dir` allowed and nothing denied (tests, and before the
    /// config is read).
    pub fn only(dir: &Path) -> Policy {
        Policy {
            allow: vec![real_path(dir).unwrap_or_else(|_| dir.to_path_buf())],
            ..Policy::default()
        }
    }

    /// Build the policy. The mistakes (unreadable files, bad entries) are
    /// returned for the status line; a Claude Code settings file that
    /// cannot be read refuses every request from an AI.
    pub fn build(src: &Sources) -> (Policy, Vec<Text>) {
        let mut errors = Vec::new();
        let mut policy = Policy::default();
        if let Some(why) = &src.config_unsure {
            errors.push(
                Tr::new(
                    "AI guard: [ai] deny may be missing (config mistake); AI requests are refused",
                    "AI ガード: 設定の誤りで [ai] deny が抜けたかもしれない。AI からの依頼はすべて拒否する",
                )
                .into(),
            );
            policy.broken = Some(format!("config file: {why}"));
        }
        let home = src.home.as_deref();
        let mut push_allow = |p: &Path| {
            let real = real_path(p).unwrap_or_else(|_| p.to_path_buf());
            if !policy.allow.contains(&real) {
                policy.allow.push(real);
            }
        };
        push_allow(&src.launch_dir);
        for w in &src.worktrees {
            push_allow(w);
        }
        for entry in &src.allow {
            let entry = entry.trim();
            if let Some(why) = allow_entry_error(entry) {
                let Tr { en, ja } = why;
                errors.push(tt!(
                    "[ai] allow: {en}: {entry}",
                    "[ai] allow: {ja}: {entry}"
                ));
                continue;
            }
            if let Some((host, path)) = split_remote(entry) {
                if let Some(path) = lexical(Path::new(path)) {
                    policy.allow_remote.push(RemoteRoot {
                        host: host.to_string(),
                        path,
                    });
                }
                continue;
            }
            let path = match entry.strip_prefix("~/").map(|r| (r, home)) {
                Some((rest, Some(home))) => home.join(rest),
                Some((_, None)) => {
                    errors.push(tt!(
                        "[ai] allow: no home folder for {entry}",
                        "[ai] allow: {entry} のホームフォルダがない"
                    ));
                    continue;
                }
                None if entry == "~" => match home {
                    Some(h) => h.to_path_buf(),
                    None => continue,
                },
                None => src.launch_dir.join(entry),
            };
            match lexical(&path) {
                Some(p) => push_allow(&p),
                None => errors.push(tt!(
                    "[ai] allow: bad path: {entry}",
                    "[ai] allow: 正しくないパス: {entry}"
                )),
            }
        }
        let (deny, deny_remote) = place_rules(&src.deny, home, RuleSource::Config);
        policy.deny.extend(deny);
        policy.deny_remote.extend(deny_remote);
        if src.claude_settings {
            for file in &src.claude_files {
                let text = match std::fs::read_to_string(&file.path) {
                    Ok(t) => t,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => {
                        let why = format!("{}: {e}", file.label);
                        errors.push(tt!(
                            "AI guard: cannot read {why}; AI requests are refused",
                            "AI ガード: {why} を読めない。AI からの依頼はすべて拒否する"
                        ));
                        policy.broken = Some(why);
                        continue;
                    }
                };
                match parse_claude_settings(&text) {
                    Ok(deny) => {
                        for (text, pattern) in claude_read_patterns(&deny, &file.base, home) {
                            let source = RuleSource::Claude(file.label.clone());
                            policy.deny.push(Rule::new(text, source, pattern));
                        }
                    }
                    Err(e) => {
                        let why = format!("{}: {e}", file.label);
                        errors.push(tt!(
                            "AI guard: cannot read {why}; AI requests are refused",
                            "AI ガード: {why} を読めない。AI からの依頼はすべて拒否する"
                        ));
                        policy.broken = Some(why);
                    }
                }
            }
        }
        (policy, errors)
    }

    /// The deny rule `path` (absolute, local) falls under, as given or as
    /// its real target.
    pub fn denied(&self, path: &Path) -> Option<&Rule> {
        let resolved = resolve(path).unwrap_or(Resolved {
            apparent: path.to_path_buf(),
            real: path.to_path_buf(),
        });
        self.denied_resolved(&resolved)
    }

    fn denied_resolved(&self, r: &Resolved) -> Option<&Rule> {
        self.deny
            .iter()
            .find(|rule| rule.matches(&r.apparent) || rule.matches(&r.real))
    }

    /// The deny rule an entry inside the folder `dir` (or `dir` itself)
    /// falls under. Links are not followed; a folder of more than
    /// [`WALK_LIMIT`] entries counts as having one (`Err`).
    pub fn denied_inside(&self, dir: &Path) -> Result<Option<&Rule>, ()> {
        if let Some(rule) = self.denied(dir) {
            return Ok(Some(rule));
        }
        if self.deny.is_empty() || !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Ok(None);
        }
        let mut stack = vec![dir.to_path_buf()];
        let mut seen = 0;
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for entry in entries.flatten() {
                seen += 1;
                if seen > WALK_LIMIT {
                    return Err(());
                }
                let path = entry.path();
                if let Some(rule) = self.deny.iter().find(|r| r.matches(&path)) {
                    return Ok(Some(rule));
                }
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(path);
                } else if entry.file_type().is_ok_and(|t| t.is_symlink()) {
                    if let Some(rule) = self.denied(&path) {
                        return Ok(Some(rule));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Whether `path` (absolute, local) lies in an allowed folder, as given
    /// and as its real target.
    pub fn allowed(&self, path: &Path) -> bool {
        resolve(path).is_ok_and(|r| self.allowed_resolved(&r))
    }

    fn allowed_resolved(&self, r: &Resolved) -> bool {
        let inside = |p: &Path| self.allow.iter().any(|root| p.starts_with(root));
        inside(&r.apparent) && inside(&r.real)
    }

    /// Whether `path` on `host` lies in an allowed folder there.
    pub fn allowed_remote(&self, host: &str, path: &Path) -> bool {
        lexical(path).is_some_and(|p| {
            self.allow_remote
                .iter()
                .any(|r| r.host == host && p.starts_with(&r.path))
        })
    }

    /// Check a local path an AI wants to use. On success, the path to use:
    /// the one as given (parent resolved) — so that a link is shown as
    /// itself — after checking its target too.
    pub fn check_local(&self, path: &Path) -> Result<Resolved, Refusal> {
        if let Some(why) = &self.broken {
            return Err(Refusal::Broken(why.clone()));
        }
        let r = resolve(path)?;
        if !self.allowed_resolved(&r) {
            return Err(Refusal::Outside);
        }
        if let Some(rule) = self.denied_resolved(&r) {
            return Err(Refusal::Denied(rule.clone()));
        }
        Ok(r)
    }

    /// Check a path on an ssh host an AI wants to use: only places named
    /// in `[ai] allow` as `host:/path`.
    pub fn check_remote(&self, host: &str, path: &Path) -> Result<PathBuf, Refusal> {
        if let Some(why) = &self.broken {
            return Err(Refusal::Broken(why.clone()));
        }
        let p = lexical(path).ok_or(Refusal::Unresolvable)?;
        if !self.allowed_remote(host, &p) {
            return Err(Refusal::Remote);
        }
        if let Some((_, rule)) = self
            .deny_remote
            .iter()
            .find(|(h, rule)| h == host && rule.matches(&p))
        {
            return Err(Refusal::Denied(rule.clone()));
        }
        Ok(p)
    }

    /// Check a place an AI wants to use.
    pub fn check(&self, place: &crate::vfs::Location) -> Result<PathBuf, Refusal> {
        match place {
            crate::vfs::Location::Local(p) => self.check_local(p).map(|r| r.apparent),
            crate::vfs::Location::Remote { host, path } => self.check_remote(host, path),
            // Judged by the archive it is in.
            crate::vfs::Location::Archive { outer, path } => {
                self.check(outer).map(|_| path.clone())
            }
        }
    }

    /// Whether `place` lies in an allowed folder (for the warning on
    /// copies into the agent's working places).
    pub fn allows(&self, place: &crate::vfs::Location) -> bool {
        match place {
            crate::vfs::Location::Local(p) => self.allowed(p),
            crate::vfs::Location::Remote { host, path } => self.allowed_remote(host, path),
            crate::vfs::Location::Archive { outer, .. } => self.allows(outer),
        }
    }
}

impl Policy {
    /// Whether a rule source could not be read (see [`Refusal::Broken`]).
    pub fn is_broken(&self) -> bool {
        self.broken.is_some()
    }

    /// The `[ai] deny` rule `path` on `host` falls under (`..` removed by
    /// its text; a path that cannot be read that way counts as denied).
    pub fn denied_remote(&self, host: &str, path: &Path) -> bool {
        match lexical(path) {
            Some(p) => self
                .deny_remote
                .iter()
                .any(|(h, rule)| h == host && rule.matches(&p)),
            None => true,
        }
    }
}

/// Places kura never writes in the log of what the user did, besides
/// `[ai] deny`, Claude Code's `Read(...)` rules and `[log] private`:
/// where keys and credentials usually live (under the home folder).
pub const DEFAULT_PRIVATE: &[&str] = &[
    "~/.ssh",
    "~/.gnupg",
    "~/.aws",
    "~/.azure",
    "~/.kube",
    "~/.docker",
    "~/.netrc",
    "~/.password-store",
    "~/.config/gh",
    "~/.config/gcloud",
    "~/.local/share/keyrings",
    "~/Library/Keychains",
];

/// The Claude Code settings files of the projects `path` (absolute) lies
/// in: `.claude/settings.json` and `.claude/settings.local.json` of it
/// and each folder above it, nearest first, with that folder as their base.
pub fn project_claude_files(path: &Path) -> Vec<ClaudeFile> {
    let mut files = Vec::new();
    for dir in path.ancestors() {
        for name in ["settings.json", "settings.local.json"] {
            let file = dir.join(".claude").join(name);
            if file.symlink_metadata().is_ok() {
                files.push(ClaudeFile {
                    label: file.display().to_string(),
                    path: file,
                    base: dir.to_path_buf(),
                });
            }
        }
    }
    files
}

/// What must never be written in the log of what the user did
/// ([`crate::human_log`]): the places denied to AI (`[ai] deny`, Claude
/// Code's `Read(...)` rules of the user's settings and of the project
/// each path lies in), `[log] private` and [`DEFAULT_PRIVATE`].
///
/// Like the guard, a path is checked as given and as its real target. A
/// settings file that cannot be read makes the folder it belongs to
/// private, and a policy whose rules could not be read makes everything
/// private: on doubt, nothing is written.
#[derive(Clone, Debug, Default)]
pub struct Sensitive {
    policy: Policy,
    private: Vec<Rule>,
    private_remote: Vec<(String, Rule)>,
    home: Option<PathBuf>,
    /// Read the projects' Claude Code settings (`[ai] claude_settings`).
    claude_settings: bool,
}

impl Sensitive {
    /// `policy` (the guard's) and `private` (`[log] private`, written like
    /// `[ai] deny`), with [`DEFAULT_PRIVATE`] under `home`.
    pub fn new(
        policy: &Policy,
        private: &[String],
        home: Option<&Path>,
        claude_settings: bool,
    ) -> Sensitive {
        let mut entries: Vec<String> = DEFAULT_PRIVATE
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        if home.is_none() {
            // `~/x` without a home folder would cover everything.
            entries.clear();
        }
        entries.extend(private.iter().cloned());
        let (private, private_remote) = place_rules(&entries, home, RuleSource::Private);
        Sensitive {
            policy: policy.clone(),
            private,
            private_remote,
            home: home.map(Path::to_path_buf),
            claude_settings,
        }
    }

    /// Whether the rules could not be read (then every place is private).
    pub fn is_broken(&self) -> bool {
        self.policy.is_broken()
    }

    /// Whether `place` must be kept out of the log.
    pub fn is_private(&self, place: &crate::vfs::Location) -> bool {
        match place {
            crate::vfs::Location::Local(p) => self.is_private_local(p),
            crate::vfs::Location::Remote { host, path } => self.is_private_remote(host, path),
            crate::vfs::Location::Archive { outer, .. } => self.is_private(outer),
        }
    }

    /// Whether `path` (absolute, local) must be kept out of the log.
    pub fn is_private_local(&self, path: &Path) -> bool {
        if self.policy.is_broken() {
            return true;
        }
        let Ok(r) = resolve(path) else {
            return true;
        };
        if self.policy.denied_resolved(&r).is_some() {
            return true;
        }
        let hit = |p: &Path| self.private.iter().any(|rule| rule.matches(p));
        if hit(&r.apparent) || hit(&r.real) {
            return true;
        }
        if !self.claude_settings {
            return false;
        }
        let mut seen = Vec::new();
        for p in [&r.apparent, &r.real, &path.to_path_buf()] {
            for file in project_claude_files(p) {
                if seen.contains(&file.path) {
                    continue;
                }
                seen.push(file.path.clone());
                let Ok(deny) = std::fs::read_to_string(&file.path)
                    .map_err(|e| e.to_string())
                    .and_then(|t| parse_claude_settings(&t))
                else {
                    return true;
                };
                let rules = claude_read_patterns(&deny, &file.base, self.home.as_deref());
                if rules
                    .iter()
                    .any(|(_, pat)| pat.matches(&r.apparent) || pat.matches(&r.real))
                {
                    return true;
                }
            }
        }
        false
    }

    /// Whether `path` on `host` must be kept out of the log: the `[ai]
    /// deny` and `[log] private` rules written as `host:/path`.
    pub fn is_private_remote(&self, host: &str, path: &Path) -> bool {
        if self.policy.is_broken() || self.policy.denied_remote(host, path) {
            return true;
        }
        let Some(p) = lexical(path) else {
            return true;
        };
        self.private_remote
            .iter()
            .any(|(h, rule)| h == host && rule.matches(&p))
    }
}

/// `$XDG_STATE_HOME/kura/ai-actions.log`, else
/// `~/.local/state/kura/ai-actions.log`. Empty values count as unset.
pub fn log_path(
    xdg_state_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    state_file(xdg_state_home, home, "ai-actions.log")
}

/// `$XDG_STATE_HOME/kura/<name>`, else `~/.local/state/kura/<name>`.
/// Empty values count as unset.
pub fn state_file(
    xdg_state_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
    name: &str,
) -> Option<PathBuf> {
    let set = |v: Option<&std::ffi::OsStr>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = set(xdg_state_home).or_else(|| set(home).map(|h| h.join(".local/state")))?;
    Some(base.join("kura").join(name))
}

/// The log path for this environment.
pub fn log_path_from_env() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    log_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
    )
}

/// `2026-11-30T12:34:56Z` for `secs` since the epoch.
#[expect(clippy::cast_possible_wrap, reason = "u64::MAX / 86_400 fits in i64")]
pub fn utc_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// `2026-11-30T12:34:56.789Z` for `ms` milliseconds since the epoch
/// (always this long, so that the text sorts like the time).
pub fn utc_timestamp_ms(ms: u64) -> String {
    let secs = utc_timestamp(ms / 1000);
    format!("{}.{:03}Z", secs.trim_end_matches('Z'), ms % 1000)
}

/// One line of the AI log (JSON, so that any path fits on one line).
pub fn log_line(time: &str, op: &str, path: &str, result: &Result<(), Refusal>) -> String {
    let (outcome, reason) = match result {
        Ok(()) => ("allowed", String::new()),
        Err(r) => ("refused", r.detail()),
    };
    let mut line = serde_json::json!({
        "time": time,
        "origin": "agent",
        "op": op,
        "path": path,
        "result": outcome,
        "reason": reason,
    })
    .to_string();
    line.push('\n');
    line
}

/// Append `line` to the log at `path` (created private, with its folder).
pub fn append_log(path: &Path, line: &str) -> io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(dir) = path.parent() {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        b.mode(0o700);
        b.create(dir)?;
    }
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    o.mode(0o600);
    o.open(path)?.write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn pat(s: &str) -> Pattern {
        Pattern::parse(s, !s.starts_with('/'))
    }

    #[test]
    fn globs_match_names_and_folders() {
        assert!(glob_match("*.env", "a.env"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "aXXbYc"));
        // Anchored patterns cover the folder and what is inside.
        let p = pat("/p/secrets/**");
        assert!(p.matches(Path::new("/p/secrets")));
        assert!(p.matches(Path::new("/p/secrets/a/b")));
        assert!(!p.matches(Path::new("/p/secretsX")));
        assert!(!p.matches(Path::new("/p")));
        // Relative ones at any depth.
        let p = pat(".env");
        assert!(p.matches(Path::new("/a/.env")));
        assert!(p.matches(Path::new("/a/b/.env/x")));
        assert!(!p.matches(Path::new("/a/.envrc")));
        let p = pat("secrets/**");
        assert!(p.matches(Path::new("/x/y/secrets/k")));
        let p = pat("/p/**/id_*");
        assert!(p.matches(Path::new("/p/a/b/id_rsa")));
        assert!(p.matches(Path::new("/p/id_rsa")));
        assert!(!p.matches(Path::new("/q/id_rsa")));
    }

    #[test]
    fn unknown_syntax_covers_the_folder_before_it() {
        let p = pat("/p/src/[ab]*.rs");
        assert!(p.matches(Path::new("/p/src/zzz")));
        assert!(!p.matches(Path::new("/p/other")));
        let p = pat("/p/{a,b}/x");
        assert!(p.matches(Path::new("/p/c")));
        // A relative one with nothing before it: everything.
        assert!(pat("[ab].env").matches(Path::new("/anything")));
        // `..` removes the name before it.
        assert_eq!(pat("/p/a/../b"), pat("/p/b"));
    }

    fn claude(rule: &str, base: &str) -> Pattern {
        let deny = vec![rule.to_string()];
        let mut v = claude_read_patterns(&deny, Path::new(base), Some(Path::new("/home/u")));
        assert_eq!(v.len(), 1, "{rule}");
        v.remove(0).1
    }

    #[test]
    fn claude_code_read_rule_forms() {
        // `//` is absolute.
        let p = claude("Read(//etc/secret/**)", "/proj");
        assert!(p.matches(Path::new("/etc/secret/a")));
        // `~/` is the home folder.
        let p = claude("Read(~/.ssh/**)", "/proj");
        assert!(p.matches(Path::new("/home/u/.ssh/id_rsa")));
        assert!(!p.matches(Path::new("/proj/.ssh/id_rsa")));
        // One `/` is relative to the settings file's base.
        let p = claude("Read(/secrets/**)", "/home/u/.claude");
        assert!(p.matches(Path::new("/home/u/.claude/secrets/x")));
        assert!(!p.matches(Path::new("/secrets/x")));
        let p = claude("Read(/secrets/**)", "/proj");
        assert!(p.matches(Path::new("/proj/secrets/x")));
        // `./x` and `x` at any depth.
        let p = claude("Read(./.env)", "/proj");
        assert!(p.matches(Path::new("/proj/.env")));
        assert!(p.matches(Path::new("/proj/sub/.env")));
        let p = claude("Read(*.pem)", "/proj");
        assert!(p.matches(Path::new("/proj/a/k.pem")));
        // `../x` from the working folder.
        let p = claude("Read(../shared/**)", "/proj/app");
        assert!(p.matches(Path::new("/proj/shared/x")));
        // Everything.
        for all in [
            "Read",
            "Read()",
            "Read(*)",
            "Read(**)",
            "Read(!x)",
            "Read(~bob/x)",
        ] {
            assert!(
                claude(all, "/proj").matches(Path::new("/any/where")),
                "{all}"
            );
        }
        // Not about reading.
        let deny = vec!["Edit(./x)".into(), "Bash(rm:*)".into(), "Reader(x)".into()];
        assert!(claude_read_patterns(&deny, Path::new("/p"), None).is_empty());
    }

    #[test]
    fn claude_settings_parse() {
        let text = r#"{"permissions":{"deny":["Read(./.env)","Bash(curl:*)"]}}"#;
        assert_eq!(
            parse_claude_settings(text),
            Ok(vec!["Read(./.env)".into(), "Bash(curl:*)".into()])
        );
        assert_eq!(parse_claude_settings("{}"), Ok(vec![]));
        assert!(parse_claude_settings("{").is_err());
        assert!(parse_claude_settings(r#"{"permissions":{"deny":"x"}}"#).is_err());
        assert!(parse_claude_settings(r#"{"permissions":{"deny":[1]}}"#).is_err());
    }

    /// A project, its outside, a fake home with Claude Code settings.
    struct World {
        _tmp: tempfile::TempDir,
        proj: PathBuf,
        outside: PathBuf,
        home: PathBuf,
    }

    fn world() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (proj, outside, home) = (root.join("proj"), root.join("out"), root.join("home"));
        for d in [
            &proj,
            &outside,
            &home.join(".claude"),
            &proj.join(".claude"),
        ] {
            fs::create_dir_all(d).unwrap();
        }
        fs::create_dir_all(proj.join("secrets")).unwrap();
        fs::write(proj.join("secrets/key"), "k").unwrap();
        fs::write(proj.join(".env"), "x").unwrap();
        fs::write(proj.join("a.txt"), "a").unwrap();
        fs::write(outside.join("o.txt"), "o").unwrap();
        fs::write(
            home.join(".claude/settings.json"),
            r#"{"permissions":{"deny":["Read(.env)"]}}"#,
        )
        .unwrap();
        fs::write(
            proj.join(".claude/settings.json"),
            r#"{"permissions":{"deny":["Read(./secrets/**)"]}}"#,
        )
        .unwrap();
        World {
            _tmp: tmp,
            proj,
            outside,
            home,
        }
    }

    fn sources(w: &World) -> Sources {
        Sources {
            launch_dir: w.proj.clone(),
            home: Some(w.home.clone()),
            claude_settings: true,
            claude_files: claude_files(Some(&w.home), &w.proj),
            ..Sources::default()
        }
    }

    fn denied_by_claude(r: Result<Resolved, Refusal>) -> bool {
        matches!(
            r,
            Err(Refusal::Denied(Rule {
                source: RuleSource::Claude(_),
                ..
            }))
        )
    }

    #[test]
    fn agents_stay_in_the_allowed_folders_and_out_of_denied_places() {
        let w = world();
        let (policy, errors) = Policy::build(&sources(&w));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(policy.check_local(&w.proj.join("a.txt")).is_ok());
        assert!(policy.check_local(&w.proj).is_ok());
        assert_eq!(
            policy.check_local(&w.outside.join("o.txt")),
            Err(Refusal::Outside)
        );
        assert!(denied_by_claude(policy.check_local(&w.proj.join(".env"))));
        assert!(denied_by_claude(
            policy.check_local(&w.proj.join("secrets"))
        ));
        assert!(denied_by_claude(
            policy.check_local(&w.proj.join("secrets/key"))
        ));
        // Not readable without Claude Code's settings.
        let mut src = sources(&w);
        src.claude_settings = false;
        let (policy, _) = Policy::build(&src);
        assert!(policy.check_local(&w.proj.join(".env")).is_ok());
    }

    #[test]
    fn dot_dot_and_symlinks_do_not_get_out() {
        let w = world();
        let (policy, _) = Policy::build(&sources(&w));
        // `..` out of the project.
        let p = w.proj.join("../out/o.txt");
        assert_eq!(policy.check_local(&p), Err(Refusal::Outside));
        let p = w.proj.join("secrets/../.env");
        assert!(denied_by_claude(policy.check_local(&p)));
        // A link in the project to the outside.
        symlink(&w.outside, w.proj.join("door")).unwrap();
        assert_eq!(
            policy.check_local(&w.proj.join("door")),
            Err(Refusal::Outside)
        );
        assert_eq!(
            policy.check_local(&w.proj.join("door/o.txt")),
            Err(Refusal::Outside)
        );
        // A harmless name linking to a denied file.
        symlink(w.proj.join("secrets/key"), w.proj.join("readme")).unwrap();
        assert!(denied_by_claude(policy.check_local(&w.proj.join("readme"))));
        // A link outside pointing in is outside as given.
        symlink(w.proj.join("a.txt"), w.outside.join("in")).unwrap();
        assert_eq!(
            policy.check_local(&w.outside.join("in")),
            Err(Refusal::Outside)
        );
        // Relative paths are not checked.
        assert_eq!(
            policy.check_local(Path::new("proj/a.txt")),
            Err(Refusal::Unresolvable)
        );
    }

    #[test]
    fn missing_destinations_are_checked_through_their_parent() {
        let w = world();
        let (policy, _) = Policy::build(&sources(&w));
        assert!(policy.check_local(&w.proj.join("new/dir/f.txt")).is_ok());
        assert!(denied_by_claude(
            policy.check_local(&w.proj.join("secrets/new.txt"))
        ));
        symlink(&w.outside, w.proj.join("door")).unwrap();
        assert_eq!(
            policy.check_local(&w.proj.join("door/new.txt")),
            Err(Refusal::Outside)
        );
        // `..` after a missing folder cannot be resolved.
        assert_eq!(
            policy.check_local(&w.proj.join("missing/../../out/x")),
            Err(Refusal::Unresolvable)
        );
    }

    #[test]
    fn config_allow_and_deny() {
        let w = world();
        let mut src = sources(&w);
        src.allow = vec![w.outside.to_string_lossy().into(), "~/docs".into()];
        src.deny = vec![
            "*.key".into(),
            "/nowhere/**".into(),
            "~/docs/private".into(),
        ];
        fs::create_dir_all(w.home.join("docs/private")).unwrap();
        let (policy, errors) = Policy::build(&src);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(policy.check_local(&w.outside.join("o.txt")).is_ok());
        assert!(policy.check_local(&w.home.join("docs")).is_ok());
        let r = policy.check_local(&w.home.join("docs/private/x"));
        assert!(matches!(
            r,
            Err(Refusal::Denied(Rule {
                source: RuleSource::Config,
                ..
            }))
        ));
        fs::write(w.outside.join("a.key"), "").unwrap();
        assert!(policy.check_local(&w.outside.join("a.key")).is_err());
        // Patterns cannot widen the allowed folders.
        src.allow = vec!["/tmp/*".into()];
        assert_eq!(Policy::build(&src).1.len(), 1);
    }

    #[test]
    fn a_broken_claude_settings_file_refuses_everything() {
        let w = world();
        fs::write(w.proj.join(".claude/settings.local.json"), "{oops").unwrap();
        let (policy, errors) = Policy::build(&sources(&w));
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].en.contains(".claude/settings.local.json"),
            "{errors:?}"
        );
        assert!(matches!(
            policy.check_local(&w.proj.join("a.txt")),
            Err(Refusal::Broken(_))
        ));
    }

    #[test]
    fn a_config_mistake_that_may_drop_deny_refuses_everything() {
        let w = world();
        let mut src = sources(&w);
        src.config_unsure = Some("line 2: ai.deny: must be a list of strings".into());
        let (policy, errors) = Policy::build(&src);
        assert_eq!(errors.len(), 1);
        assert!(matches!(
            policy.check_local(&w.proj.join("a.txt")),
            Err(Refusal::Broken(_))
        ));
    }

    #[test]
    fn ssh_hosts_need_an_allow_entry() {
        let w = world();
        let mut src = sources(&w);
        let (policy, _) = Policy::build(&src);
        assert_eq!(
            policy.check_remote("srv", Path::new("/home/u")),
            Err(Refusal::Remote)
        );
        src.allow = vec!["srv:/srv/app".into()];
        src.deny = vec!["srv:/srv/app/secret".into()];
        let (policy, errors) = Policy::build(&src);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            policy.check_remote("srv", Path::new("/srv/app/x")),
            Ok(PathBuf::from("/srv/app/x"))
        );
        assert_eq!(
            policy.check_remote("srv", Path::new("/srv/app/../etc")),
            Err(Refusal::Remote)
        );
        assert_eq!(
            policy.check_remote("other", Path::new("/srv/app/x")),
            Err(Refusal::Remote)
        );
        assert!(matches!(
            policy.check_remote("srv", Path::new("/srv/app/secret/k")),
            Err(Refusal::Denied(_))
        ));
        assert!(policy.allows(&crate::vfs::Location::Remote {
            host: "srv".into(),
            path: "/srv/app".into()
        }));
        // A local path with a colon is not a host.
        assert_eq!(split_remote("/a:b"), None);
        assert_eq!(split_remote("h:/a"), Some(("h", "/a")));
    }

    #[test]
    fn worktrees_are_allowed() {
        let w = world();
        let mut src = sources(&w);
        src.worktrees = vec![w.outside.clone()];
        let (policy, _) = Policy::build(&src);
        assert!(policy.check_local(&w.outside.join("o.txt")).is_ok());
    }

    #[test]
    fn denied_inside_finds_denied_entries_in_a_folder() {
        let w = world();
        let (policy, _) = Policy::build(&sources(&w));
        assert!(matches!(policy.denied_inside(&w.proj), Ok(Some(_))));
        assert!(matches!(policy.denied_inside(&w.outside), Ok(None)));
        assert!(policy.denied(&w.proj.join("a.txt")).is_none());
        assert!(policy.denied(&w.proj.join(".env")).is_some());
    }

    #[test]
    fn refusals_do_not_name_the_place() {
        let w = world();
        let (policy, _) = Policy::build(&sources(&w));
        let r = policy.check_local(&w.proj.join("secrets/key")).unwrap_err();
        let msg = r.message("reveal");
        for text in [&msg.en, &msg.ja] {
            assert!(!text.contains("secrets"), "{text}");
        }
        assert!(msg.en.starts_with("AI guard refused reveal:"), "{msg:?}");
        assert!(msg.ja.starts_with("AI ガードが reveal を拒否:"), "{msg:?}");
        assert!(r.detail().contains("Read(./secrets/**)"), "{}", r.detail());
        assert!(r.detail().is_ascii(), "{}", r.detail());
        let outside = Refusal::Outside.message("cd");
        assert!(!outside.en.contains(w.proj.to_str().unwrap()));
        assert!(!outside.ja.contains(w.proj.to_str().unwrap()));
    }

    #[test]
    fn mistakes_in_the_rules_are_told_in_both_languages() {
        let src = Sources {
            launch_dir: PathBuf::from("/p"),
            allow: vec!["src/*".into()],
            config_unsure: Some("line 1: x".into()),
            ..Default::default()
        };
        let (_, errors) = Policy::build(&src);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0]
            .en
            .starts_with("AI guard: [ai] deny may be missing"));
        assert!(errors[0].ja.starts_with("AI ガード: 設定の誤りで"));
        assert_eq!(errors[1].en, "[ai] allow: patterns are not allowed: src/*");
        assert_eq!(errors[1].ja, "[ai] allow: パターンは使えない: src/*");
        // The log keeps the English.
        let line = log_line("T", "cd", "/p", &Err(Refusal::Broken("x".into())));
        assert!(line.is_ascii(), "{line}");
    }

    #[test]
    fn the_log_has_one_json_line_per_request() {
        assert_eq!(utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_timestamp(1_796_036_096), "2026-11-30T10:54:56Z");
        assert_eq!(utc_timestamp(951_782_400), "2000-02-29T00:00:00Z");
        let line = log_line("T", "cd", "/a\nb", &Err(Refusal::Outside));
        assert_eq!(line.matches('\n').count(), 1);
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["result"], "refused");
        assert_eq!(v["path"], "/a\nb");
        assert_eq!(v["op"], "cd");
        let line = log_line("T", "reveal", "/a", &Ok(()));
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["result"], "allowed");

        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("state/kura/ai-actions.log");
        append_log(&log, "one\n").unwrap();
        append_log(&log, "two\n").unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "one\ntwo\n");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(log.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(
            log_path(Some("/s".as_ref()), Some("/h".as_ref())),
            Some(PathBuf::from("/s/kura/ai-actions.log"))
        );
        assert_eq!(
            log_path(Some("".as_ref()), Some("/h".as_ref())),
            Some(PathBuf::from("/h/.local/state/kura/ai-actions.log"))
        );
        assert_eq!(log_path(None, None), None);
    }
}
