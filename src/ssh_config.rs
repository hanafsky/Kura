//! The hosts offered by the connection list: the `Host` names of
//! `~/.ssh/config` and the files it `Include`s.
//!
//! This is only for listing candidates. Connecting is left to `ssh`, which
//! reads the configuration itself (`Match`, `ProxyJump`, keys, ...).

use std::path::{Path, PathBuf};

/// How deep `Include` is followed (ssh's own limit is 16).
const MAX_INCLUDE_DEPTH: usize = 16;

/// `~/.ssh/config` under `home`.
pub fn user_config(home: &Path) -> PathBuf {
    home.join(".ssh").join("config")
}

/// The host names of `config` (and its includes) in the order they first
/// appear. Patterns (`*`, `?`, `!`) are left out. A missing or unreadable
/// file lists nothing.
pub fn hosts(config: &Path, home: &Path) -> Vec<String> {
    let mut out = Vec::new();
    collect(config, home, 0, &mut out);
    out
}

fn collect(file: &Path, home: &Path, depth: usize, out: &mut Vec<String>) {
    let Ok(text) = std::fs::read_to_string(file) else {
        return;
    };
    for line in text.lines() {
        let Some((keyword, args)) = parse_line(line) else {
            continue;
        };
        if keyword.eq_ignore_ascii_case("host") {
            for name in args {
                if !is_pattern(&name) && !out.contains(&name) {
                    out.push(name);
                }
            }
        } else if keyword.eq_ignore_ascii_case("include") && depth < MAX_INCLUDE_DEPTH {
            for pattern in args {
                for path in expand_include(&pattern, home) {
                    collect(&path, home, depth + 1, out);
                }
            }
        }
    }
}

/// Split a configuration line into its keyword and arguments (`Key arg`,
/// `Key=arg`, `"quoted args"`). `None` for blank lines and comments.
pub fn parse_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let keyword = line[..end].to_string();
    let mut rest = line[end..].trim_start();
    if let Some(r) = rest.strip_prefix('=') {
        rest = r.trim_start();
    }
    Some((keyword, split_args(rest)))
}

/// Words separated by whitespace; `"..."` keeps spaces. A `#` starting a
/// word begins a comment.
fn split_args(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut chars = s.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&c) = chars.peek() else {
            break;
        };
        if c == '#' {
            break;
        }
        let mut word = String::new();
        if c == '"' {
            chars.next();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                word.push(c);
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                word.push(c);
            }
        }
        if !word.is_empty() {
            args.push(word);
        }
    }
    args
}

/// A `Host` argument that matches several names (or excludes some).
fn is_pattern(name: &str) -> bool {
    name.contains(['*', '?', '!'])
}

/// The files an `Include` argument names: `~` is the home directory, a
/// relative path is under `~/.ssh`, and `*` / `?` match within a path
/// component (sorted, like ssh's `glob`).
fn expand_include(pattern: &str, home: &Path) -> Vec<PathBuf> {
    let path = if let Some(rest) = pattern.strip_prefix("~/") {
        home.join(rest)
    } else if Path::new(pattern).is_absolute() {
        PathBuf::from(pattern)
    } else {
        home.join(".ssh").join(pattern)
    };
    let mut found = vec![PathBuf::new()];
    for comp in path.components() {
        let part = comp.as_os_str().to_string_lossy();
        if !part.contains(['*', '?']) {
            found.iter_mut().for_each(|p| p.push(comp));
            continue;
        }
        let mut next = Vec::new();
        for dir in &found {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut names: Vec<_> = entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                // Like glob(3), a wildcard does not match a leading dot.
                .filter(|n| !n.starts_with('.') && wildcard_match(&part, n))
                .collect();
            names.sort();
            next.extend(names.into_iter().map(|n| dir.join(n)));
        }
        found = next;
    }
    found.retain(|p| p.is_file());
    found
}

/// `*` (any run) and `?` (one character) matching of a whole name.
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ni));
                pi += 1;
            }
            Some(&c) if c == '?' || c == n[ni] => {
                pi += 1;
                ni += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    pi = sp + 1;
                    ni = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn lines_are_split_into_keyword_and_arguments() {
        let words = |l: &str| parse_line(l).map(|(k, a)| (k, a));
        assert_eq!(words("  # comment"), None);
        assert_eq!(words(""), None);
        assert_eq!(
            words("Host a b  c # trailing"),
            Some(("Host".into(), vec!["a".into(), "b".into(), "c".into()]))
        );
        assert_eq!(words("host=web"), Some(("host".into(), vec!["web".into()])));
        assert_eq!(
            words("Host = \"my box\" db"),
            Some(("Host".into(), vec!["my box".into(), "db".into()]))
        );
    }

    #[test]
    fn wildcards_match_whole_names() {
        assert!(wildcard_match("*", "a"));
        assert!(wildcard_match("*.conf", "work.conf"));
        assert!(!wildcard_match("*.conf", "work.conf.bak"));
        assert!(wildcard_match("w?rk*", "work.conf"));
        assert!(wildcard_match("a*b*c", "aXXbYc"));
        assert!(!wildcard_match("a*b*c", "aXXbY"));
    }

    #[test]
    fn hosts_follow_includes_and_skip_patterns() {
        let home = tempfile::tempdir().unwrap();
        let ssh = home.path().join(".ssh");
        fs::create_dir_all(ssh.join("config.d")).unwrap();
        fs::write(
            ssh.join("config"),
            "Include config.d/*\n\
             Host web db\n  HostName example.com\n\
             Host *.internal !bastion jump?\n\
             HOST Web\n\
             Match host foo\n  User x\n\
             Include ~/extra.conf\n\
             Include ~/.ssh/config\n",
        )
        .unwrap();
        fs::write(ssh.join("config.d/b.conf"), "Host b-host\n").unwrap();
        fs::write(ssh.join("config.d/a.conf"), "Host a-host web\n").unwrap();
        fs::write(ssh.join("config.d/.hidden"), "Host hidden\n").unwrap();
        fs::write(home.path().join("extra.conf"), "Host=extra\n").unwrap();

        let got = hosts(&user_config(home.path()), home.path());
        // Included files first (they come first in the file), in name
        // order; duplicates once; the self-include stops at the limit.
        assert_eq!(
            got,
            ["a-host", "web", "b-host", "db", "Web", "extra"].map(String::from)
        );
    }

    #[test]
    fn a_missing_config_lists_nothing() {
        let home = tempfile::tempdir().unwrap();
        assert!(hosts(&user_config(home.path()), home.path()).is_empty());
    }
}
