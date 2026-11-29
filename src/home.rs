//! Showing paths with the home directory as `~` (pane / viewer titles,
//! the worktree list). Only for display: the paths kura works with, copies
//! and `kura msg` stay absolute.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// The home directory from the environment (`HOME`, or `USERPROFILE` on
/// Windows), in the forms a shown path may start with; see [`home_dirs`].
pub fn home_dirs_from_env() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    home_dirs(home.as_deref())
}

/// The home directory canonicalized (pane paths are canonical, so a
/// symlink such as macOS `/var` → `/private/var` does not get in the way),
/// then as given if that differs (paths from git may not be canonical).
/// Empty without a home, or if it is empty or relative.
pub fn home_dirs(home: Option<&OsStr>) -> Vec<PathBuf> {
    let Some(raw) = home.map(PathBuf::from).filter(|h| h.is_absolute()) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    if let Ok(real) = raw.canonicalize() {
        dirs.push(real);
    }
    if !dirs.contains(&raw) {
        dirs.push(raw);
    }
    dirs
}

/// `path` with the first of `homes` it lies under shown as `~` (`~/a/b`,
/// or `~` for the home itself). Compared by path components, so `/home/u2`
/// is not under `/home/u`.
pub fn tilde_path(path: &Path, homes: &[PathBuf]) -> String {
    match homes.iter().find_map(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_path_shortens_home() {
        let homes = [PathBuf::from("/home/u")];
        assert_eq!(tilde_path(Path::new("/home/u/wt/a"), &homes), "~/wt/a");
        assert_eq!(tilde_path(Path::new("/home/u"), &homes), "~");
        assert_eq!(tilde_path(Path::new("/srv/a"), &homes), "/srv/a");
        assert_eq!(tilde_path(Path::new("/home/u2"), &homes), "/home/u2");
        assert_eq!(tilde_path(Path::new("/home/u2/a"), &homes), "/home/u2/a");
        assert_eq!(tilde_path(Path::new("/home/u/a"), &[]), "/home/u/a");
    }

    #[test]
    fn tilde_path_tries_each_form_of_home() {
        let homes = [PathBuf::from("/private/tmp/h"), PathBuf::from("/tmp/h")];
        assert_eq!(tilde_path(Path::new("/private/tmp/h/a"), &homes), "~/a");
        assert_eq!(tilde_path(Path::new("/tmp/h/b"), &homes), "~/b");
    }

    #[test]
    fn home_dirs_ignores_missing_empty_and_relative_homes() {
        assert!(home_dirs(None).is_empty());
        assert!(home_dirs(Some(OsStr::new(""))).is_empty());
        assert!(home_dirs(Some(OsStr::new("rel/home"))).is_empty());
    }

    #[test]
    fn home_dirs_puts_the_canonical_home_first() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().canonicalize().unwrap();
        let dirs = home_dirs(Some(tmp.path().as_os_str()));
        assert_eq!(dirs[0], real);
        assert_eq!(dirs.len(), if real == tmp.path() { 1 } else { 2 });
        // A home that does not exist is still used as given.
        let gone = real.join("gone");
        assert_eq!(home_dirs(Some(gone.as_os_str())), vec![gone]);
    }
}
