//! Name patterns for marking (`+` / `-`) and the display mask (`|`): a
//! small glob of its own, matched against an entry's name.
//!
//! - `*` any run of characters (also none), `?` one character
//! - `[abc]` one of the characters, `[a-z]` a range, `[!abc]` none of them
//!   (a `[` without its `]` is the character itself)
//! - `;` separates alternatives: `*.jpg;*.png`
//! - an alternative ending in `/` is for folders (`2024-*/`), the others
//!   for every other entry
//!
//! Matching is by character, never by byte, so non-ASCII names work.

/// A parsed pattern: one or more alternatives separated by `;`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    /// As typed (trimmed), for the pane title.
    source: String,
    alternatives: Vec<Alternative>,
}

/// One alternative of a [`Pattern`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct Alternative {
    tokens: Vec<Token>,
    /// Written with a trailing `/`: it matches folders, and only them.
    dirs: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Char(char),
    Any,
    Star,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClassItem {
    One(char),
    Range(char, char),
}

impl Pattern {
    /// Read `src`. `None` when it has no alternative (empty, or only `;`,
    /// `/` and spaces).
    pub fn parse(src: &str) -> Option<Pattern> {
        let alternatives: Vec<Alternative> = src
            .split(';')
            .map(str::trim)
            .filter_map(|s| {
                let (body, dirs) = match s.strip_suffix('/') {
                    Some(body) => (body.trim_end(), true),
                    None => (s, false),
                };
                (!body.is_empty()).then(|| Alternative {
                    tokens: tokens(body),
                    dirs,
                })
            })
            .collect();
        (!alternatives.is_empty()).then(|| Pattern {
            source: src.trim().to_string(),
            alternatives,
        })
    }

    /// The pattern as typed.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Whether the entry `name` matches one of the alternatives: for a
    /// folder (`is_dir`) the ones ending in `/`, for anything else the
    /// others. With `ignore_case`, letters match either case.
    pub fn matches(&self, name: &str, is_dir: bool, ignore_case: bool) -> bool {
        let name: Vec<char> = if ignore_case {
            name.chars().flat_map(char::to_lowercase).collect()
        } else {
            name.chars().collect()
        };
        self.alternatives
            .iter()
            .filter(|alt| alt.dirs == is_dir)
            .any(|alt| match_tokens(&alt.tokens, &name, ignore_case))
    }
}

/// Whether names on the local filesystem match without regard to case:
/// macOS and Windows treat `a.JPG` and `a.jpg` as the same name, Linux
/// does not.
pub fn local_ignores_case() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

fn tokens(src: &str) -> Vec<Token> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                // `**` is the same as `*`.
                if out.last() != Some(&Token::Star) {
                    out.push(Token::Star);
                }
                i += 1;
            }
            '?' => {
                out.push(Token::Any);
                i += 1;
            }
            '[' => match class(&chars, i + 1) {
                Some((token, next)) => {
                    out.push(token);
                    i = next;
                }
                None => {
                    out.push(Token::Char('['));
                    i += 1;
                }
            },
            c => {
                out.push(Token::Char(c));
                i += 1;
            }
        }
    }
    out
}

/// The class starting after `[` at `start`, and the index after its `]`.
/// A `]` right after `[` (or `[!`) is a member; `None` without a closing `]`.
fn class(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let mut i = start;
    let negated = chars.get(i) == Some(&'!');
    if negated {
        i += 1;
    }
    let first = i;
    let mut items = Vec::new();
    loop {
        let c = *chars.get(i)?;
        if c == ']' && i > first {
            return Some((Token::Class { negated, items }, i + 1));
        }
        match (chars.get(i + 1), chars.get(i + 2)) {
            (Some('-'), Some(&end)) if end != ']' => {
                items.push(ClassItem::Range(c, end));
                i += 3;
            }
            _ => {
                items.push(ClassItem::One(c));
                i += 1;
            }
        }
    }
}

fn token_matches(token: &Token, c: char, ignore_case: bool) -> bool {
    let fold = |x: char| {
        if ignore_case {
            x.to_lowercase().next().unwrap_or(x)
        } else {
            x
        }
    };
    match token {
        Token::Char(p) => fold(*p) == c,
        Token::Any => true,
        Token::Star => false,
        Token::Class { negated, items } => {
            let hit = items.iter().any(|item| match item {
                ClassItem::One(p) => fold(*p) == c,
                ClassItem::Range(a, b) => {
                    (*a..=*b).contains(&c) || (fold(*a)..=fold(*b)).contains(&c)
                }
            });
            hit != *negated
        }
    }
}

/// Glob match with one backtrack point (the last `*`): linear in practice,
/// never exponential.
fn match_tokens(pattern: &[Token], name: &[char], ignore_case: bool) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == Token::Star {
            star = Some((p, n));
            p += 1;
        } else if p < pattern.len() && token_matches(&pattern[p], name[n], ignore_case) {
            p += 1;
            n += 1;
        } else if let Some((sp, sn)) = star {
            // Let the last `*` take one more character.
            p = sp + 1;
            n = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|t| *t == Token::Star)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pattern: &str, name: &str) -> bool {
        Pattern::parse(pattern).unwrap().matches(name, false, false)
    }

    fn mi(pattern: &str, name: &str) -> bool {
        Pattern::parse(pattern).unwrap().matches(name, false, true)
    }

    #[test]
    fn a_trailing_slash_is_for_folders_only() {
        let p = Pattern::parse("2024-*/; *.jpg").unwrap();
        assert!(p.matches("2024-01", true, false));
        assert!(!p.matches("2024-01", false, false));
        assert!(p.matches("a.jpg", false, false));
        assert!(!p.matches("pics.jpg", true, false));
        let all_dirs = Pattern::parse("*/").unwrap();
        assert!(all_dirs.matches("src", true, false));
        assert!(!all_dirs.matches("a.txt", false, false));
        assert_eq!(Pattern::parse("/"), None);
        assert_eq!(Pattern::parse(" / ; "), None);
    }

    #[test]
    fn star_and_question_mark() {
        assert!(m("*", "a.txt"));
        assert!(m("*", ".env"));
        assert!(m("*.jpg", "a.jpg"));
        assert!(m("*.jpg", ".jpg"));
        assert!(!m("*.jpg", "a.jpeg"));
        assert!(!m("*.jpg", "a.jpg.bak"));
        assert!(m("2024-*", "2024-01-02.md"));
        assert!(!m("2024-*", "x2024-01"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "ac"));
        assert!(!m("a?c", "abbc"));
        assert!(m("a**b", "axxb"));
        assert!(m("readme", "readme"));
        assert!(!m("readme", "readme.md"));
    }

    #[test]
    fn star_backtracks() {
        assert!(m("*a*b", "xaab"));
        assert!(m("*a*b", "ab"));
        assert!(!m("*a*b", "ba"));
        assert!(m("*.tar.gz", "x.tar.tar.gz"));
        assert!(m("a*b*c", "abxbxc"));
        assert!(!m("a*b*c", "abxbx"));
        // Many stars on a long name finish at once.
        let name = "a".repeat(200);
        assert!(!m("*a*a*a*a*a*a*a*a*b", &name));
    }

    #[test]
    fn classes() {
        assert!(m("[abc].txt", "b.txt"));
        assert!(!m("[abc].txt", "d.txt"));
        assert!(m("img[0-9]", "img7"));
        assert!(!m("img[0-9]", "imgx"));
        assert!(m("[!a]*", "b1"));
        assert!(!m("[!a]*", "a1"));
        assert!(m("[]x]", "]"));
        assert!(m("[a-]", "-"));
        // An unclosed `[` is the character itself.
        assert!(m("[ab", "[ab"));
        assert!(!m("[ab", "a"));
    }

    #[test]
    fn several_patterns() {
        let p = Pattern::parse("*.jpg; *.png ;").unwrap();
        assert_eq!(p.as_str(), "*.jpg; *.png ;");
        assert!(p.matches("a.jpg", false, false));
        assert!(p.matches("b.png", false, false));
        assert!(!p.matches("c.gif", false, false));
    }

    #[test]
    fn empty_patterns() {
        assert_eq!(Pattern::parse(""), None);
        assert_eq!(Pattern::parse("  "), None);
        assert_eq!(Pattern::parse(" ; ;"), None);
    }

    #[test]
    fn case() {
        assert!(!m("*.jpg", "A.JPG"));
        assert!(mi("*.jpg", "A.JPG"));
        assert!(mi("*.JPG", "a.jpg"));
        assert!(!m("[A-Z]*", "readme"));
        assert!(mi("[A-Z]*", "readme"));
        assert!(mi("[a-z]*", "README"));
    }

    #[test]
    fn non_ascii_names() {
        assert!(m("写真*", "写真2024.jpg"));
        assert!(m("?.txt", "あ.txt"));
        assert!(!m("?.txt", "ああ.txt"));
        assert!(m("[あい]", "い"));
        assert!(mi("É*", "école"));
    }
}
