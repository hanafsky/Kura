//! Test helpers for Unix sockets: tests that need one are skipped, with
//! the reason on stderr, where the environment forbids it, such as an agent
//! sandbox with a read-only `/tmp` or without socket creation.
//!
//! Only these two setup steps may skip a test, and only for the errors in
//! [`may_skip`]; any other failure still fails the test.

use std::io::{self, Write};

use tempfile::TempDir;

/// The setup step that failed.
#[derive(Debug, Clone, Copy)]
pub enum Step {
    /// Creating the directory that holds the socket.
    CreateDir,
    /// Binding the socket.
    Bind,
}

/// Whether `err` from `step` means the environment does not allow sockets
/// (so the test is skipped) rather than a bug.
///
/// - Directory: read-only file system or permission denied. Matched by
///   kind, because `tempfile` wraps the error and drops the errno.
/// - Bind: `EPERM` or `EACCES` only.
pub fn may_skip(step: Step, err: &io::Error) -> bool {
    match step {
        Step::CreateDir => matches!(
            err.kind(),
            io::ErrorKind::ReadOnlyFilesystem | io::ErrorKind::PermissionDenied
        ),
        Step::Bind => matches!(err.raw_os_error(), Some(libc::EPERM | libc::EACCES)),
    }
}

/// `Some` on success; `None` after reporting the skip to stderr; panics on
/// any other error.
fn check<T>(step: Step, what: &str, result: io::Result<T>) -> Option<T> {
    // Straight to stderr: libtest hides `eprintln!` of passing tests.
    check_to(&mut io::stderr(), step, what, result)
}

fn check_to<T>(out: &mut dyn Write, step: Step, what: &str, result: io::Result<T>) -> Option<T> {
    match result {
        Ok(v) => Some(v),
        Err(e) if may_skip(step, &e) => {
            let thread = std::thread::current();
            let test = thread.name().unwrap_or("?");
            let _ = writeln!(out, "skipped {test}: cannot {what}: {e}");
            None
        }
        Err(e) => panic!("cannot {what}: {e}"),
    }
}

/// A new directory with a short path in `/tmp` for sockets (their paths
/// are limited to ~104 bytes, and test temp dirs can be long).
pub fn short_dir(prefix: &str) -> Option<TempDir> {
    let dir = tempfile::Builder::new().prefix(prefix).tempdir_in("/tmp");
    check(Step::CreateDir, "create a socket directory in /tmp", dir)
}

/// The result of binding a socket (`UnixListener::bind` or a server built
/// on it).
pub fn bound<T>(result: io::Result<T>) -> Option<T> {
    check(Step::Bind, "bind a Unix socket", result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sandbox_errors_skip() {
        let os = io::Error::from_raw_os_error;
        let wrapped = |kind| io::Error::new(kind, "wrapped by tempfile");
        assert!(may_skip(Step::CreateDir, &os(libc::EROFS)));
        assert!(may_skip(Step::CreateDir, &os(libc::EACCES)));
        assert!(may_skip(Step::CreateDir, &os(libc::EPERM)));
        assert!(may_skip(
            Step::CreateDir,
            &wrapped(io::ErrorKind::ReadOnlyFilesystem)
        ));
        assert!(may_skip(
            Step::CreateDir,
            &wrapped(io::ErrorKind::PermissionDenied)
        ));
        assert!(!may_skip(Step::CreateDir, &os(libc::ENOSPC)));
        assert!(!may_skip(Step::CreateDir, &os(libc::ENOENT)));

        assert!(may_skip(Step::Bind, &os(libc::EPERM)));
        assert!(may_skip(Step::Bind, &os(libc::EACCES)));
        for code in [
            libc::EROFS,
            libc::EADDRINUSE,
            libc::ENOENT,
            libc::ENAMETOOLONG,
        ] {
            assert!(!may_skip(Step::Bind, &os(code)), "{code}");
        }
        // An error kura makes itself is never mistaken for the sandbox.
        assert!(!may_skip(
            Step::Bind,
            &wrapped(io::ErrorKind::PermissionDenied)
        ));
    }

    #[test]
    fn check_passes_values_and_skips_or_panics_on_errors() {
        let mut out = Vec::new();
        assert_eq!(check_to(&mut out, Step::Bind, "bind", Ok(1)), Some(1));
        assert!(out.is_empty());
        let denied: io::Result<()> = Err(io::Error::from_raw_os_error(libc::EPERM));
        assert_eq!(check_to(&mut out, Step::Bind, "bind", denied), None);
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.starts_with(
                "skipped test_socket::tests::check_passes_values_and_skips_or_panics_on_errors: \
                 cannot bind: "
            ),
            "{out}"
        );
        let panicked = std::panic::catch_unwind(|| {
            let busy: io::Result<()> = Err(io::Error::from_raw_os_error(libc::EADDRINUSE));
            check_to(&mut Vec::new(), Step::Bind, "bind", busy)
        });
        assert!(panicked.is_err());
    }
}
