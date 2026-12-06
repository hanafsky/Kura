//! Processes and folders kura must not leave behind when it ends (#211):
//! the browsers drawing HTML files (each in a process group of its own,
//! see [`crate::document::run_with`] and [`crate::html`]) and their
//! temporary folders.
//!
//! - A running group is registered with the folder it works in
//!   ([`register`]); the entry goes when it ends ([`Registered`]).
//! - [`kill_under`] kills the groups working under a folder at once (the
//!   preview being dropped as kura exits) and refuses new ones there.
//! - [`kill_all`] kills every group and removes the registered folders
//!   and files (kura's socket): the panic hook and SIGHUP / SIGTERM
//!   ([`install_signal_handlers`]), which then restore the terminal and
//!   end kura as the signal would. From then on a group registered is
//!   killed at once.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

struct Registry {
    next: u64,
    /// Running process groups and the folder each works in.
    groups: Vec<(u64, i32, PathBuf)>,
    /// Folders to remove when kura is killed (temporary profiles, the
    /// preview's session folder).
    dirs: Vec<(u64, PathBuf)>,
    /// Folders no group may start in any more ([`kill_under`]).
    closed: Vec<PathBuf>,
    /// kura is ending ([`kill_all`]): no group may start.
    ending: bool,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    next: 0,
    groups: Vec::new(),
    dirs: Vec::new(),
    closed: Vec::new(),
    ending: false,
});

fn lock() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Kill the process group `pgid` (made by `process_group(0)`).
pub fn kill_group(pgid: i32) {
    #[cfg(unix)]
    if pgid > 0 {
        // SAFETY: kill(2) with a negative pid signals that process group.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = pgid;
}

/// An entry of the registry, removed when dropped.
pub struct Registered(u64);

impl Drop for Registered {
    fn drop(&mut self) {
        let mut r = lock();
        r.groups.retain(|(id, ..)| *id != self.0);
        r.dirs.retain(|(id, _)| *id != self.0);
    }
}

/// Register the running process group `pgid`, working in `dir`. None when
/// `dir` is closed ([`kill_under`]): the group is killed at once then.
pub fn register(pgid: i32, dir: &Path) -> Option<Registered> {
    let mut r = lock();
    if r.ending || r.closed.iter().any(|c| dir.starts_with(c)) {
        drop(r);
        kill_group(pgid);
        return None;
    }
    r.next += 1;
    let id = r.next;
    r.groups.push((id, pgid, dir.to_path_buf()));
    Some(Registered(id))
}

/// Remove `dir` (a folder or a file) too if kura is killed while it
/// exists.
pub fn remove_on_kill(dir: &Path) -> Registered {
    let mut r = lock();
    r.next += 1;
    let id = r.next;
    r.dirs.push((id, dir.to_path_buf()));
    Registered(id)
}

/// Kill the groups working under `dir` now, and every group that starts
/// there later.
pub fn kill_under(dir: &Path) {
    let mut r = lock();
    r.closed.push(dir.to_path_buf());
    for (_, pgid, d) in &r.groups {
        if d.starts_with(dir) {
            kill_group(*pgid);
        }
    }
}

/// Kill every registered group, and every one registered later, and
/// remove the registered folders and files. Waits a little for a lock
/// held elsewhere, not for ever (a panic may happen while it is held).
pub fn kill_all() {
    let start = std::time::Instant::now();
    let mut r = loop {
        match REGISTRY.try_lock() {
            Ok(r) => break r,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                if start.elapsed() > std::time::Duration::from_millis(500) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    };
    r.ending = true;
    for (_, pgid, _) in &r.groups {
        kill_group(*pgid);
    }
    for (_, path) in &r.dirs {
        let removed = if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        let _ = removed;
    }
}

#[cfg(unix)]
static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(unix)]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "signal numbers are small and positive"
)]
extern "C" fn on_signal(sig: libc::c_int) {
    let fd = SIGNAL_PIPE.load(std::sync::atomic::Ordering::Relaxed);
    if fd >= 0 {
        let byte = sig as u8;
        // SAFETY: write(2) is async-signal-safe; the buffer is a local.
        unsafe {
            libc::write(fd, (&raw const byte).cast(), 1);
        }
    }
}

/// On SIGHUP or SIGTERM: [`kill_all`], `restore` the terminal, then end
/// kura as the signal does by default. Installed once, at startup.
#[cfg(unix)]
pub fn install_signal_handlers(restore: fn()) {
    let mut fds: [libc::c_int; 2] = [0; 2];
    // SAFETY: pipe(2) fills the two descriptors.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    let (read, write) = (fds[0], fds[1]);
    // Not inherited by the programs kura runs (the browser, an editor):
    // one writing to it would end kura.
    for fd in fds {
        // SAFETY: fcntl(2) on the descriptors just made.
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    SIGNAL_PIPE.store(write, std::sync::atomic::Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let sig = loop {
                let mut byte = 0u8;
                // SAFETY: read(2) into a local byte.
                let n = unsafe { libc::read(read, (&raw mut byte).cast(), 1) };
                if n != 1 {
                    return;
                }
                let sig = libc::c_int::from(byte);
                if sig == libc::SIGHUP || sig == libc::SIGTERM {
                    break sig;
                }
            };
            kill_all();
            restore();
            // SAFETY: back to the default action, then raised again.
            unsafe {
                libc::signal(sig, libc::SIG_DFL);
                libc::raise(sig);
            }
        });
    if spawned.is_err() {
        return;
    }
    for sig in [libc::SIGHUP, libc::SIGTERM] {
        if ignored(sig) {
            // `nohup kura`: left ignored.
            continue;
        }
        // SAFETY: the handler only writes one byte to a pipe.
        unsafe {
            libc::signal(sig, on_signal as *const () as libc::sighandler_t);
        }
    }
}

/// Whether `sig` is ignored (as `nohup` sets SIGHUP).
#[cfg(unix)]
fn ignored(sig: libc::c_int) -> bool {
    // SAFETY: sigaction(2) with a null new action only reads the current
    // one into a zeroed struct.
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(sig, std::ptr::null(), &raw mut old) == 0
            && old.sa_sigaction == libc::SIG_IGN
    }
}

#[cfg(not(unix))]
pub fn install_signal_handlers(_restore: fn()) {}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::document::tests::write_script;
    use std::time::{Duration, Instant};

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists. A zombie
        // (killed, not reaped yet) counts as gone.
        let exists = unsafe { libc::kill(pid, 0) == 0 };
        exists
            && std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .is_ok_and(|o| !String::from_utf8_lossy(&o.stdout).trim().starts_with('Z'))
    }

    #[test]
    fn an_ignored_signal_is_told() {
        // SIGUSR2: no other test uses it.
        // SAFETY: only `SIG_IGN`, `SIG_DFL` and the disposition from before are
        // installed, so no handler runs Rust code; no other test uses SIGUSR2.
        unsafe {
            let before = libc::signal(libc::SIGUSR2, libc::SIG_IGN);
            assert!(ignored(libc::SIGUSR2));
            libc::signal(libc::SIGUSR2, libc::SIG_DFL);
            assert!(!ignored(libc::SIGUSR2));
            libc::signal(libc::SIGUSR2, before);
        }
    }

    #[test]
    fn killing_a_folder_stops_its_groups_now_and_later() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cache");
        std::fs::create_dir(&dir).unwrap();
        let script = tmp.path().join("busy");
        let pids = tmp.path().join("pids");
        write_script(
            &script,
            &format!("sleep 30 &\necho $! > '{}'\nwait", pids.display()),
        );
        let run = || {
            use std::os::unix::process::CommandExt;
            std::process::Command::new(&script)
                .process_group(0)
                .spawn()
                .unwrap()
        };
        let mut child = run();
        let start = Instant::now();
        while !pids.exists() || std::fs::read_to_string(&pids).unwrap().trim().is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        let grandchild: i32 = std::fs::read_to_string(&pids)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let entry = register(child.id() as i32, &dir.join("html-1/profile"));
        assert!(entry.is_some());
        kill_under(&dir);
        child.wait().unwrap();
        let start = Instant::now();
        while alive(grandchild) && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(grandchild), "the helper is left running");
        // A group starting there afterwards is killed at once.
        let mut late = run();
        assert!(register(late.id() as i32, &dir.join("x")).is_none());
        late.wait().unwrap();
    }
}
