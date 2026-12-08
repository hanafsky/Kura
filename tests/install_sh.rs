//! Tests for `install.sh` (the installer at the root of the repository,
//! also served from the site).
//!
//! Nothing goes to the network: `uname`, `curl` and `wget` are stubs on a
//! PATH that holds only the tools the script needs. The stub downloaders
//! serve files from a local folder by name and log the URLs they were asked
//! for. HOME is a temporary folder. The archives hold a shell script that
//! stands in for kura.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/install.sh");

/// Real tools the script uses (and `tar` needs). `curl`, `wget`, `uname` and
/// `sysctl` are never linked: they are stubs or absent.
const TOOLS: &[&str] = &[
    "basename",
    "cat",
    "chmod",
    "cp",
    "cut",
    "gzip",
    "mkdir",
    "mktemp",
    "mv",
    "rm",
    "sed",
    "sha256sum",
    "shasum",
    "tar",
    "tr",
];

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    /// A machine that says `uname -s` = `sys`, `uname -m` = `mach`, with the
    /// given downloaders (`"curl"`, `"wget"`).
    fn new(sys: &str, mach: &str, downloaders: &[&str]) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for d in ["bin", "serve", "home"] {
            fs::create_dir(root.join(d)).unwrap();
        }
        let bin = root.join("bin");
        for tool in TOOLS {
            if let Some(real) = which(tool) {
                std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
            }
        }
        write_script(
            &bin.join("uname"),
            &format!("#!/bin/sh\ncase \"$1\" in -s) echo '{sys}' ;; -m) echo '{mach}' ;; esac\n"),
        );
        let serve = root.join("serve");
        let log = root.join("urls.txt");
        // Both stubs: the last argument is the URL, the file after -o / -O
        // is the output.
        let body = |flag: &str| {
            format!(
                "#!/bin/sh\nout=\nwhile [ $# -gt 1 ]; do\n  if [ \"$1\" = {flag} ]; then out=$2; shift; fi\n  shift\ndone\n\
                 printf '%s\\n' \"$1\" >> '{log}'\nname=${{1##*/}}\n\
                 [ -f '{serve}'/\"$name\" ] || exit 22\ncat '{serve}'/\"$name\" > \"$out\"\n",
                log = log.display(),
                serve = serve.display(),
            )
        };
        for d in downloaders {
            let flag = if *d == "curl" { "-o" } else { "-O" };
            write_script(&bin.join(d), &body(flag));
        }
        Env { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn home(&self) -> PathBuf {
        self.root().join("home")
    }

    fn installed(&self) -> PathBuf {
        self.home().join(".local/bin/kura")
    }

    /// Put `kura-<target>.tar.gz` and its `.sha256` where the stubs serve
    /// them. The kura in it prints `version` (or fails, with `runs = false`).
    fn release(&self, target: &str, version: &str, runs: bool) -> PathBuf {
        let archive = make_archive(&self.root().join("build"), target, version, runs);
        let served = self.root().join("serve").join(archive.file_name().unwrap());
        fs::copy(&archive, &served).unwrap();
        fs::write(
            served.with_extension("gz.sha256"),
            format!(
                "{}  {}\n",
                sha256(&served),
                served.file_name().unwrap().to_str().unwrap()
            ),
        )
        .unwrap();
        served
    }

    fn urls(&self) -> Vec<String> {
        fs::read_to_string(self.root().join("urls.txt"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn run(&self, args: &[&str], vars: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(SCRIPT)
            .args(args)
            .env_clear()
            .env("HOME", self.home())
            .env("PATH", self.root().join("bin"))
            .current_dir(self.root());
        for (k, v) in vars {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }
}

fn which(tool: &str) -> Option<PathBuf> {
    [
        "/usr/bin",
        "/bin",
        "/usr/local/bin",
        "/opt/homebrew/bin",
        "/usr/sbin",
    ]
    .iter()
    .map(|d| Path::new(d).join(tool))
    .find(|p| p.is_file())
}

fn write_script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn make_archive(build: &Path, target: &str, version: &str, runs: bool) -> PathBuf {
    let name = format!("kura-{target}");
    let inner = build.join(&name);
    fs::create_dir_all(&inner).unwrap();
    let body = if runs {
        format!("#!/bin/sh\necho 'kura {version}'\n")
    } else {
        "#!/bin/sh\nexit 126\n".to_string()
    };
    write_script(&inner.join("kura"), &body);
    let archive = build.join(format!("{name}.tar.gz"));
    let ok = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(build)
        .arg(&name)
        .status()
        .unwrap()
        .success();
    assert!(ok, "tar");
    archive
}

fn sha256(path: &Path) -> String {
    let out = if which("sha256sum").is_some() {
        Command::new("sha256sum").arg(path).output().unwrap()
    } else {
        Command::new("shasum")
            .args(["-a", "256"])
            .arg(path)
            .output()
            .unwrap()
    };
    String::from_utf8(out.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn version_of(bin: &Path) -> String {
    let out = Command::new(bin).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

const GH: &str = "https://github.com/hanafsky/Kura/releases";

#[test]
fn linux_x86_64_gets_the_latest_musl_build_into_local_bin() {
    let env = Env::new("Linux", "x86_64", &["curl", "wget"]);
    env.release("x86_64-unknown-linux-musl", "9.9.9", true);
    let out = env.run(&[], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(version_of(&env.installed()), "kura 9.9.9");
    assert_eq!(
        env.urls(),
        [
            format!("{GH}/latest/download/kura-x86_64-unknown-linux-musl.tar.gz"),
            format!("{GH}/latest/download/kura-x86_64-unknown-linux-musl.tar.gz.sha256"),
        ]
    );
    let t = text(&out);
    assert!(t.contains("checksum OK"), "{t}");
    // ~/.local/bin is not on this PATH: say how to add it
    assert!(t.contains("is not on your PATH"), "{t}");
    assert!(t.contains("export PATH="), "{t}");
}

#[test]
fn macos_arm64_with_a_fixed_version() {
    let env = Env::new("Darwin", "arm64", &["curl"]);
    env.release("aarch64-apple-darwin", "1.5.0", true);
    let out = env.run(&[], &[("KURA_VERSION", "v1.5.0")]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(version_of(&env.installed()), "kura 1.5.0");
    assert_eq!(
        env.urls()[0],
        format!("{GH}/download/v1.5.0/kura-aarch64-apple-darwin.tar.gz")
    );

    // without the v, the tag is the same
    let out = env.run(&[], &[("KURA_VERSION", "1.5.0")]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        env.urls()[2],
        format!("{GH}/download/v1.5.0/kura-aarch64-apple-darwin.tar.gz")
    );
}

/// `uname -s` / `uname -m` of `sys` / `mach` install `target`. One test
/// each (below), so that the runs of the script go side by side.
fn picks_its_target(sys: &str, mach: &str, target: &str) {
    let env = Env::new(sys, mach, &["curl"]);
    env.release(target, "9.9.9", true);
    let out = env.run(&[], &[]);
    assert!(out.status.success(), "{sys} {mach}: {}", text(&out));
    assert!(
        env.urls()[0].ends_with(&format!("/kura-{target}.tar.gz")),
        "{:?}",
        env.urls()
    );
}

#[test]
fn macos_intel_picks_its_target() {
    picks_its_target("Darwin", "x86_64", "x86_64-apple-darwin");
}

#[test]
fn linux_aarch64_picks_its_target() {
    picks_its_target("Linux", "aarch64", "aarch64-unknown-linux-musl");
}

#[test]
fn linux_arm64_picks_its_target() {
    picks_its_target("Linux", "arm64", "aarch64-unknown-linux-musl");
}

#[test]
fn linux_amd64_picks_its_target() {
    picks_its_target("Linux", "amd64", "x86_64-unknown-linux-musl");
}

#[test]
fn wget_is_used_without_curl() {
    let env = Env::new("Linux", "aarch64", &["wget"]);
    env.release("aarch64-unknown-linux-musl", "9.9.9", true);
    let out = env.run(&[], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(version_of(&env.installed()), "kura 9.9.9");
    assert_eq!(env.urls().len(), 2);
}

#[test]
fn without_curl_or_wget_it_points_to_file() {
    let env = Env::new("Linux", "x86_64", &[]);
    let out = env.run(&[], &[]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("neither curl nor wget"),
        "{}",
        text(&out)
    );
    assert!(text(&out).contains("--file"), "{}", text(&out));
    assert!(!env.installed().exists());
}

#[test]
fn unsupported_systems_stop_with_a_clear_message() {
    for (sys, mach, says) in [
        ("Linux", "armv7l", "no kura build for Linux armv7l"),
        ("FreeBSD", "amd64", "no kura build for FreeBSD amd64"),
        ("MINGW64_NT-10.0", "x86_64", "inside WSL2"),
    ] {
        let env = Env::new(sys, mach, &["curl"]);
        let out = env.run(&[], &[]);
        assert!(!out.status.success(), "{sys} {mach}");
        assert!(text(&out).contains(says), "{sys} {mach}: {}", text(&out));
        assert!(env.urls().is_empty(), "nothing is downloaded");
        assert!(!env.installed().exists());
    }
}

#[test]
fn a_wrong_checksum_installs_nothing() {
    let env = Env::new("Linux", "x86_64", &["curl"]);
    let served = env.release("x86_64-unknown-linux-musl", "9.9.9", true);
    let sum = served.with_extension("gz.sha256");
    fs::write(&sum, format!("{}  x\n", "0".repeat(64))).unwrap();
    // an older kura is already there and stays
    fs::create_dir_all(env.installed().parent().unwrap()).unwrap();
    write_script(&env.installed(), "#!/bin/sh\necho 'kura 0.1.0'\n");

    let out = env.run(&[], &[]);
    assert!(!out.status.success());
    assert!(text(&out).contains("checksum mismatch"), "{}", text(&out));
    assert_eq!(version_of(&env.installed()), "kura 0.1.0");
}

#[test]
fn a_missing_checksum_file_stops_the_download() {
    let env = Env::new("Linux", "x86_64", &["curl"]);
    let served = env.release("x86_64-unknown-linux-musl", "9.9.9", true);
    fs::remove_file(served.with_extension("gz.sha256")).unwrap();
    let out = env.run(&[], &[]);
    assert!(!out.status.success());
    assert!(text(&out).contains("could not download"), "{}", text(&out));
    assert!(!env.installed().exists());
}

#[test]
fn offline_file_with_its_checksum_into_a_chosen_folder() {
    // no downloader at all: a server without internet
    let env = Env::new("Linux", "x86_64", &[]);
    let served = env.release("x86_64-unknown-linux-musl", "9.9.9", true);
    let carried = env.root().join("carried");
    fs::create_dir(&carried).unwrap();
    let archive = carried.join("kura-x86_64-unknown-linux-musl.tar.gz");
    fs::copy(&served, &archive).unwrap();
    fs::copy(
        served.with_extension("gz.sha256"),
        archive.with_extension("gz.sha256"),
    )
    .unwrap();
    let dest = env.root().join("opt/kura/bin");

    let out = env.run(
        &["--file", archive.to_str().unwrap()],
        &[
            ("KURA_INSTALL_DIR", dest.to_str().unwrap()),
            (
                "PATH",
                &format!("{}:{}", env.root().join("bin").display(), dest.display()),
            ),
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("checksum OK"), "{}", text(&out));
    assert!(!text(&out).contains("not on your PATH"), "{}", text(&out));
    assert_eq!(version_of(&dest.join("kura")), "kura 9.9.9");
    assert!(!env.installed().exists());
    // nothing left behind next to it
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
}

#[test]
fn offline_file_without_a_checksum_says_so() {
    let env = Env::new("Linux", "x86_64", &[]);
    let archive = make_archive(
        &env.root().join("build"),
        "x86_64-unknown-linux-musl",
        "9.9.9",
        true,
    );
    let out = env.run(&[&format!("--file={}", archive.display())], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("the checksum is not checked"),
        "{}",
        text(&out)
    );
    assert_eq!(version_of(&env.installed()), "kura 9.9.9");
}

#[test]
fn offline_file_with_a_wrong_checksum_installs_nothing() {
    let env = Env::new("Linux", "x86_64", &[]);
    let archive = make_archive(
        &env.root().join("build"),
        "x86_64-unknown-linux-musl",
        "9.9.9",
        true,
    );
    fs::write(
        archive.with_extension("gz.sha256"),
        format!("{}  x\n", "a".repeat(64)),
    )
    .unwrap();
    let out = env.run(&["--file", archive.to_str().unwrap()], &[]);
    assert!(!out.status.success());
    assert!(text(&out).contains("checksum mismatch"), "{}", text(&out));
    assert!(!env.installed().exists());
}

#[test]
fn an_archive_that_does_not_run_here_replaces_nothing() {
    let env = Env::new("Linux", "x86_64", &[]);
    let archive = make_archive(
        &env.root().join("build"),
        "aarch64-unknown-linux-musl",
        "9.9.9",
        false,
    );
    fs::create_dir_all(env.installed().parent().unwrap()).unwrap();
    write_script(&env.installed(), "#!/bin/sh\necho 'kura 0.1.0'\n");
    let out = env.run(&["--file", archive.to_str().unwrap()], &[]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("does not run on this machine"),
        "{}",
        text(&out)
    );
    assert_eq!(version_of(&env.installed()), "kura 0.1.0");
    assert_eq!(
        fs::read_dir(env.installed().parent().unwrap())
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn a_mirror_replaces_the_github_releases() {
    let env = Env::new("Linux", "x86_64", &["curl"]);
    env.release("x86_64-unknown-linux-musl", "9.9.9", true);
    let out = env.run(
        &[],
        &[("KURA_DOWNLOAD_URL", "https://mirror.example/kura/")],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        env.urls()[0],
        "https://mirror.example/kura/latest/download/kura-x86_64-unknown-linux-musl.tar.gz"
    );
}

#[test]
fn the_script_is_posix_sh_wrapped_in_main() {
    let s = fs::read_to_string(SCRIPT).unwrap();
    assert!(s.starts_with("#!/bin/sh\n"));
    assert!(s.contains("\nset -eu\n"));
    // the last line runs everything: a download cut off halfway does nothing
    assert_eq!(s.trim_end().lines().last(), Some("main \"$@\""));
    for bashism in ["[[", "function ", "local ", "$'", "<<<", "pipefail"] {
        assert!(!s.contains(bashism), "{bashism}");
    }
    for sh in ["/bin/sh", "/bin/dash", "/usr/bin/dash"] {
        if Path::new(sh).exists() {
            let ok = Command::new(sh)
                .arg("-n")
                .arg(SCRIPT)
                .status()
                .unwrap()
                .success();
            assert!(ok, "{sh} -n");
        }
    }
}
