//! The language of the screen texts: English or Japanese.
//!
//! Every text shown on the screen is a [`Tr`] (both languages side by
//! side, so that one cannot be left out without a compile error) or one of
//! the functions here that put values into a text. [`Tr::get`] and
//! [`is_ja`] pick the language chosen at startup ([`init`], from
//! `KURA_LANG`, `[general] lang` and the locale; see [`resolve`]).
//!
//! Not translated: key names, file names and paths, errors from the OS and
//! other programs, action and setting names, and everything a program
//! reads (`kura msg` replies, `kura config check`, the agent guide, what
//! is sent to herdr). The red pen's request to an agent is the exception:
//! it is written in the language of the screen ([`crate::annotate`]).

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};

/// A language of the screen texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Ja,
}

/// A screen text in English and in Japanese.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tr {
    pub en: &'static str,
    pub ja: &'static str,
}

impl Tr {
    pub const fn new(en: &'static str, ja: &'static str) -> Tr {
        Tr { en, ja }
    }

    /// The text in the language in use.
    pub fn get(self) -> &'static str {
        match lang() {
            Lang::En => self.en,
            Lang::Ja => self.ja,
        }
    }
}

/// A text made at run time in both languages: a status line message,
/// whose English is also what `kura msg` answers an AI with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text {
    pub en: String,
    pub ja: String,
}

impl Text {
    /// The text in the language in use.
    pub fn get(&self) -> &str {
        match lang() {
            Lang::En => &self.en,
            Lang::Ja => &self.ja,
        }
    }
}

/// Text that is the same in both languages (an OS error, a name).
impl Text {
    /// `texts` one after another with `sep` between, in each language.
    pub fn join(texts: &[Text], sep: &str) -> Text {
        let en: Vec<&str> = texts.iter().map(|t| t.en.as_str()).collect();
        let ja: Vec<&str> = texts.iter().map(|t| t.ja.as_str()).collect();
        Text {
            en: en.join(sep),
            ja: ja.join(sep),
        }
    }
}

impl From<String> for Text {
    fn from(s: String) -> Text {
        Text {
            ja: s.clone(),
            en: s,
        }
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Text {
        Text::from(s.to_string())
    }
}

impl From<&String> for Text {
    fn from(s: &String) -> Text {
        Text::from(s.clone())
    }
}

impl From<Tr> for Text {
    fn from(t: Tr) -> Text {
        Text {
            en: t.en.to_string(),
            ja: t.ja.to_string(),
        }
    }
}

/// A [`Text`] from two format strings: `tt!("{n} copied", "{n} 件コピー")`.
/// The arguments are evaluated once for each language.
macro_rules! tt {
    ($en:literal, $ja:literal $(, $arg:expr)* $(,)?) => {
        $crate::i18n::Text {
            en: format!($en $(, $arg)*),
            ja: format!($ja $(, $arg)*),
        }
    };
}
pub(crate) use tt;

/// `en` or `ja`, whichever the screen uses: for texts with values put in
/// (`tr(format!(..), format!(..))` would build both, so this takes
/// closures).
pub fn pick<T>(en: impl FnOnce() -> T, ja: impl FnOnce() -> T) -> T {
    match lang() {
        Lang::En => en(),
        Lang::Ja => ja(),
    }
}

/// `format!` in the language in use: `tf!("{n} copied", "{n} 件コピー")`.
/// Both texts are format strings that can name the same variables.
macro_rules! tf {
    ($en:literal, $ja:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_ja() {
            format!($ja $(, $arg)*)
        } else {
            format!($en $(, $arg)*)
        }
    };
}
pub(crate) use tf;

/// The language chosen at startup (0: English, 1: Japanese).
static LANG: AtomicU8 = AtomicU8::new(0);

thread_local! {
    /// A language for this thread only, for tests that draw in Japanese
    /// while other tests run in English.
    static OVERRIDE: Cell<Option<Lang>> = const { Cell::new(None) };
}

/// The language in use.
pub fn lang() -> Lang {
    if let Some(l) = OVERRIDE.with(Cell::get) {
        return l;
    }
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::Ja,
        _ => Lang::En,
    }
}

/// Whether the screen is in Japanese.
pub fn is_ja() -> bool {
    lang() == Lang::Ja
}

/// Use `lang` from now on.
pub fn set(lang: Lang) {
    let v = match lang {
        Lang::En => 0,
        Lang::Ja => 1,
    };
    LANG.store(v, Ordering::Relaxed);
}

/// The values `[general] lang` and `KURA_LANG` take.
pub const CHOICES: &[&str] = &["auto", "en", "ja"];

/// The language for `choice` (`KURA_LANG`, else `[general] lang`):
/// `en` or `ja` as it says, else (`auto`, unset or unknown) from the
/// locale: the first of `LC_ALL`, `LC_MESSAGES` and `LANG` that is set
/// and not empty, Japanese when it starts with `ja`, else English.
pub fn resolve(
    choice: Option<&str>,
    lc_all: Option<&str>,
    lc_messages: Option<&str>,
    lang: Option<&str>,
) -> Lang {
    match choice.map(|c| c.trim().to_ascii_lowercase()).as_deref() {
        Some("ja") => return Lang::Ja,
        Some("en") => return Lang::En,
        _ => {}
    }
    let locale = [lc_all, lc_messages, lang]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|v| !v.is_empty());
    match locale {
        Some(l) if l.to_ascii_lowercase().starts_with("ja") => Lang::Ja,
        _ => Lang::En,
    }
}

/// Choose the language from the environment and the config file (read
/// before this).
pub fn init() {
    let var = |name| std::env::var(name).ok();
    let choice = crate::config::env_or("KURA_LANG");
    set(resolve(
        choice.as_deref(),
        var("LC_ALL").as_deref(),
        var("LC_MESSAGES").as_deref(),
        var("LANG").as_deref(),
    ));
}

/// Run `f` with the texts in `lang` on this thread.
fn with<T>(lang: Lang, f: impl FnOnce() -> T) -> T {
    let before = OVERRIDE.with(|o| o.replace(Some(lang)));
    let out = f();
    OVERRIDE.with(|o| o.set(before));
    out
}

/// The text `f` makes, made in both languages (for a message whose
/// English also goes to `kura msg`). `f` must not have side effects.
pub fn both(f: impl Fn() -> String) -> Text {
    Text {
        en: with(Lang::En, &f),
        ja: with(Lang::Ja, &f),
    }
}

/// Run `f` with the texts in English on this thread: for what goes to a
/// program as well as the screen (the steps of a plan from an AI).
pub fn in_english<T>(f: impl FnOnce() -> T) -> T {
    with(Lang::En, f)
}

/// Draw in `lang` on this thread until the guard is dropped (tests).
#[cfg(test)]
pub fn use_lang(lang: Lang) -> LangGuard {
    let before = OVERRIDE.with(|o| o.replace(Some(lang)));
    LangGuard(before)
}

#[cfg(test)]
pub struct LangGuard(Option<Lang>);

#[cfg(test)]
impl Drop for LangGuard {
    fn drop(&mut self) {
        let before = self.0;
        OVERRIDE.with(|o| o.set(before));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kura_lang_or_the_config_comes_first() {
        let ja = Some("ja_JP.UTF-8");
        assert_eq!(resolve(Some("en"), ja, None, None), Lang::En);
        assert_eq!(resolve(Some("ja"), None, None, Some("C")), Lang::Ja);
        assert_eq!(resolve(Some(" JA "), None, None, None), Lang::Ja);
        // auto, unknown or empty: from the locale.
        assert_eq!(resolve(Some("auto"), ja, None, None), Lang::Ja);
        assert_eq!(resolve(Some("fr"), None, None, ja), Lang::Ja);
        assert_eq!(resolve(Some(""), None, None, Some("en_US")), Lang::En);
    }

    #[test]
    fn the_locale_decides_otherwise() {
        assert_eq!(resolve(None, None, None, None), Lang::En);
        assert_eq!(resolve(None, None, None, Some("ja_JP.UTF-8")), Lang::Ja);
        assert_eq!(resolve(None, None, None, Some("ja")), Lang::Ja);
        assert_eq!(resolve(None, None, None, Some("C")), Lang::En);
        assert_eq!(resolve(None, None, None, Some("POSIX")), Lang::En);
        assert_eq!(resolve(None, None, None, Some("C.UTF-8")), Lang::En);
        assert_eq!(resolve(None, None, None, Some("en_US.UTF-8")), Lang::En);
        // LC_ALL, then LC_MESSAGES, then LANG.
        assert_eq!(
            resolve(None, Some("C"), Some("ja_JP"), Some("ja_JP")),
            Lang::En
        );
        assert_eq!(
            resolve(None, None, Some("ja_JP.UTF-8"), Some("en_US")),
            Lang::Ja
        );
        // An empty variable counts as unset.
        assert_eq!(
            resolve(None, Some(""), Some(""), Some("ja_JP.UTF-8")),
            Lang::Ja
        );
    }

    /// The sources (without their tests), with their file names.
    fn sources() -> Vec<(String, String)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut out = Vec::new();
        let mut dirs = vec![dir];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                // Tests in files of their own. This goes by the name, so
                // `tests.rs` and `tests/` are for `#[cfg(test)]` modules
                // only: code for the screen there would not be looked at.
                if p.file_stem().is_some_and(|n| n == "tests") {
                    continue;
                }
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    let code = match text.find("\n#[cfg(test)]\nmod tests") {
                        Some(i) => text[..i].to_string(),
                        None => text,
                    };
                    out.push((p.display().to_string(), code));
                }
            }
        }
        out
    }

    /// The Rust string literal at the start of `s` (after blanks and a
    /// comma), unescaped, and the rest.
    fn literal(s: &str) -> Option<(String, &str)> {
        let s = s.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        let mut chars = s.char_indices();
        if chars.next()?.1 != '"' {
            return None;
        }
        let mut out = String::new();
        let mut escaped = false;
        for (i, c) in chars {
            match c {
                _ if escaped => {
                    out.push(match c {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        c => c,
                    });
                    escaped = false;
                }
                '\\' => escaped = true,
                '"' => return Some((out, &s[i + 1..])),
                c => out.push(c),
            }
        }
        None
    }

    /// How many `{...}` a format string has, and how many of them are
    /// positional (`{}`, `{:?}`; `{{` and `}}` left out). Both languages
    /// take the same arguments; named values may differ (`{en}` /
    /// `{ja}`).
    fn placeholders(s: &str) -> (usize, usize) {
        let s = s.replace("{{", "").replace("}}", "");
        let all: Vec<&str> = s
            .split('{')
            .skip(1)
            .filter_map(|p| p.split_once('}').map(|(name, _)| name))
            .collect();
        let positional = all.iter().filter(|n| n.is_empty() || n.starts_with(':'));
        (all.len(), positional.count())
    }

    #[test]
    fn every_text_has_both_languages() {
        let mut pairs = 0;
        let mut problems = Vec::new();
        for (file, code) in sources() {
            for (start, format) in [("Tr::new(", false), ("tf!(", true), ("tt!(", true)] {
                for (at, _) in code.match_indices(start) {
                    let rest = &code[at + start.len()..];
                    // The definitions here and the docs' examples.
                    let Some((en, rest)) = literal(rest) else {
                        continue;
                    };
                    let Some((ja, _)) = literal(rest) else {
                        problems.push(format!("{file}: no Japanese for {en:?}"));
                        continue;
                    };
                    pairs += 1;
                    if ja.trim().is_empty() {
                        problems.push(format!("{file}: empty Japanese for {en:?}"));
                    }
                    if ja == en && en.chars().any(|c| c.is_ascii_alphabetic()) {
                        problems.push(format!("{file}: not translated: {en:?}"));
                    }
                    if format && placeholders(&en) != placeholders(&ja) {
                        problems.push(format!("{file}: {en:?} and {ja:?} differ in values"));
                    }
                }
            }
        }
        assert!(pairs > 300, "only {pairs} texts found");
        assert_eq!(problems, Vec::<String>::new());
    }

    #[test]
    fn status_line_messages_go_through_the_texts() {
        // A literal or `format!` handed to the status line would show
        // English on a Japanese screen.
        let mut found = Vec::new();
        for (file, code) in sources() {
            for call in ["notify_info(", "notify_error("] {
                for (at, _) in code.match_indices(call) {
                    let rest = code[at + call.len()..].trim_start();
                    if rest.starts_with('"') || rest.starts_with("format!(") {
                        let line = code[..at].lines().count();
                        found.push(format!("{file}:{line}"));
                    }
                }
            }
        }
        assert_eq!(found, Vec::<String>::new());
    }

    #[test]
    fn texts_follow_the_language_of_the_thread() {
        let t = Tr::new("Copied", "コピー");
        assert_eq!(t.get(), "Copied");
        {
            let _ja = use_lang(Lang::Ja);
            assert_eq!(t.get(), "コピー");
            let n = 3;
            assert_eq!(tf!("{n} copied", "{n} 件コピー"), "3 件コピー");
            assert_eq!(pick(|| 1, || 2), 2);
        };
        assert_eq!(t.get(), "Copied");
        assert_eq!(tf!("{} copied", "{} 件コピー", 2), "2 copied");
    }
}
