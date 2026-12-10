//! Marks: one entry, by pattern, by comparing the folders, a range.

use super::Command;
use crate::actions::toggle_mark;
use crate::app::{fs_error_message, App, Pane};
use crate::compare::CompareBy;
use crate::guard::Origin;
use crate::i18n::{tt, Tr};
use crate::mode::{Mode, PatternKind};
use crate::pattern::Pattern;
use std::path::PathBuf;

impl App {
    /// Marks: one entry, by pattern, by comparing the folders, a range.
    pub(super) fn apply_marks(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let compare = matches!(self.mode, Mode::Compare { .. });
        match cmd {
            Command::ToggleMark if filer => toggle_mark(self.current_pane_mut()),
            Command::MarkPattern if filer => self.start_pattern(PatternKind::Mark),
            Command::UnmarkPattern if filer => self.start_pattern(PatternKind::Unmark),
            Command::Mask if filer => self.start_pattern(PatternKind::Mask),
            Command::InvertMarks if filer => self.invert_marks(),
            // The preview hides the other pane, whose marks would change.
            Command::CompareDirs | Command::Compare(_) if filer && self.text_preview.is_some() => {
                self.notify_info(Tr::new("Close the preview first", "先にプレビューを閉じる"));
            }
            Command::CompareDirs if filer => self.mode = Mode::Compare { selected: 0 },
            Command::CompareDirs if compare => self.mode = Mode::Filer,
            Command::Compare(by) if filer || compare => {
                self.mode = Mode::Filer;
                self.compare_dirs(by, Origin::User);
            }
            Command::PatternCommit => {
                if let Mode::Pattern { kind, buffer } = &mut self.mode {
                    let (kind, text) = (*kind, std::mem::take(buffer));
                    self.mode = Mode::Filer;
                    self.apply_pattern(kind, &text);
                }
            }
            Command::VisualStart if filer => {
                if let Some(anchor) = self.selected_path() {
                    self.mode = Mode::Visual { anchor };
                    self.update_visual_marks();
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// Open the pattern prompt for `kind`; the mask prompt starts with
    /// the mask in effect, to edit it.
    pub(super) fn start_pattern(&mut self, kind: PatternKind) {
        let buffer = match kind {
            PatternKind::Mask => self
                .current_pane()
                .mask
                .as_ref()
                .map(|m| m.as_str().to_string())
                .unwrap_or_default(),
            PatternKind::Mark | PatternKind::Unmark => String::new(),
        };
        self.mode = Mode::Pattern { kind, buffer };
    }

    /// Carry out the pattern `text` typed for `kind` on the active pane.
    /// Marks act on the listed entries only, never on ones a filter hides,
    /// and on files only unless the pattern ends in `/` ([`Pattern`]).
    pub(super) fn apply_pattern(&mut self, kind: PatternKind, text: &str) {
        let pattern = Pattern::parse(text);
        if kind == PatternKind::Mask {
            self.set_mask(pattern);
            return;
        }
        // Nothing typed: nothing to do.
        let Some(pattern) = pattern else {
            return;
        };
        let pane = self.current_pane_mut();
        let ignore_case = pane.ignores_case();
        let matching: Vec<PathBuf> = pane
            .items
            .iter()
            .filter(|e| pattern.matches(&e.file_name().to_string_lossy(), e.is_dir, ignore_case))
            .map(|e| e.path().to_path_buf())
            .collect();
        let n = matching.len();
        let p = pattern.as_str();
        if n == 0 {
            self.notify_info(tt!("No match: {p}", "合うものがない: {p}"));
            return;
        }
        let pane = self.current_pane_mut();
        if kind == PatternKind::Mark {
            pane.marked.extend(matching);
            self.notify_info(tt!("Marked {n} item(s)", "{n} 件に印を付けた"));
        } else {
            for path in &matching {
                pane.marked.remove(path);
            }
            self.notify_info(tt!("Unmarked {n} item(s)", "{n} 件の印を外した"));
        }
    }

    /// `*`: mark every listed entry that is not marked and unmark the rest.
    pub(super) fn invert_marks(&mut self) {
        let pane = self.current_pane_mut();
        let listed: Vec<PathBuf> = pane.items.iter().map(|e| e.path().to_path_buf()).collect();
        for path in listed {
            if !pane.marked.remove(&path) {
                pane.marked.insert(path);
            }
        }
        let n = pane.marked_count();
        self.notify_info(tt!("{n} marked", "印は {n} 件"));
    }

    /// `=`: compare the folders of the two panes by `by` and mark what
    /// differs in both (the marks there before are dropped); see
    /// [`crate::compare`]. Contents are compared in local folders only,
    /// with the progress in the status line and `Esc` to stop.
    ///
    /// Asked by an AI (`origin`), the counts leave out the entries the AI
    /// guard keeps from it, so that they do not tell of names it may not
    /// see; the marks, for the user's screen, are the same.
    pub(crate) fn compare_dirs(&mut self, by: CompareBy, origin: Origin) {
        let local = self.left.local_dir().is_some() && self.right.local_dir().is_some();
        if by == CompareBy::Contents && !local {
            self.notify_info(Tr::new(
                "Contents are compared in local folders only",
                "中身はローカルのフォルダどうしでだけ比べられる",
            ));
            return;
        }
        let ignore_case = self.left.ignores_case() && self.right.ignores_case();
        let out = crate::compare::compare(&self.left.items, &self.right.items, by, ignore_case);
        if out.to_read.is_empty() {
            self.mark_compared(out, by, origin);
            return;
        }
        // Reading the files is a task ([`crate::task`]); the marks come
        // when it is done.
        let (left, right) = (self.left.location.clone(), self.right.location.clone());
        let written = [&left, &right]
            .into_iter()
            .find(|p| self.tasks.busy(p, false));
        if let Some(place) = written {
            let name = crate::actions::display_name(place.path());
            self.notify_error(tt!(
                "Busy: {name} is being copied, moved or deleted",
                "使用中: {name} はコピー・移動・削除の途中"
            ));
            return;
        }
        let (left_fs, right_fs) = (
            std::sync::Arc::clone(&self.left.fs),
            std::sync::Arc::clone(&self.right.fs),
        );
        let files = out.to_read.len();
        let touches = crate::task::Touches {
            reads: vec![left.clone(), right.clone()],
            writes: Vec::new(),
        };
        // Marks there before go, like any `=`; those set meanwhile stay.
        let before = (self.left.marked.clone(), self.right.marked.clone());
        let work: crate::task::Work = Box::new(move |progress| {
            let mut out = out;
            let res = crate::compare::compare_contents(&mut out, &*left_fs, &*right_fs, progress);
            crate::task::Outcome::Done(Box::new(move |app| {
                app.finish_compare(out, res, (left, right), files, before)
            }))
        });
        let task = self
            .tasks
            .task(crate::progress::Job::Compare, files, touches, work);
        self.queue_task(task);
    }

    /// Comparing contents is done: mark what differs, if both panes still
    /// show the folders compared.
    pub(super) fn finish_compare(
        &mut self,
        out: crate::compare::Outcome,
        res: Result<(), crate::compare::ContentsError>,
        (left, right): (crate::vfs::Location, crate::vfs::Location),
        files: usize,
        before: (
            std::collections::HashSet<PathBuf>,
            std::collections::HashSet<PathBuf>,
        ),
    ) -> crate::task::Ended {
        match res {
            Ok(()) => {}
            Err(crate::compare::ContentsError::Cancelled) => {
                self.notify_info(Tr::new("Comparison cancelled", "比較をやめた"));
                return crate::task::Ended::new(true, 0, 0, 0);
            }
            Err(crate::compare::ContentsError::Failed(e, path)) => {
                self.notify_error(fs_error_message(&e, &path));
                return crate::task::Ended::new(false, 0, 1, 0);
            }
        }
        if self.left.location != left || self.right.location != right {
            self.notify_info(Tr::new(
                "Compared, but a pane went elsewhere meanwhile; nothing marked",
                "比べたが、その間にペインが移ったので印は付けない",
            ));
            return crate::task::Ended::new(false, files, 0, 0);
        }
        // Marks the user set while it ran stay: what differs is added.
        let meanwhile = |now: &std::collections::HashSet<PathBuf>,
                         then: &std::collections::HashSet<PathBuf>| {
            now.difference(then).cloned().collect::<Vec<_>>()
        };
        let mine_left = meanwhile(&self.left.marked, &before.0);
        let mine_right = meanwhile(&self.right.marked, &before.1);
        // `Origin::User`: contents are never compared for an AI (not in
        // `AI_ACTIONS`), so only the user starts this task. Were an AI to,
        // its counts would have to leave out what the guard hides, as
        // `mark_compared` does for the other comparisons.
        self.mark_compared(out, CompareBy::Contents, Origin::User);
        self.left.marked.extend(mine_left);
        self.right.marked.extend(mine_right);
        crate::task::Ended::new(false, files, 0, 0)
    }

    /// Mark what [`crate::compare`] found to differ in both panes and say
    /// how many.
    pub(super) fn mark_compared(
        &mut self,
        mut out: crate::compare::Outcome,
        by: CompareBy,
        origin: Origin,
    ) {
        let ignore_case = self.left.ignores_case() && self.right.ignores_case();
        self.left.marked = out.left.iter().cloned().collect();
        self.right.marked = out.right.iter().cloned().collect();
        // Contents are never compared for an AI (not in `AI_ACTIONS`).
        if origin == Origin::Agent && by != CompareBy::Contents {
            let visible = |pane: &Pane| -> Vec<crate::vfs::Entry> {
                pane.items
                    .iter()
                    .filter(|e| {
                        let place = pane.location.with_path(e.path().to_path_buf());
                        self.guard.check(&place).is_ok()
                    })
                    .cloned()
                    .collect()
            };
            let (l, r) = (visible(&self.left), visible(&self.right));
            out = crate::compare::compare(&l, &r, by, ignore_case);
        }
        self.notify_info(out.summary(by));
    }

    /// `|`: list only the entries matching `mask` (and the folders) in
    /// the active pane, or all again with `None`.
    pub(super) fn set_mask(&mut self, mask: Option<Pattern>) {
        let pane = self.current_pane_mut();
        if let Err(e) = pane.set_mask(mask) {
            let dir = pane.current_dir().to_path_buf();
            self.notify_error(fs_error_message(&e, &dir));
            return;
        }
        let text = match &pane.mask {
            Some(m) => {
                let p = m.as_str();
                tt!("Showing only {p} and the folders", "{p} とフォルダだけ表示")
            }
            None => Tr::new("Mask lifted", "絞り込みを解除").into(),
        };
        self.notify_info(text);
    }
}
