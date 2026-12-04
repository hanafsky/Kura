//! What the screen shows from the disk outside the panes, read once
//! instead of on every frame: the entries of the agent changes (`A`) and
//! the folder in the "After" column of a plan review. Re-read when what
//! is shown changes, on `R` and on a change the watcher reports
//! ([`DrawCache::clear`]).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// An entry as the agent changes show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub is_dir: bool,
    pub modified: Option<SystemTime>,
}

impl Stat {
    /// The entry at `path` now (`None`: gone), following links.
    pub fn of(path: &Path) -> Option<Stat> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Stat {
            is_dir: meta.is_dir(),
            modified: meta.modified().ok(),
        })
    }
}

/// Entries of a folder: name, and whether it is a folder.
type Names = Vec<(String, bool)>;

/// See the module.
#[derive(Default)]
pub struct DrawCache {
    changes: Option<(Vec<PathBuf>, Vec<Option<Stat>>)>,
    /// The folder of the step shown and the step, with its entries
    /// (name, is a folder).
    after: Option<((PathBuf, usize), Names)>,
}

impl DrawCache {
    /// Forget everything: the disk changed.
    pub fn clear(&mut self) {
        *self = DrawCache::default();
    }

    /// The entries of `items` (looked at unless they are those of last
    /// time), in order.
    pub fn changes(&mut self, items: &[PathBuf], stat: impl Fn(&Path) -> Option<Stat>) {
        if self.changes.as_ref().is_some_and(|(of, _)| of == items) {
            return;
        }
        let stats = items.iter().map(|p| stat(p)).collect();
        self.changes = Some((items.to_vec(), stats));
    }

    /// What [`DrawCache::changes`] found for `items`.
    pub fn changes_of(&self, items: &[PathBuf]) -> Option<&[Option<Stat>]> {
        match &self.changes {
            Some((of, stats)) if of == items => Some(stats),
            _ => None,
        }
    }

    /// The entries of `dir` for step `step` (read unless they are those
    /// of last time).
    pub fn after(&mut self, dir: &Path, step: usize, read: impl FnOnce() -> Names) {
        if self
            .after
            .as_ref()
            .is_some_and(|((d, s), _)| d == dir && *s == step)
        {
            return;
        }
        self.after = Some(((dir.to_path_buf(), step), read()));
    }

    /// What [`DrawCache::after`] found for `dir` at `step`.
    pub fn after_of(&self, dir: &Path, step: usize) -> Option<&[(String, bool)]> {
        match &self.after {
            Some(((d, s), names)) if d == dir && *s == step => Some(names),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn changes_are_looked_at_once_until_they_differ_or_are_cleared() {
        let calls = Cell::new(0);
        let stat = |_: &Path| {
            calls.set(calls.get() + 1);
            None
        };
        let mut cache = DrawCache::default();
        let items = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        cache.changes(&items, stat);
        cache.changes(&items, stat);
        assert_eq!(calls.get(), 2);
        assert_eq!(cache.changes_of(&items), Some(&[None, None][..]));
        assert_eq!(cache.changes_of(&items[..1]), None);
        cache.changes(&items[..1], stat);
        assert_eq!(calls.get(), 3);
        cache.clear();
        cache.changes(&items[..1], stat);
        assert_eq!(calls.get(), 4);
    }

    #[test]
    fn the_after_column_is_read_once_per_folder_and_step() {
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            vec![("a".to_string(), false)]
        };
        let mut cache = DrawCache::default();
        cache.after(Path::new("/d"), 0, read);
        cache.after(Path::new("/d"), 0, read);
        assert_eq!(reads.get(), 1);
        cache.after(Path::new("/d"), 1, read);
        cache.after(Path::new("/e"), 1, read);
        assert_eq!(reads.get(), 3);
        assert_eq!(cache.after_of(Path::new("/e"), 1).unwrap().len(), 1);
        assert!(cache.after_of(Path::new("/d"), 1).is_none());
    }
}
