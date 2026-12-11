use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::app::{fs_error_message, App, Clipboard, Pane};
use crate::delete_confirm::DeleteKind;
use crate::drop::{DropChoice, DropFrom};
use crate::fs_utils::Copier;
use crate::i18n::{tf, tt, Text, Tr};
use crate::mode::{Mode, PaneType};
use crate::paste::{execute, prepare, ConflictChoice, PendingPaste, Planner, Step, Transfer};
use crate::progress::Progress;
use crate::undo::Action;
use crate::vfs::{Fs, Location};

/// Toggle mark on the selected entry in the given pane.
pub fn toggle_mark(pane: &mut Pane) {
    let Some(path) = pane.selected_path() else {
        return;
    };
    if !pane.marked.remove(&path) {
        pane.marked.insert(path);
    }
}

/// Paths to act on: the marked entries (in list order), or the entry under
/// the cursor when nothing is marked. In the agent changes list (`A`), the
/// change under its cursor.
pub fn target_paths(app: &App) -> Vec<PathBuf> {
    if let Mode::Changes { .. } = app.mode {
        return app
            .selected_change()
            .map(Path::to_path_buf)
            .into_iter()
            .collect();
    }
    let pane = app.current_pane();
    if pane.marked.is_empty() {
        return pane.selected_path().into_iter().collect();
    }
    pane.items
        .iter()
        .map(crate::vfs::Entry::path)
        .filter(|p| pane.marked.contains(*p))
        .map(Path::to_path_buf)
        .collect()
}

/// After the [`target_paths`] were copied or sent: clear the marks they
/// came from (the agent changes list has none, so the pane's stay).
pub fn clear_sent_marks(app: &mut App) {
    if !matches!(app.mode, Mode::Changes { .. }) {
        app.current_pane_mut().marked.clear();
    }
}

/// Rename the entry under the cursor to `new_name` (in the same directory),
/// refresh the pane and put the cursor on the renamed entry.
pub fn rename_selected(app: &mut App, new_name: &str) {
    let pane = app.current_pane_mut();
    let Some(old) = pane.selected_path() else {
        return;
    };
    let newp = old.with_file_name(new_name);
    // `Fs::rename` refuses to replace an existing entry; that error names
    // the taken name, any other the entry being renamed.
    let result = pane.fs.rename(&old, &newp).map_err(|e| {
        let path = if e.kind() == std::io::ErrorKind::AlreadyExists {
            newp.clone()
        } else {
            old.clone()
        };
        (e, path)
    });
    if pane.refresh().is_ok() {
        if let Some(pos) = pane
            .items
            .iter()
            .position(|e| e.file_name().to_string_lossy() == new_name)
        {
            pane.selected = pos;
        }
    }
    let hosts = crate::human_log::Hosts::same(pane.location.host());
    let fs = Arc::clone(&pane.fs);
    let old_name = old.file_name().unwrap_or_default().to_string_lossy();
    let what = tf!(
        "Renamed {old_name} to {new_name}",
        "{old_name} を {new_name} に名前を変更"
    );
    let (actions, failed) = if result.is_ok() {
        (vec![Action::moved(&old, &newp, &fs, &fs, true)], vec![])
    } else {
        let side = |p: &std::path::Path| Some(pane_place(&hosts, p));
        let op = crate::human_log::Op::Rename.name();
        (
            vec![],
            vec![crate::human_log::Change::new(
                op,
                side(&old),
                side(&newp),
                false,
            )],
        )
    };
    app.record_done(crate::human_log::Op::Rename, what, actions, hosts, failed);
    app.panes_reread();
    match result {
        Ok(()) => app.notify_info(tt!("Renamed to {new_name}", "{new_name} に名前を変更")),
        Err((e, path)) => app.notify_error(fs_error_message(&e, &path)),
    }
}

/// `path` on the host of `hosts.src` (local if none).
fn pane_place(hosts: &crate::human_log::Hosts, path: &std::path::Path) -> Location {
    match &hosts.src {
        Some(host) => Location::Remote {
            host: host.clone(),
            path: path.to_path_buf(),
        },
        None => Location::Local(path.to_path_buf()),
    }
}

/// Copy marked entries or the current entry into the clipboard.
pub fn copy_selection(app: &mut App) {
    let items = target_paths(app);
    let pane = app.current_pane_mut();
    pane.marked.clear();
    let n = items.len();
    app.clipboard = Clipboard {
        paths: items,
        location: pane.location.clone(),
        fs: Arc::clone(&pane.fs),
    };
    app.notify_info(tt!(
        "Copied {n} item(s) to clipboard",
        "{n} 件をクリップボードにコピー"
    ));
}

/// Paste clipboard entries into the current directory.
///
/// Pasting onto the entry's own location creates `name (copy).ext` instead of
/// truncating the source. If an entry pasted from elsewhere collides with an
/// existing name, the collision dialog (`Mode::PasteConflict`) is opened and
/// nothing is copied until every collision is answered. Entries copied on
/// an ssh host are copied across to a local pane and the other way round
/// (not from one host to another).
pub fn paste(app: &mut App) {
    let (from, to) = (
        app.clipboard.location.clone(),
        app.current_pane().location.clone(),
    );
    if refuse_archive(app, &from, &to, false) {
        return;
    }
    let pane = app.current_pane();
    let clip = &app.clipboard;
    // From an archive on a host to a folder on it is read through the
    // same connection.
    let host_of = |l: &Location| l.outside().host().map(str::to_string);
    if host_of(&clip.location) != host_of(&pane.location)
        && clip.location.host().is_some()
        && pane.location.host().is_some()
    {
        app.notify_error(Tr::new(
            "Cannot copy from one ssh host to another",
            "ssh の接続先から別の接続先へはコピーできない",
        ));
        return;
    }
    let (location, paths) = (clip.location.clone(), clip.paths.clone());
    if refuse_busy_at(app, &location, &paths, false) {
        return;
    }
    let pane = app.current_pane();
    let clip = &app.clipboard;
    let pending = plan_transfer(
        &clip.paths,
        (&clip.location, &clip.fs),
        (&pane.location, &pane.fs),
        Transfer::Paste,
    );
    let reason = denied_transfer(app, &clip.paths, &clip.location, &pane.location);
    start_transfer(app, pending, reason);
}

/// `c` / `m`: copy or move the marked entries (or the one under the
/// cursor) to the directory of the opposite pane, without asking. Name
/// collisions open the dialog of `p`. Copying a folder into itself, or
/// to the directory the entries are in, is refused.
pub fn transfer_to_other_pane(app: &mut App, moving: bool) {
    // The preview hides the other pane, the destination (like `D`).
    if app.text.preview.is_some() {
        app.notify_info(Tr::new("Close the preview first", "先にプレビューを閉じる"));
        return;
    }
    let items = target_paths(app);
    transfer_items(app, items, moving);
}

/// Copy or move `items` of the active pane to the directory of the
/// opposite pane: `c` / `m`, and a drag between the panes.
fn transfer_items(app: &mut App, items: Vec<PathBuf>, moving: bool) {
    // A move removes the entries: being read by a copy is in use too.
    if items.is_empty() || refuse_busy(app, &items, moving) {
        return;
    }
    let (src, dst) = match app.active {
        PaneType::Left => (&app.left, &app.right),
        PaneType::Right => (&app.right, &app.left),
    };
    if refuse_archive(app, &src.location.clone(), &dst.location.clone(), moving) {
        return;
    }
    let (src, dst) = match app.active {
        PaneType::Left => (&app.left, &app.right),
        PaneType::Right => (&app.right, &app.left),
    };
    let to = dst.location.display(&app.homes);
    let transfer = if moving {
        Transfer::Move { to }
    } else {
        Transfer::Copy { to }
    };
    if src.location.same_fs(&dst.location) {
        let fs = &*src.fs;
        let canon = |p: &Path| fs.canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let dst_dir = canon(dst.current_dir());
        if canon(src.current_dir()) == dst_dir {
            app.notify_info(Tr::new(
                "Source and destination are the same",
                "元と先が同じ",
            ));
            return;
        }
        let into_itself = items.iter().find(|p| {
            fs.symlink_metadata(p).is_ok_and(|m| m.is_dir()) && dst_dir.starts_with(canon(p))
        });
        if let Some(p) = into_itself {
            app.notify_error(into_itself_error(&transfer, p));
            return;
        }
    }
    let pending = plan_transfer(
        &items,
        (&src.location, &src.fs),
        (&dst.location, &dst.fs),
        transfer,
    );
    let reason = denied_transfer(app, &items, &src.location, &dst.location);
    start_transfer(app, pending, reason);
}

/// Refuse (with why) a copy or move into an archive, or a move out of one:
/// inside an archive is read-only ([`crate::archive_fs`]).
fn refuse_archive(app: &mut App, src: &Location, dst: &Location, moving: bool) -> bool {
    let refused = dst.archive().is_some() || (moving && src.archive().is_some());
    if refused {
        app.notify_error(crate::archive_fs::READ_ONLY);
    }
    refused
}

/// The error for copying or moving the folder `p` into itself.
fn into_itself_error(transfer: &Transfer, p: &Path) -> Text {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let (en, ja) = (transfer.verb_tr().en.to_lowercase(), transfer.verb_tr().ja);
    tt!(
        "Cannot {en} a folder into itself: {name}",
        "フォルダをその中へは{ja}できない: {name}"
    )
}

/// An answer in the drop menu ([`Mode::Drop`]): copy or move the dropped
/// entries into the folder of the pane they were dropped on, like `c` /
/// `m` (collisions, progress, undo, the log of what the user did and the
/// AI guard included), or open the folder they are in
/// ([`reveal_dropped`]).
pub fn choose_drop(app: &mut App, choice: DropChoice) {
    let Mode::Drop { offer, .. } = std::mem::replace(&mut app.mode, Mode::Filer) else {
        return;
    };
    let moving = match choice {
        DropChoice::Copy => false,
        DropChoice::Move => true,
        DropChoice::Reveal => {
            // Only offered for files from outside.
            if offer.from == DropFrom::Outside {
                reveal_dropped(app, &offer.paths, offer.to);
            }
            return;
        }
        DropChoice::Cancel => {
            app.notify_info(Tr::new("Drop cancelled", "ドロップをやめた"));
            return;
        }
    };
    match offer.from {
        DropFrom::Outside => drop_from_outside(app, &offer.paths, offer.to, moving),
        DropFrom::Pane(from) => {
            if app.active != from {
                app.switch_pane();
            }
            transfer_items(app, offer.paths, moving);
        }
    }
}

/// Open the folder of local files dropped from outside kura in the pane
/// `to` (made the active one), without taking them in: the folder of the
/// first, with the cursor on it, as [`Command::Reveal`] does. A pane on an
/// ssh host or in an archive switches to the local files; `Back` returns.
///
/// When more of them are in that folder, they are marked, ready for `c`,
/// `m`, `d` and the like. Those in other folders are left out and counted
/// on the status line. A dropped folder is selected in its parent, as a
/// file is (`Enter` goes in).
///
/// [`Command::Reveal`]: crate::command::Command::Reveal
fn reveal_dropped(app: &mut App, paths: &[PathBuf], to: PaneType) {
    let Some(first) = paths.first() else {
        return;
    };
    if app.active != to {
        app.switch_pane();
    }
    if !app.reveal(first) {
        return;
    }
    let parent = first.parent();
    // Compared as given: no more reads of the disk than opening the folder.
    let (here, elsewhere): (Vec<&PathBuf>, Vec<&PathBuf>) =
        paths.iter().partition(|p| p.parent() == parent);
    let pane = app.current_pane_mut();
    let shown = pane.items.iter().any(|e| e.path() == first.as_path());
    if !shown {
        // The first is hidden by a filter: the cursor on the next one shown.
        let next = here
            .iter()
            .find_map(|p| pane.items.iter().position(|e| e.path() == p.as_path()));
        if let Some(pos) = next {
            pane.selected = pos;
        }
    }
    if here.len() > 1 {
        let listed: Vec<usize> = pane
            .items
            .iter()
            .enumerate()
            .filter(|(_, e)| here.iter().any(|p| e.path() == p.as_path()))
            .map(|(i, _)| i)
            .collect();
        pane.marked.clear();
        for i in listed {
            pane.mark_index(i);
        }
    }
    let n = elsewhere.len();
    if n == 0 {
        // A hidden first entry was told of by `reveal`.
        return;
    }
    if shown {
        app.notify_info(tf!(
            "{n} dropped item(s) in other folders not shown",
            "別のフォルダにある {n} 件は開いていない"
        ));
    } else {
        let name = crate::archive::shown(&display_name(first));
        app.notify_error(tt!(
            "Hidden by a filter: {name}; {n} dropped item(s) in other folders not shown",
            "表示の絞り込みで隠れている: {name}。別のフォルダにある {n} 件は開いていない"
        ));
    }
}

/// Copy or move local files dropped from outside kura into the folder of
/// the pane `to` (an upload on an ssh host). Moving a file into the
/// folder it is in, and a folder into itself, are refused.
fn drop_from_outside(app: &mut App, paths: &[PathBuf], to: PaneType, moving: bool) {
    let Some(first) = paths.first() else {
        return;
    };
    let here = Location::Local(PathBuf::from("/"));
    if refuse_busy_at(app, &here, paths, moving) {
        return;
    }
    let dst = match to {
        PaneType::Left => &app.left,
        PaneType::Right => &app.right,
    };
    if refuse_archive(app, &here, &dst.location.clone(), moving) {
        return;
    }
    let dst = match to {
        PaneType::Left => &app.left,
        PaneType::Right => &app.right,
    };
    let to_name = dst.location.display(&app.homes);
    let transfer = if moving {
        Transfer::Move { to: to_name }
    } else {
        Transfer::Copy { to: to_name }
    };
    if let Some(dst_dir) = dst.location.local_path() {
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let dst_dir = canon(dst_dir);
        let into_itself = paths.iter().find(|p| {
            std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) && dst_dir.starts_with(canon(p))
        });
        if let Some(p) = into_itself {
            app.notify_error(into_itself_error(&transfer, p));
            return;
        }
        let here = |p: &&PathBuf| p.parent().is_some_and(|d| canon(d) == dst_dir);
        if moving {
            if let Some(p) = paths.iter().find(here) {
                app.notify_info(tf!(
                    "Already in this folder: {}",
                    "すでにこのフォルダにある: {}",
                    display_name(p)
                ));
                return;
            }
        }
    }
    let src_location = Location::Local(first.parent().unwrap_or(first).to_path_buf());
    let src_fs: Arc<dyn Fs> = Arc::new(crate::vfs::LocalFs);
    let mut pending = plan_transfer(
        paths,
        (&src_location, &src_fs),
        (&dst.location, &dst.fs),
        transfer,
    );
    // The marks are in the destination; nothing was marked to be dropped.
    pending.clear_marks = false;
    let reason = denied_transfer(app, paths, &src_location, &dst.location);
    start_transfer(app, pending, reason);
}

/// Why copying `paths` (in `src`) into `dst` needs a confirmation: `dst`
/// is a folder AI may use ([`crate::guard`]) and an entry is, or holds, a
/// place denied to AI. `None` when it does not.
fn denied_transfer(app: &App, paths: &[PathBuf], src: &Location, dst: &Location) -> Option<String> {
    // Only local entries are matched against the deny rules.
    src.local_path()?;
    if !app.guard.policy.allows(dst) {
        return None;
    }
    // A destination that is denied itself stays out of the agent's reach.
    if dst
        .local_path()
        .is_some_and(|d| app.guard.policy.denied(d).is_some())
    {
        return None;
    }
    paths
        .iter()
        .find_map(|p| match app.guard.policy.denied_inside(p) {
            Ok(Some(rule)) => Some(tf!(
                "{} is denied to AI by {} ({})",
                "{} は AI に禁じられている: {} ({})",
                display_name(p),
                rule.text,
                rule.source.label()
            )),
            Ok(None) => None,
            Err(()) => Some(tf!(
                "{} is too large to check for places denied to AI",
                "{} は大きすぎて AI に禁じられた場所を確かめられない",
                display_name(p)
            )),
        })
}

/// Go on with a planned copy, after asking when `reason` says it brings a
/// place denied to AI into a folder AI may use.
fn start_transfer(app: &mut App, pending: PendingPaste, reason: Option<String>) {
    match reason {
        Some(reason) => app.mode = Mode::ConfirmTransfer { pending, reason },
        None => continue_paste(app, pending),
    }
}

/// `y` in the dialog of [`start_transfer`]: carry out the copy; `cancel`
/// (any other key) drops it.
pub fn confirm_transfer(app: &mut App, cancel: bool) {
    let Mode::ConfirmTransfer { pending, .. } = std::mem::replace(&mut app.mode, Mode::Filer)
    else {
        return;
    };
    if cancel {
        app.notify_info(cancelled(&pending.transfer));
    } else {
        continue_paste(app, pending);
    }
}

/// Inspect the entries `paths` (on `src`) for copying into the directory
/// of `dst`, ready to be planned.
fn plan_transfer(
    paths: &[PathBuf],
    src: (&Location, &Arc<dyn Fs>),
    dst: (&Location, &Arc<dyn Fs>),
    transfer: Transfer,
) -> PendingPaste {
    let dst_dir = dst.0.path().to_path_buf();
    let dst_local = dst.0.local_path().is_some();
    let same_fs = src.0.same_fs(dst.0);
    let ssh = src.0.host().is_some() || dst.0.host().is_some();
    let src_fs = if same_fs {
        Arc::clone(dst.1)
    } else {
        Arc::clone(src.1)
    };
    let mut items = Vec::new();
    let mut failures = Vec::new();
    for path in paths {
        match prepare(&*src_fs, path, &dst_dir, same_fs) {
            Ok(Some(item)) => items.push(item),
            Ok(None) => {}
            Err(e) => failures.push((path.clone(), e)),
        }
    }
    let hosts = crate::human_log::Hosts {
        src: src.0.host().map(str::to_string),
        dst: dst.0.host().map(str::to_string),
    };
    PendingPaste {
        hosts,
        planner: Planner::new(items, dst_dir),
        failures,
        src_fs,
        dst_fs: Arc::clone(dst.1),
        same_fs,
        ssh,
        dst_local,
        transfer,
        clear_marks: true,
    }
}

/// Answer the current collision of the paste waiting in the dialog.
pub fn resolve_paste_conflict(app: &mut App, choice: ConflictChoice) {
    let Mode::PasteConflict { mut pending } = std::mem::replace(&mut app.mode, Mode::Filer) else {
        return;
    };
    match choice {
        ConflictChoice::Cancel => app.notify_info(cancelled(&pending.transfer)),
        ConflictChoice::Resolve(res, all) => {
            let busy = std::cell::Cell::new(None);
            {
                let taken_now = taken(app, &pending, &busy);
                pending.planner.resolve(res, all, &taken_now);
            };
            if refuse_host_busy(app, busy.take()) {
                return;
            }
            continue_paste(app, pending);
        }
    }
}

/// The names a paste may not take in its destination folder: taken on
/// disk, or by a copy queued or running ([`crate::task`]). A host in use
/// by a copy cannot tell: that is put in `busy` (and the paste refused
/// with [`refuse_host_busy`]), not taken for a free name.
fn taken<'a>(
    app: &'a App,
    pending: &PendingPaste,
    busy: &'a std::cell::Cell<Option<std::io::Error>>,
) -> impl Fn(&Path) -> bool + 'a {
    let fs = Arc::clone(&pending.dst_fs);
    let host = pending.hosts.dst.clone();
    move |p: &Path| {
        let on_disk = fs.try_exists_no_follow(p).unwrap_or_else(|e| {
            busy.set(Some(e));
            true
        });
        on_disk || app.background.tasks.writes(&place(host.as_deref(), p))
    }
}

/// Refuse a paste (with the message) when an ssh host it uses was in use
/// by a copy while it was planned (`busy`, [`crate::sftp::BUSY`]).
fn refuse_host_busy(app: &mut App, busy: Option<std::io::Error>) -> bool {
    match busy {
        Some(_) => {
            app.notify_error(crate::sftp::BUSY);
            true
        }
        None => false,
    }
}

/// `path` on `host` (local if none).
fn place(host: Option<&str>, path: &Path) -> Location {
    match host {
        Some(host) => Location::Remote {
            host: host.to_string(),
            path: path.to_path_buf(),
        },
        None => Location::Local(path.to_path_buf()),
    }
}

/// What finishing a paste needs ([`finish_paste`]), kept from when it was
/// queued.
pub struct PasteDone {
    transfer: Transfer,
    hosts: crate::human_log::Hosts,
}

/// Plan until the next collision (then show the dialog), or queue the
/// copy as a task ([`crate::task`]): it runs in the background, shows its
/// progress in the status line and can be cancelled (`Esc`). `c` / `m`
/// clear the marks now, so that the next key does not act on the same
/// entries again.
fn continue_paste(app: &mut App, mut pending: PendingPaste) {
    // Into what a copy is writing (a folder being copied, or moved away):
    // what it would put there could be removed with that copy.
    let dst_dir = pending.planner.dst_dir().to_path_buf();
    if app
        .background
        .tasks
        .inside_writes(&place(pending.hosts.dst.as_deref(), &dst_dir))
    {
        refuse_inside(app, &dst_dir);
        return;
    }
    let busy = std::cell::Cell::new(None);
    if let Some(i) = pending
        .failures
        .iter()
        .position(|(_, e)| crate::sftp::is_busy(e))
    {
        busy.set(Some(pending.failures.swap_remove(i).1));
    }
    let conflict = {
        let taken_now = taken(app, &pending, &busy);
        pending.planner.next_conflict(&taken_now).is_some()
    };
    if refuse_host_busy(app, busy.take()) {
        return;
    }
    if conflict {
        app.mode = Mode::PasteConflict { pending };
        return;
    }
    let moving = pending.transfer.is_move();
    let steps = pending.planner.into_steps();
    let (src_host, dst_host) = (pending.hosts.src.clone(), pending.hosts.dst.clone());
    let mut touches = crate::task::Touches::default();
    let mut items = 0;
    for step in &steps {
        let (src, dst) = match step {
            Step::Copy { src, dst } | Step::Overwrite { src, dst } => (src, dst),
            Step::Skip { .. } => continue,
        };
        items += 1;
        let src = place(src_host.as_deref(), src);
        match moving {
            true => touches.writes.push(src),
            false => touches.reads.push(src),
        }
        touches.writes.push(place(dst_host.as_deref(), dst));
    }
    let clear_marks = pending.transfer != Transfer::Paste && pending.clear_marks;
    let (src_fs, dst_fs) = (Arc::clone(&pending.src_fs), Arc::clone(&pending.dst_fs));
    let (same_fs, local, dst_local) = (pending.same_fs, !pending.ssh, pending.dst_local);
    let mut failures = pending.failures;
    let left_host = pending.hosts.dst.clone();
    let dst_host = pending.hosts.dst.clone();
    let done = PasteDone {
        transfer: pending.transfer,
        hosts: pending.hosts,
    };
    let work: crate::task::Work = Box::new(move |progress| {
        // Out of an archive: what it unpacks to must fit (a zip bomb
        // states its size too; more than that is never written).
        // Links in folders out of one are left out: said, not hidden.
        let steps = match crate::archive_fs::copy_out_check(&*src_fs, &*dst_fs, &dst_dir, &steps) {
            Err(failure) => {
                failures.push(failure);
                Vec::new()
            }
            Ok(links) => {
                failures.extend(links);
                steps
            }
        };
        let mut copier = Copier {
            progress: Some(progress),
            moving,
            ..Copier::new(&*src_fs, &*dst_fs, same_fs, local)
        };
        let mut report = execute(&mut copier, steps, failures, moving);
        src_fs.release_readers();
        report.left_host = left_host;
        // For undo, what each entry is like now, before anyone changes it.
        let actions = paste_actions(&report, moving, &src_fs, &dst_fs, same_fs, dst_local);
        crate::task::Outcome::Done(Box::new(move |app| {
            finish_paste(app, done, report, actions)
        }))
    });
    let job = match moving {
        true => crate::progress::Job::Move,
        false => crate::progress::Job::Copy,
    };
    let mut task = app.background.tasks.task(job, items, touches, work);
    task.dst_host = dst_host;
    // Refused when too many wait: the marks stay for another try.
    if app.queue_task(task) && clear_marks {
        clear_sent_marks(app);
    }
}

/// What undo needs of each entry a paste did, taken by the worker as soon
/// as the copy is done.
pub(crate) fn paste_actions(
    report: &crate::paste::PasteReport,
    moving: bool,
    src_fs: &Arc<dyn Fs>,
    dst_fs: &Arc<dyn Fs>,
    same_fs: bool,
    dst_local: bool,
) -> Vec<Action> {
    let partly = report.partly.iter().map(|(src, dst, replaced)| {
        let a = Action::moved(src, dst, src_fs, dst_fs, same_fs).partly();
        if *replaced {
            a.replacing()
        } else {
            a
        }
    });
    report
        .done
        .iter()
        .filter_map(|(src, dst, replaced)| {
            let action = if moving {
                Some(Action::moved(src, dst, src_fs, dst_fs, same_fs))
            } else {
                Action::created(dst, dst_fs, dst_local).map(|a| a.copied_from(src))
            };
            action.map(|a| if *replaced { a.replacing() } else { a })
        })
        .chain(partly)
        .collect()
}

/// A queued paste is done: record what it did (undo, the log of what the
/// user did), re-read both panes and say how it went.
pub fn finish_paste(
    app: &mut App,
    done: PasteDone,
    report: crate::paste::PasteReport,
    actions: Vec<Action>,
) -> crate::task::Ended {
    let moving = done.transfer.is_move();
    let what = match report.message_for(&done.transfer) {
        (true, text) => text,
        (false, _) => tf!(
            "{} of {} item(s)",
            "{} {} 件",
            done.transfer.verb(),
            actions.len()
        ),
    };
    let op = if moving {
        crate::human_log::Op::Move
    } else {
        crate::human_log::Op::Copy
    };
    app.record_done(op, what, actions, done.hosts.clone(), Vec::new());
    // The user may have gone elsewhere meanwhile: both are re-read.
    let _ = app.left.refresh();
    let _ = app.right.refresh();
    app.panes_reread();
    match report.message_text(&done.transfer) {
        (true, text) => app.notify_info(text),
        (false, text) => app.notify_error(text),
    }
    crate::task::Ended::new(
        report.cancelled,
        report.pasted,
        report.failures.len(),
        report.skipped,
    )
}

/// Refuse (with a message) when one of `paths` (in the active pane) is in
/// use by a copy or move ([`crate::task::Tasks::busy`]); `writing`: the
/// entries would be changed or removed, so being read is in use too.
pub fn refuse_busy(app: &mut App, paths: &[PathBuf], writing: bool) -> bool {
    let location = app.current_pane().location.clone();
    refuse_busy_at(app, &location, paths, writing)
}

/// Refuse (with a message) to put anything into `dir` of the active pane
/// when it is inside what a copy or move writes
/// ([`crate::task::Tasks::inside_writes`]): making a folder, editing,
/// running a command there.
pub fn refuse_inside_writes(app: &mut App, path: &Path) -> bool {
    let place = app.current_pane().location.with_path(path.to_path_buf());
    refuse_inside_writes_at(app, &place)
}

/// [`refuse_inside_writes`] for a place on any host.
pub fn refuse_inside_writes_at(app: &mut App, place: &Location) -> bool {
    let path = place.path().to_path_buf();
    if !app.background.tasks.inside_writes(place) {
        return false;
    }
    refuse_inside(app, &path);
    true
}

fn refuse_inside(app: &mut App, path: &Path) {
    let name = display_name(path);
    app.notify_error(tt!(
        "Busy: {name} is being copied, moved or deleted",
        "使用中: {name} はコピー・移動・削除の途中"
    ));
}

/// [`refuse_busy`] for `paths` on the host of `location`.
fn refuse_busy_at(app: &mut App, location: &Location, paths: &[PathBuf], writing: bool) -> bool {
    let busy: Vec<_> = paths
        .iter()
        .filter_map(|p| {
            app.background
                .tasks
                .busy_with(&location.with_path(p.clone()), writing)
                .map(|job| (p, job))
        })
        .collect();
    // A copy, move or deletion says more than a comparison.
    let first = busy
        .iter()
        .find(|(_, job)| *job != crate::progress::Job::Compare)
        .or(busy.first());
    let Some(&(path, job)) = first else {
        return false;
    };
    app.notify_error(busy_text(&display_name(path), job));
    true
}

/// Why `name` is not changed now: `job` uses it ([`crate::task::Tasks::busy_with`]).
pub fn busy_text(name: &str, job: crate::progress::Job) -> crate::i18n::Text {
    match job {
        // Only read, for the marks of `=`.
        crate::progress::Job::Compare => tt!(
            "Busy: {name} is being read for a comparison (=)",
            "使用中: {name} は比較（=）のために読んでいる途中"
        ),
        _ => tt!(
            "Busy: {name} is being copied, moved or deleted",
            "使用中: {name} はコピー・移動・削除の途中"
        ),
    }
}

/// Remove the given files or directories and refresh the pane.
///
/// [`DeleteKind::Normal`] moves the items to the OS trash. If that fails
/// (e.g. no usable trash on WSL or some Linux setups) the error is reported
/// and the item is left in place; it never falls back to permanent deletion.
/// [`DeleteKind::Permanent`] removes the items from disk.
pub fn delete_items(app: &mut App, items: &[PathBuf], kind: DeleteKind) {
    let pane = app.current_pane();
    let location = pane.location.clone();
    let fs = Arc::clone(&pane.fs);
    let bin = Arc::clone(&app.bin);
    let hosts = crate::human_log::Hosts::same(location.host());
    let touches = crate::task::Touches {
        reads: Vec::new(),
        writes: items
            .iter()
            .map(|p| location.with_path(p.clone()))
            .collect(),
    };
    let paths = items.to_vec();
    // An ssh host has no Trash (`x` asks like `X` there).
    let trash = kind == DeleteKind::Normal && location.host().is_none();
    let (job, work): (crate::progress::Job, crate::task::Work) = match trash {
        true => (
            crate::progress::Job::Trash,
            Box::new(move |progress| {
                let trashed = trash_all(&*bin, &paths, progress);
                crate::task::Outcome::Done(Box::new(move |app| finish_trash(app, trashed, hosts)))
            }),
        ),
        false => (
            crate::progress::Job::Delete,
            Box::new(move |progress| {
                let removal = remove_all(&*fs, &paths, progress);
                crate::task::Outcome::Done(Box::new(move |app| finish_removal(app, removal, hosts)))
            }),
        ),
    };
    let mut task = app.background.tasks.task(job, items.len(), touches, work);
    task.dst_host = location.host().map(str::to_string);
    app.queue_task(task);
}

/// What moving entries to the Trash did ([`trash_all`]).
struct Trashed {
    /// Each item reached: when it went (taken just before) or why not.
    each: Vec<(PathBuf, std::time::SystemTime, Result<(), String>)>,
    /// Cancelled (`Esc`); the items after the last of `each` are left.
    cancelled: bool,
}

/// `x`: move `items` to the Trash one by one, reporting before each;
/// cancelling stops before the next.
fn trash_all(
    bin: &dyn crate::undo::Bin,
    items: &[PathBuf],
    progress: &mut dyn Progress,
) -> Trashed {
    let mut out = Trashed {
        each: Vec::new(),
        cancelled: false,
    };
    for (i, path) in items.iter().enumerate() {
        let name = display_name(path);
        let status = crate::progress::Status {
            item: i + 1,
            items: items.len(),
            name: &name,
            done: 0,
            total: 0,
            sized: false,
            job: crate::progress::Job::Trash,
        };
        if !progress.update(&status) {
            out.cancelled = true;
            break;
        }
        let at = std::time::SystemTime::now();
        out.each.push((path.clone(), at, bin.trash(path)));
    }
    out
}

/// A move to the Trash is done: what went is recorded (undo puts it
/// back), the pane re-read and how it went told.
fn finish_trash(
    app: &mut App,
    trashed: Trashed,
    hosts: crate::human_log::Hosts,
) -> crate::task::Ended {
    let op = crate::human_log::Op::Trash;
    let (mut done, mut failed, mut first_err) = (0, 0, None);
    let mut actions = Vec::new();
    let mut other = Vec::new();
    for (path, at, result) in trashed.each {
        match result {
            Ok(()) => {
                done += 1;
                actions.push(Action::Trashed { path, at });
            }
            Err(msg) => {
                failed += 1;
                first_err.get_or_insert(msg);
                let from = Some(pane_place(&hosts, &path));
                other.push(crate::human_log::Change::new(op.name(), from, None, false));
            }
        }
    }
    let what = tf!(
        "Moved {} item(s) to Trash",
        "{} 件をゴミ箱へ移動",
        actions.len()
    );
    app.record_done(op, what, actions, hosts, other);
    let _ = app.left.refresh();
    let _ = app.right.refresh();
    app.panes_reread();
    let (ok, text) = match trashed.cancelled {
        true => (
            false,
            tf!(
                "Move to Trash cancelled (moved {done}, failed {failed})",
                "ゴミ箱への移動をやめた（移動 {done}・失敗 {failed}）"
            ),
        ),
        false => removal_message(DeleteKind::Normal, done, failed, first_err),
    };
    match ok {
        true => app.notify_info(text),
        false => app.notify_error(text),
    }
    crate::task::Ended::new(trashed.cancelled, done, failed, 0)
}

/// How deleting one entry for good on an ssh host went ([`remove_all`]).
#[derive(Debug)]
enum Removed {
    /// It and everything in it are gone.
    Gone,
    /// It could not be listed or removed whole (some of what is in it
    /// may be gone).
    Failed(std::io::Error),
    /// Cancelled while it was being removed; `partly`: some of what is in
    /// it was removed before.
    Stopped { partly: bool },
}

/// What deleting entries for good on an ssh host did.
#[derive(Debug, Default)]
struct Removal {
    /// The entries that were reached, in order.
    each: Vec<(PathBuf, Removed)>,
    /// Cancelled (`Esc`); the entries after the last of `each` are left.
    cancelled: bool,
    /// Entries (files, links, folders) removed, of every one counted.
    removed: usize,
    total: usize,
}

/// Delete `items` for good on `fs`, one entry at a time with the
/// progress: every item is counted first, then removed (see
/// [`crate::fs_utils::Remover`]). An item that fails is reported and the
/// others go on; cancelling stops everything, and what was removed stays
/// removed.
fn remove_all(fs: &dyn Fs, items: &[PathBuf], progress: &mut dyn Progress) -> Removal {
    use crate::fs_utils::{RemoveStop, Remover};
    let mut out = Removal::default();
    let mut remover = Remover::new(fs, progress);
    let mut counted = Vec::new();
    for path in items {
        match remover.count(path) {
            Ok(doomed) => counted.push((path, doomed)),
            Err(RemoveStop::Failed(err)) => {
                out.each.push((path.clone(), Removed::Failed(err)));
            }
            Err(RemoveStop::Cancelled) => {
                out.cancelled = true;
                return out;
            }
        }
    }
    for (path, doomed) in counted {
        let before = remover.removed;
        let result = remover.remove(&doomed);
        let partly = remover.removed > before;
        let removed = match result {
            Ok(()) => Removed::Gone,
            Err(RemoveStop::Failed(err)) => Removed::Failed(err),
            Err(RemoveStop::Cancelled) => {
                out.cancelled = true;
                Removed::Stopped { partly }
            }
        };
        out.each.push((path.clone(), removed));
        if out.cancelled {
            break;
        }
    }
    out.removed = remover.removed;
    out.total = remover.total;
    out
}

/// Deleting for good (`X`, and `x` on an ssh host) is done: the log is
/// told (it cannot be undone), the panes re-read and how it went told.
fn finish_removal(
    app: &mut App,
    removal: Removal,
    hosts: crate::human_log::Hosts,
) -> crate::task::Ended {
    let op = crate::human_log::Op::Delete;
    let mut changes = Vec::new();
    let mut done = 0;
    let mut failed = 0;
    let mut first_err = None;
    for (path, removed) in &removal.each {
        let ok = match removed {
            Removed::Gone => {
                done += 1;
                true
            }
            Removed::Failed(err) => {
                failed += 1;
                first_err.get_or_insert_with(|| fs_error_message(err, path));
                false
            }
            Removed::Stopped { partly: true } => false,
            Removed::Stopped { partly: false } => continue,
        };
        let from = Some(pane_place(&hosts, path));
        changes.push(crate::human_log::Change::new(op.name(), from, None, ok));
    }
    let what = tf!("Deleted {done} item(s)", "{done} 件を削除");
    app.record_done(op, what, Vec::new(), hosts, changes);
    let _ = app.left.refresh();
    let _ = app.right.refresh();
    app.panes_reread();
    let (ok, text) = if removal.cancelled {
        (false, host_cancel_message(&removal, done, failed))
    } else {
        removal_message(DeleteKind::Permanent, done, failed, first_err)
    };
    match ok {
        true => app.notify_info(text),
        false => app.notify_error(text),
    }
    crate::task::Ended::new(removal.cancelled, done, failed, 0)
}

/// Status line text for a deletion for good stopped with `Esc`:
/// `Delete cancelled (deleted 1 item(s), removed 120/3400 entries)`.
fn host_cancel_message(removal: &Removal, done: usize, failed: usize) -> String {
    if removal.removed == 0 && done == 0 {
        return Tr::new(
            "Delete cancelled; nothing was deleted",
            "削除をやめた（何も消していない）",
        )
        .get()
        .to_string();
    }
    let (removed, total) = (removal.removed, removal.total);
    let failed = if failed > 0 {
        tf!(", failed {failed}", "・失敗 {failed}")
    } else {
        String::new()
    };
    tf!(
        "Delete cancelled (deleted {done} item(s){failed}, removed {removed}/{total} entries)",
        "削除をやめた（{done} 件を削除{failed}・{removed}/{total} 個を消した）"
    )
}

/// Trash context used by `x`.
///
/// On macOS the `NSFileManager` method is used instead of the default Finder
/// (AppleScript) method: it needs no Automation permission, is silent and does
/// not start one `osascript` per item.
pub(crate) fn trash_context() -> trash::TrashContext {
    #[cfg_attr(
        not(target_os = "macos"),
        expect(unused_mut, reason = "set only on macOS")
    )]
    let mut ctx = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        ctx.set_delete_method(DeleteMethod::NsFileManager);
    };
    ctx
}

/// Move one entry to the trash, returning a status line message on failure.
pub(crate) fn move_to_trash(ctx: &trash::TrashContext, path: &Path) -> Result<(), String> {
    // Report a missing / inaccessible entry the same way `X` does.
    std::fs::symlink_metadata(path).map_err(|e| fs_error_message(&e, path))?;
    #[cfg(test)]
    crate::undo::not_in_tests();
    ctx.delete(path).map_err(|e| trash_error_message(&e, path))
}

/// Short, single-line message for a failed move to the trash.
fn trash_error_message(err: &trash::Error, path: &Path) -> String {
    // As it is: a plan's failed step goes back to its sender
    // ([`crate::plan`]); the status line makes it harmless itself.
    let name = display_name(path);
    let reason = match err {
        trash::Error::Os { description, .. } | trash::Error::Unknown { description } => {
            short_reason(description)
        }
        #[cfg(all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        ))]
        trash::Error::FileSystem { path: p, source } => {
            return tf!(
                "Cannot move to Trash: {}",
                "ゴミ箱へ移せない: {}",
                fs_error_message(source, p)
            );
        }
        trash::Error::TargetedRoot => Tr::new(
            "cannot trash the root directory",
            "ルートフォルダはゴミ箱へ移せない",
        )
        .get()
        .to_string(),
        _ => String::new(),
    };
    if reason.is_empty() {
        tf!("Cannot move to Trash: {name}", "ゴミ箱へ移せない: {name}")
    } else {
        tf!(
            "Cannot move to Trash ({reason}): {name}",
            "ゴミ箱へ移せない ({reason}): {name}"
        )
    }
}

/// Strip the noisy prefix of a platform error description
/// (AppleScript `execution error: ...`, NSFileManager `... failed: ...`).
fn short_reason(description: &str) -> String {
    let tail = ["execution error: ", "failed: "]
        .iter()
        .filter_map(|m| description.rfind(m).map(|i| &description[i + m.len()..]))
        .min_by_key(|t| t.len())
        .unwrap_or(description);
    tail.lines().next().unwrap_or("").trim().to_string()
}

/// The name of `path` for messages, as it is: the status line makes it
/// harmless ([`crate::app::Message`]); a dialog that shows it passes it
/// through [`crate::archive::shown`] itself.
pub fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// `Copy cancelled` (the dialog's answer).
fn cancelled(transfer: &Transfer) -> Text {
    let (en, ja) = (transfer.verb_tr().en, transfer.verb_tr().ja);
    tt!("{en} cancelled", "{ja}をやめた")
}

/// Status line text for a finished removal: `(success, text)`.
fn removal_message(
    kind: DeleteKind,
    done: usize,
    failed: usize,
    first_err: Option<String>,
) -> (bool, String) {
    match (kind, first_err) {
        (DeleteKind::Normal, None) => (
            true,
            tf!("Moved {done} item(s) to Trash", "{done} 件をゴミ箱へ移動"),
        ),
        (DeleteKind::Permanent, None) => (true, tf!("Deleted {done} item(s)", "{done} 件を削除")),
        (DeleteKind::Normal, Some(first)) => (
            false,
            tf!(
                "{first} (moved {done}, failed {failed})",
                "{first} (移動 {done}・失敗 {failed})"
            ),
        ),
        (DeleteKind::Permanent, Some(first)) => (
            false,
            tf!(
                "{first} (deleted {done}, failed {failed})",
                "{first} (削除 {done}・失敗 {failed})"
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::LocalFs;
    use std::fs;

    /// Every name a [`Progress`] is told.
    struct Names(Vec<String>);

    impl Progress for Names {
        fn update(&mut self, status: &crate::progress::Status) -> bool {
            self.0.push(status.name.to_string());
            true
        }
    }

    #[test]
    fn trashing_tells_the_names_as_they_are() {
        // `kura msg state` reports them; `progress::text` makes them
        // harmless for the status line.
        let tmp = tempfile::tempdir().unwrap();
        let evil = "a\u{1b}[2Jb\u{202e}c";
        fs::write(tmp.path().join(evil), "x").unwrap();
        let bin = crate::undo::tests::FakeBin::new(&tmp.path().join("bin"));
        let mut names = Names(Vec::new());
        let out = trash_all(&bin, &[tmp.path().join(evil)], &mut names);
        assert!(!out.cancelled);
        assert_eq!(names.0, vec![evil.to_string()]);
    }

    #[test]
    fn trash_errors_are_shortened() {
        let p = Path::new("/tmp/dir/a.txt");
        let finder = trash::Error::Os {
            code: 1,
            description: "The AppleScript exited with error. stderr: 29:142: execution error: Finderでエラーが起きました: 必要なアクセス権がないため、操作は完了できません。 (-5000)\n".into(),
        };
        assert_eq!(
            trash_error_message(&finder, p),
            "Cannot move to Trash (Finderでエラーが起きました: 必要なアクセス権がないため、操作は完了できません。 (-5000)): a.txt"
        );
        let ns = trash::Error::Unknown {
            description: "While deleting '\"/tmp/dir/a.txt\"', `trashItemAtURL` failed: The file “a.txt” doesn’t exist.".into(),
        };
        assert_eq!(
            trash_error_message(&ns, p),
            "Cannot move to Trash (The file “a.txt” doesn’t exist.): a.txt"
        );
        assert_eq!(
            trash_error_message(&trash::Error::CouldNotAccess { target: "x".into() }, p),
            "Cannot move to Trash: a.txt"
        );
    }

    #[test]
    fn missing_entry_is_reported_without_touching_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("gone.txt");
        let msg = move_to_trash(&trash_context(), &missing).unwrap_err();
        assert!(msg.ends_with(": gone.txt"), "{msg}");
        assert!(!msg.contains("Trash"), "{msg}");
    }

    #[test]
    fn deleting_a_local_folder_removes_a_link_in_it_not_what_it_points_to() {
        let tmp = tempfile::tempdir().unwrap();
        let (doomed, kept) = (tmp.path().join("d"), tmp.path().join("kept"));
        fs::create_dir_all(doomed.join("sub")).unwrap();
        fs::create_dir(&kept).unwrap();
        fs::write(kept.join("precious"), "p").unwrap();
        fs::write(doomed.join("sub/f"), "f").unwrap();
        std::os::unix::fs::symlink(&kept, doomed.join("link")).unwrap();
        std::os::unix::fs::symlink(kept.join("precious"), doomed.join("flink")).unwrap();
        let removal = remove_all(
            &LocalFs,
            std::slice::from_ref(&doomed),
            &mut crate::progress::Silent,
        );
        assert!(
            matches!(removal.each[..], [(_, Removed::Gone)]),
            "{removal:?}"
        );
        assert!(!doomed.exists());
        assert_eq!(fs::read_to_string(kept.join("precious")).unwrap(), "p");
    }

    #[test]
    fn removal_messages() {
        assert_eq!(
            removal_message(DeleteKind::Normal, 3, 0, None),
            (true, "Moved 3 item(s) to Trash".to_string())
        );
        assert_eq!(
            removal_message(DeleteKind::Permanent, 2, 0, None),
            (true, "Deleted 2 item(s)".to_string())
        );
        assert_eq!(
            removal_message(DeleteKind::Normal, 1, 2, Some("boom: a".into())),
            (false, "boom: a (moved 1, failed 2)".to_string())
        );
        assert_eq!(
            removal_message(DeleteKind::Permanent, 0, 1, Some("boom: b".into())),
            (false, "boom: b (deleted 0, failed 1)".to_string())
        );
    }

    /// Paste a single entry the way `paste` does when there is no collision.
    fn paste_one(src: &Path, dst_dir: &Path) -> std::io::Result<()> {
        let item = prepare(&LocalFs, src, dst_dir, true)?.expect("has a file name");
        let mut planner = Planner::new(vec![item], dst_dir.to_path_buf());
        assert!(planner
            .next_conflict(&|p| LocalFs.exists_no_follow(p))
            .is_none());
        let mut report = execute(
            &mut Copier::within(&LocalFs),
            planner.into_steps(),
            vec![],
            false,
        );
        match report.failures.pop() {
            Some((_, e)) => Err(e),
            None => Ok(()),
        }
    }

    #[test]
    fn paste_into_same_dir_creates_numbered_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("a.txt");
        fs::write(&f, "hello").unwrap();
        paste_one(&f, tmp.path()).unwrap();
        paste_one(&f, tmp.path()).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "hello");
        let c1 = tmp.path().join("a (copy).txt");
        let c2 = tmp.path().join("a (copy 2).txt");
        assert_eq!(fs::read_to_string(c1).unwrap(), "hello");
        assert_eq!(fs::read_to_string(c2).unwrap(), "hello");
    }

    #[test]
    fn paste_same_dir_via_different_spelling_is_detected() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let f = tmp.path().join("a.txt");
        fs::write(&f, "hello").unwrap();
        let dst_dir = tmp.path().join("sub").join("..");
        paste_one(&f, &dst_dir).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "hello");
        assert!(tmp.path().join("a (copy).txt").exists());
    }

    #[test]
    fn paste_dir_into_same_dir_creates_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("dir");
        fs::create_dir(&d).unwrap();
        fs::write(d.join("f"), "x").unwrap();
        paste_one(&d, tmp.path()).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.path().join("dir (copy)/f")).unwrap(),
            "x"
        );
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
    }

    #[test]
    fn paste_dir_into_its_own_child_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("dir");
        fs::create_dir_all(d.join("sub")).unwrap();
        let err = paste_one(&d, &d.join("sub")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(!d.join("sub/dir").exists());
    }
}
