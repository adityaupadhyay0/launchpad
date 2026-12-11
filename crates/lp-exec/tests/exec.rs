#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_exec::*;
use std::path::Path;
use std::process::Command;

fn policy(programs: &[&str], timeout_ms: u64, max: usize) -> ExecPolicy {
    let mut p = ExecPolicy::dev_default();
    p.allowed_programs = programs.iter().map(|s| s.to_string()).collect();
    p.limits = Limits {
        timeout_ms,
        max_output_bytes: max,
    };
    p
}

/// A shell command that prints `[<CARGO_MANIFEST_DIR or placeholder>][<LP_VISIBLE>]`.
fn env_probe() -> CommandSpec {
    let mut c = if cfg!(windows) {
        CommandSpec::new("cmd", &["/C", "echo [%CARGO_MANIFEST_DIR%][%LP_VISIBLE%]"])
    } else {
        CommandSpec::new(
            "sh",
            &[
                "-c",
                "echo \"[${CARGO_MANIFEST_DIR:-%CARGO_MANIFEST_DIR%}][${LP_VISIBLE}]\"",
            ],
        )
    };
    c.env.push(("LP_VISIBLE".into(), "1".into()));
    c
}

/// A command that runs for about four seconds.
fn slow() -> CommandSpec {
    if cfg!(windows) {
        CommandSpec::new("ping", &["-n", "5", "127.0.0.1"])
    } else {
        CommandSpec::new("sleep", &["4"])
    }
}

#[test]
fn dev_default_is_sensible() {
    let p = ExecPolicy::dev_default();
    for prog in ["cargo", "git", "npm", "pytest", "go"] {
        assert!(p.allowed_programs.iter().any(|a| a == prog), "{prog}");
    }
    assert!(p.env_passthrough.iter().any(|v| v == "PATH"));
    assert_eq!(
        p.limits,
        Limits {
            timeout_ms: 600_000,
            max_output_bytes: 1 << 20
        }
    );
}

#[test]
fn runs_allowed_program_and_reports_exit_codes() {
    let d = tempfile::tempdir().unwrap();
    let s = Sandbox::new(d.path(), policy(&["git"], 30_000, 1 << 20)).unwrap();
    let ok = s.run(&CommandSpec::new("git", &["--version"])).unwrap();
    assert!(ok.success(), "{ok:?}");
    assert!(ok.stdout.starts_with("git version"));
    let bad = s
        .run(&CommandSpec::new("git", &["definitely-not-a-command"]))
        .unwrap();
    assert_eq!(bad.exit_code, Some(1));
    assert!(!bad.success());
    assert!(!bad.timed_out);
}

#[test]
fn program_names_are_checked() {
    let d = tempfile::tempdir().unwrap();
    let s = Sandbox::new(d.path(), policy(&["git"], 30_000, 1 << 20)).unwrap();
    assert!(matches!(
        s.run(&CommandSpec::new("curl", &["x"])),
        Err(ExecError::NotAllowed(_))
    ));
    assert!(matches!(
        s.run(&CommandSpec::new("/usr/bin/git", &[])),
        Err(ExecError::NotAllowed(_))
    ));
    assert!(matches!(
        s.run(&CommandSpec::new("bin\\git", &[])),
        Err(ExecError::NotAllowed(_))
    ));
    // Allowed by stem, case-insensitively (it may still fail to spawn where `GIT.exe` does not exist).
    assert!(!matches!(
        s.run(&CommandSpec::new("GIT.exe", &["--version"])),
        Err(ExecError::NotAllowed(_))
    ));
}

#[test]
fn working_directory_cannot_escape() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("sub")).unwrap();
    let s = Sandbox::new(d.path(), policy(&["git"], 30_000, 1 << 20)).unwrap();
    for cwd in ["..", "sub/../..", "/tmp", "C:\\Windows"] {
        let mut c = CommandSpec::new("git", &["--version"]);
        c.cwd = cwd.into();
        assert!(
            matches!(s.run(&c), Err(ExecError::EscapesSandbox(_))),
            "{cwd}"
        );
    }
    let mut c = CommandSpec::new("git", &["--version"]);
    c.cwd = "sub".into();
    assert!(s.run(&c).unwrap().success());
}

#[test]
fn environment_is_scrubbed() {
    assert!(
        std::env::var("CARGO_MANIFEST_DIR").is_ok(),
        "cargo sets this for tests"
    );
    let d = tempfile::tempdir().unwrap();
    let s = Sandbox::new(d.path(), policy(&["cmd", "sh"], 30_000, 1 << 20)).unwrap();
    let out = s.run(&env_probe()).unwrap();
    assert!(out.success(), "{out:?}");
    assert_eq!(out.stdout.trim(), "[%CARGO_MANIFEST_DIR%][1]");
}

#[test]
fn timeout_kills_the_process() {
    let d = tempfile::tempdir().unwrap();
    let s = Sandbox::new(d.path(), policy(&["ping", "sleep"], 500, 1 << 20)).unwrap();
    let out = s.run(&slow()).unwrap();
    assert!(out.timed_out);
    assert_eq!(out.exit_code, None);
    assert!(
        out.duration_ms < 3_000,
        "killed promptly: {}",
        out.duration_ms
    );
}

#[test]
fn output_is_capped() {
    let d = tempfile::tempdir().unwrap();
    let s = Sandbox::new(d.path(), policy(&["git"], 30_000, 64)).unwrap();
    let out = s.run(&CommandSpec::new("git", &["help", "-a"])).unwrap();
    assert!(out.truncated);
    assert!(out.stdout.len() <= 64);
    assert!(out.success(), "the process still finishes normally");
}

#[test]
fn capabilities_are_honest() {
    let d = tempfile::tempdir().unwrap();
    let s = Sandbox::new(d.path(), ExecPolicy::dev_default()).unwrap();
    assert_eq!(
        s.capabilities(),
        Capabilities {
            cwd_scoped: true,
            env_scrubbed: true,
            network_isolated: false,
            filesystem_isolated: false
        }
    );
    assert!(matches!(
        Sandbox::new(d.path().join("missing"), ExecPolicy::dev_default()),
        Err(ExecError::BadRoot(_))
    ));
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn worktrees_are_isolated_copies() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "v1\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    std::fs::write(repo.join("a.txt"), "v2-uncommitted\n").unwrap();

    let wt = d.path().join("wt");
    let got = worktree_add(&repo, "HEAD", &wt).unwrap();
    assert_eq!(got, wt);
    assert_eq!(
        std::fs::read_to_string(wt.join("a.txt")).unwrap().trim(),
        "v1",
        "committed state, not the dirty file"
    );
    assert!(
        worktree_add(&repo, "HEAD", &wt).is_err(),
        "dest must not exist"
    );
    worktree_remove(&repo, &wt).unwrap();
    assert!(!wt.exists());
    assert!(matches!(
        worktree_add(&repo, "no-such-rev", &d.path().join("wt2")),
        Err(ExecError::Git(_))
    ));
}

/// The child exits only when killed; its own child keeps the output pipes open for ~20 s.
/// Killing only the direct child would leave `run` waiting on the pipes until then.
#[test]
fn timeout_kills_the_whole_process_tree() {
    let d = tempfile::tempdir().unwrap();
    let s = Sandbox::new(d.path(), policy(&["cmd", "sh"], 500, 1 << 20)).unwrap();
    let spec = if cfg!(windows) {
        CommandSpec::new("cmd", &["/C", "ping -n 20 127.0.0.1 & echo done"])
    } else {
        CommandSpec::new("sh", &["-c", "sleep 20; echo done"])
    };
    let started = std::time::Instant::now();
    let out = s.run(&spec).unwrap();
    assert!(out.timed_out);
    assert_eq!(out.exit_code, None);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(8),
        "run returned only after {:?}",
        started.elapsed()
    );
}
