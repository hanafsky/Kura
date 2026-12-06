//! Processes and folders kura must not leave behind when it ends (#211):
//! the browsers drawing HTML files (each in a process group of its own,
//! see [`crate::document::run_with`]) and their temporary folders.
//!
//! - A running group is registered with the folder it works in
//!   ([`register`]); the entry goes when it ends ([`Registered`]).
//! - [`kill_under`] kills the groups working under a folder at once (the
//!   preview being dropped as kura exits) and refuses new ones there.
//! - [`kill_all`] kills every group and removes the registered folders:
//!   the panic hook and SIGHUP / SIGTERM ([`install_signal_handlers`]),
//!   which then restore the terminal and end kura as the signal would.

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
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    next: 0,
    groups: Vec::new(),
    dirs: Vec::new(),
    closed: Vec::new(),
});

fn lock() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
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
    if r.closed.iter().any(|c| dir.starts_with(c)) {
        drop(r);
        kill_group(pgid);
        return None;
    }
    r.next += 1;
    let id = r.next;
    r.groups.push((id, pgid, dir.to_path_buf()));
    Some(Registered(id))
}

/// Remove `dir` too if kura is killed while it exists.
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

/// Kill every registered group and remove the registered folders. Does
/// not wait for a lock held elsewhere (a panic may happen while it is).
pub fn kill_all() {
    let Ok(r) = REGISTRY.try_lock() else {
        return;
    };
    for (_, pgid, _) in &r.groups {
        kill_group(*pgid);
    }
    for (_, dir) in &r.dirs {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(unix)]
static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(unix)]
extern "C" fn on_signal(sig: libc::c_int) {
    let fd = SIGNAL_PIPE.load(std::sync::atomic::Ordering::Relaxed);
    if fd >= 0 {
        let byte = sig as u8;
        // SAFETY: write(2) is async-signal-safe; the buffer is a local.
        unsafe {
            libc::write(fd, (&byte as *const u8).cast(), 1);
        }
    }
}

/// On SIGHUP or SIGTERM: [`kill_all`], `restore` the terminal, then end
/// kura as the signal does by default. Installed once, at startup.
#[cfg(unix)]
pub fn install_signal_handlers(restore: fn()) {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: pipe(2) fills the two descriptors.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    let (read, write) = (fds[0], fds[1]);
    SIGNAL_PIPE.store(write, std::sync::atomic::Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let mut byte = 0u8;
            // SAFETY: read(2) into a local byte.
            let n = unsafe { libc::read(read, (&mut byte as *mut u8).cast(), 1) };
            if n != 1 {
                return;
            }
            kill_all();
            restore();
            let sig = libc::c_int::from(byte);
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
        // SAFETY: the handler only writes one byte to a pipe.
        unsafe {
            libc::signal(sig, on_signal as *const () as libc::sighandler_t);
        }
    }
}

#[cfg(not(unix))]
pub fn install_signal_handlers(_restore: fn()) {}

#[cfg(all(test, unix))]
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
