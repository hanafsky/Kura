//! Connecting to a host with the system's `ssh` and speaking SFTP over it
//! (`ssh -s <host> sftp`). Everything in `~/.ssh/config` (ProxyJump,
//! keys, the agent, ControlMaster, ...) is up to `ssh`.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::i18n::tf;
use crate::sftp::{SftpFs, NOT_SFTP};

/// The `ssh` arguments for an SFTP session with `host`. Like `sftp(1)`,
/// forwardings and remote commands from the configuration are turned off;
/// `--` keeps a host name from being read as an option.
pub fn ssh_args(host: &str) -> Vec<String> {
    [
        "-oForwardX11=no",
        "-oForwardAgent=no",
        "-oPermitLocalCommand=no",
        "-oClearAllForwardings=yes",
        "-oRemoteCommand=none",
        "-oRequestTTY=no",
        "-s",
        "--",
        host,
        "sftp",
    ]
    .map(String::from)
    .to_vec()
}

/// Lines `ssh` printed on its standard error. Read on a background thread
/// so that `ssh` never blocks on a full pipe and its messages do not
/// scribble over the TUI. Shown on the terminal while connecting.
#[derive(Clone)]
struct StderrLog {
    lines: Arc<Mutex<VecDeque<String>>>,
    echo: Arc<AtomicBool>,
    /// `ssh` closed its standard error (it ended).
    ended: Arc<AtomicBool>,
}

/// Lines of `ssh`'s output kept for the error message.
const KEEP_LINES: usize = 20;

impl StderrLog {
    fn start(stderr: impl io::Read + Send + 'static) -> Self {
        let log = StderrLog {
            lines: Arc::default(),
            echo: Arc::new(AtomicBool::new(true)),
            ended: Arc::default(),
        };
        let l = log.clone();
        std::thread::spawn(move || {
            for line in io::BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if l.echo.load(Ordering::Relaxed) {
                    let _ = writeln!(io::stderr(), "{line}\r");
                }
                let mut lines = l
                    .lines
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if lines.len() == KEEP_LINES {
                    lines.pop_front();
                }
                lines.push_back(line);
            }
            l.ended.store(true, Ordering::Relaxed);
        });
        log
    }

    fn lines(&self) -> Vec<String> {
        let lines = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        lines.iter().cloned().collect()
    }
}

/// Start `program` (normally `ssh`) for `host` and set up SFTP. Returns
/// the filesystem and the directory the session starts in (the remote
/// home), or the status line message for the failure. Blocks until `ssh`
/// connected or gave up; the caller hands it the terminal meanwhile.
#[expect(
    clippy::expect_used,
    reason = "the spawn above pipes stdin, stdout and stderr"
)]
pub fn connect(program: &OsStr, host: &str) -> Result<(SftpFs, PathBuf), String> {
    let mut child = Command::new(program)
        .args(ssh_args(host))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let name = program.to_string_lossy();
            match e.kind() {
                io::ErrorKind::NotFound => tf!(
                    "Cannot connect to {host}: {name} not found",
                    "{host} に接続できない: {name} が見つからない"
                ),
                _ => tf!(
                    "Cannot connect to {host}: {name}: {e}",
                    "{host} に接続できない: {name}: {e}"
                ),
            }
        })?;
    // Ctrl-C while ssh has the terminal stops ssh, not kura (both are in
    // the foreground process group). Set after the spawn, so ssh keeps
    // the default handling.
    let _ignore = IgnoreInterrupt::new();
    let log = StderrLog::start(child.stderr.take().expect("piped"));
    let stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    // Stops (and reaps) ssh on failure as well.
    let started = SftpFs::start(stdout, stdin, Some(child));
    log.echo.store(false, Ordering::Relaxed);
    started.map_err(|e| {
        // The rest of ssh's message may still be on its way: wait until
        // its standard error ends (a ControlMaster left behind may keep it
        // open, so not for long).
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while !log.ended.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        failure_message(host, &log.lines(), &e)
    })
}

/// Ignores signals (`SIGINT` by default) in kura until dropped.
pub(crate) struct IgnoreInterrupt(Vec<(libc::c_int, libc::sighandler_t)>);

impl IgnoreInterrupt {
    pub(crate) fn new() -> Self {
        Self::signals(&[libc::SIGINT])
    }

    /// Ignore each of `signals`.
    pub(crate) fn signals(signals: &[libc::c_int]) -> Self {
        IgnoreInterrupt(
            signals
                .iter()
                // SAFETY: setting a signal disposition has no memory effects.
                .map(|&sig| (sig, unsafe { libc::signal(sig, libc::SIG_IGN) }))
                .collect(),
        )
    }
}

impl Drop for IgnoreInterrupt {
    fn drop(&mut self) {
        for &(sig, saved) in self.0.iter().rev() {
            // SAFETY: restores the disposition saved by `signals`.
            unsafe {
                libc::signal(sig, saved);
            }
        }
    }
}

/// The status line message for a failed connection: what `ssh` said, made
/// shorter, or the SFTP error if it said nothing.
pub fn failure_message(host: &str, stderr: &[String], err: &io::Error) -> String {
    let prefix = tf!("Cannot connect to {host}", "{host} に接続できない");
    if err.to_string() == NOT_SFTP {
        return format!("{prefix}: {NOT_SFTP}");
    }
    let said = |s: &str| stderr.iter().any(|l| l.contains(s));
    if said("subsystem request failed") {
        return tf!(
            "{prefix}: the server has no SFTP subsystem",
            "{prefix}: サーバーに SFTP がない"
        );
    }
    if said("Could not resolve hostname") {
        return tf!("{prefix}: unknown host name", "{prefix}: 知らないホスト名");
    }
    // The last line that says something (ssh ends with "Connection
    // closed" after the actual reason).
    let line = stderr
        .iter()
        .rev()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .find(|l| !l.starts_with("Connection closed") && !l.starts_with("Warning:"));
    match line {
        Some(l) => format!("{prefix}: {}", shorten(l)),
        None => {
            let err = err.to_string();
            let reason = crate::sftp::localized(&err).unwrap_or(&err);
            format!("{prefix}: {reason}")
        }
    }
}

/// Drop the parts of an ssh message that repeat what the user knows:
/// `ssh: `, `connect to host x port 22: `, `user@host: `.
fn shorten(line: &str) -> &str {
    let line = line.strip_prefix("ssh: ").unwrap_or(line);
    if let Some(i) = line.find(": ") {
        let head = &line[..i];
        if head.starts_with("connect to host ") || (head.contains('@') && !head.contains(' ')) {
            return &line[i + 2..];
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The disposition of `sig`, read without changing it.
    fn disposition(sig: libc::c_int) -> libc::sighandler_t {
        // SAFETY: a null new action only reads the current one.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(sig, std::ptr::null(), &raw mut old);
            old.sa_sigaction
        }
    }

    #[test]
    fn signals_are_ignored_until_dropped() {
        // SIGQUIT: no other test changes it.
        let before = disposition(libc::SIGQUIT);
        {
            let _ignore = IgnoreInterrupt::signals(&[libc::SIGQUIT]);
            assert_eq!(disposition(libc::SIGQUIT), libc::SIG_IGN);
            // SAFETY: ignored here, so it does nothing.
            unsafe {
                libc::raise(libc::SIGQUIT);
            }
        }
        assert_eq!(disposition(libc::SIGQUIT), before);
    }
    use std::path::Path;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(std::string::ToString::to_string).collect()
    }

    fn closed() -> io::Error {
        io::Error::new(io::ErrorKind::ConnectionAborted, "Connection closed")
    }

    #[test]
    fn ssh_is_asked_for_the_sftp_subsystem_without_forwardings() {
        let args = ssh_args("-oProxyCommand=x");
        let n = args.len();
        assert_eq!(args[n - 4..], ["-s", "--", "-oProxyCommand=x", "sftp"]);
        assert!(args.contains(&"-oClearAllForwardings=yes".to_string()));
    }

    #[test]
    fn failure_messages_say_what_went_wrong() {
        let msg = |stderr: &[&str], err: io::Error| failure_message("web", &lines(stderr), &err);
        assert_eq!(
            msg(
                &["ssh: Could not resolve hostname web: nodename nor servname provided"],
                closed()
            ),
            "Cannot connect to web: unknown host name"
        );
        assert_eq!(
            msg(
                &["u@web.example.com: Permission denied (publickey,password)."],
                closed()
            ),
            "Cannot connect to web: Permission denied (publickey,password)."
        );
        assert_eq!(
            msg(
                &["subsystem request failed on channel 0", "Connection closed"],
                closed()
            ),
            "Cannot connect to web: the server has no SFTP subsystem"
        );
        assert_eq!(
            msg(
                &["ssh: connect to host web port 22: Connection refused"],
                closed()
            ),
            "Cannot connect to web: Connection refused"
        );
        assert_eq!(
            msg(&[], closed()),
            "Cannot connect to web: Connection closed"
        );
        assert_eq!(
            msg(&[], io::Error::new(io::ErrorKind::InvalidData, NOT_SFTP)),
            format!("Cannot connect to web: {NOT_SFTP}")
        );
    }

    /// A stand-in for `ssh` that runs `script` with `sh` (the arguments
    /// are ignored).
    fn fake_ssh(dir: &Path, script: &str) -> PathBuf {
        let path = dir.join("fake-ssh");
        crate::document::tests::write_script(&path, script);
        path
    }

    #[test]
    fn connect_reports_what_ssh_printed() {
        let tmp = tempfile::tempdir().unwrap();
        let ssh = fake_ssh(
            tmp.path(),
            "echo 'ssh: Could not resolve hostname nohost: unknown' >&2; exit 255",
        );
        let err = connect(ssh.as_os_str(), "nohost").err().unwrap();
        assert_eq!(err, "Cannot connect to nohost: unknown host name");
    }

    #[test]
    fn connect_reports_a_missing_ssh() {
        let err = connect(OsStr::new("/nonexistent/ssh"), "web")
            .err()
            .unwrap();
        assert_eq!(err, "Cannot connect to web: /nonexistent/ssh not found");
    }

    #[test]
    fn connect_speaks_sftp_through_the_program() {
        let server = [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists());
        let Some(server) = server else {
            eprintln!("sftp-server not found; skipping");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("f"), "x").unwrap();
        let ssh = fake_ssh(
            &root,
            &format!(
                "echo 'banner on stderr' >&2; exec {server} -d '{}'",
                root.display()
            ),
        );
        let (fs, home) = connect(ssh.as_os_str(), "web").unwrap();
        assert_eq!(home, root);
        use crate::vfs::Fs;
        let names: Vec<_> = fs
            .read_dir(&home)
            .unwrap()
            .iter()
            .map(|e| e.file_name().to_os_string())
            .collect();
        assert!(names.contains(&"f".into()), "{names:?}");
    }
}
