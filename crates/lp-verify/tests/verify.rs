#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::Actor;
use lp_exec::{CommandSpec, ExecPolicy};
use lp_verify::*;
use std::fs;
use std::path::Path;
use std::process::Command;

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
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

const TESTS_V1: &str =
    "#[test]\nfn a() { assert_eq!(1, 1); }\n\n#[test]\nfn b() { assert!(true); assert!(true); }\n";
const TESTS_WEAKER: &str = "#[test]\nfn a() { assert_eq!(1, 1); }\n";

/// main: src/lib.rs, tests/it.rs, tests/old.rs, docs/a.md, CHANGELOG.md
/// branch "change": modifies src/lib.rs, weakens tests/it.rs, deletes tests/old.rs,
/// renames docs/a.md -> docs/b.md, adds scripts/x.sh
fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    write(r, "src/lib.rs", "pub fn f() -> u8 { 1 }\n");
    write(r, "tests/it.rs", TESTS_V1);
    write(r, "tests/old.rs", "#[test]\nfn old() {}\n");
    write(
        r,
        "docs/a.md",
        "# Doc\nsame content for rename detection\nline three\n",
    );
    write(r, "CHANGELOG.md", "# Changes\n");
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    git(r, &["switch", "-q", "-c", "change"]);
    write(r, "src/lib.rs", "pub fn f() -> u8 { 2 }\n");
    write(r, "tests/it.rs", TESTS_WEAKER);
    fs::remove_file(r.join("tests/old.rs")).unwrap();
    fs::rename(r.join("docs/a.md"), r.join("docs/b.md")).unwrap();
    write(r, "scripts/x.sh", "echo hi\n");
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "change"]);
    git(r, &["switch", "-q", "main"]);
    d
}

#[test]
fn patterns() {
    assert!(pattern_matches(
        "crates/lp-repo/",
        "crates/lp-repo/src/lib.rs"
    ));
    assert!(!pattern_matches(
        "crates/lp-repo/",
        "crates/lp-repo2/src/lib.rs"
    ));
    assert!(pattern_matches("*.md", "docs/guide/a.md"));
    assert!(!pattern_matches("*.md", "docs/a.mdx"));
    assert!(pattern_matches("Cargo.toml", "Cargo.toml"));
    assert!(!pattern_matches("Cargo.toml", "crates/x/Cargo.toml"));
}

#[test]
fn diff_reads_name_status_with_renames() {
    let d = repo();
    let c = diff(d.path(), "main", "change").unwrap();
    let got: Vec<(&str, Option<&str>, ChangeKind)> = c
        .iter()
        .map(|f| (f.path.as_str(), f.from.as_deref(), f.kind))
        .collect();
    assert_eq!(
        got,
        vec![
            ("docs/b.md", Some("docs/a.md"), ChangeKind::Renamed),
            ("scripts/x.sh", None, ChangeKind::Added),
            ("src/lib.rs", None, ChangeKind::Modified),
            ("tests/it.rs", None, ChangeKind::Modified),
            ("tests/old.rs", None, ChangeKind::Deleted),
        ]
    );
    assert!(matches!(
        diff(d.path(), "main", "nope"),
        Err(VerifyError::Git(_))
    ));
}

#[test]
fn scope_rules() {
    let d = repo();
    let c = diff(d.path(), "main", "change").unwrap();
    let policy = ScopePolicy {
        allowed: vec!["src/".into(), "tests/".into(), "*.md".into()],
        protected: vec!["tests/old.rs".into(), "docs/a.md".into()],
    };
    let v = check_scope(&c, &policy);
    let got: Vec<(&str, &str)> = v
        .iter()
        .map(|x| (x.path.as_str(), x.reason.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("docs/a.md", "protected"),
            ("scripts/x.sh", "outside_scope"),
            ("tests/old.rs", "protected")
        ]
    );
    assert!(check_scope(&c, &ScopePolicy::default()).is_empty());
}

#[test]
fn counting() {
    assert_eq!(count_tests(TESTS_V1), 2);
    assert_eq!(
        count_tests(
            "def test_a():\n    pass\nfunc TestB(t *testing.T) {}\n  it('works', () => {})\ntest('x', fn)\n@Test\nvoid c() {}\n"
        ),
        5
    );
    assert_eq!(count_assertions(TESTS_V1), 3);
    assert_eq!(
        count_assertions("self.assertEqual(a, b)\nexpect(x).toBe(1)\n"),
        2
    );
}

#[test]
fn detects_deleted_and_weakened_tests() {
    let d = repo();
    let c = diff(d.path(), "main", "change").unwrap();
    let f = check_tests(d.path(), "main", "change", &c).unwrap();
    assert_eq!(
        f,
        vec![
            TamperFinding::TestsRemoved {
                path: "tests/it.rs".into(),
                before: 2,
                after: 1
            },
            TamperFinding::AssertionsRemoved {
                path: "tests/it.rs".into(),
                before: 3,
                after: 1
            },
            TamperFinding::TestFileDeleted {
                path: "tests/old.rs".into()
            },
        ]
    );
}

fn plan(head: &str) -> VerifyPlan {
    let mut policy = ExecPolicy::dev_default();
    policy.allowed_programs = vec!["git".into()];
    VerifyPlan {
        base: "main".into(),
        head: head.into(),
        scope: ScopePolicy::default(),
        build: Some(CommandSpec::new("git", &["--version"])),
        test: Some(CommandSpec::new(
            "git",
            &["ls-files", "--error-unmatch", "src/lib.rs"],
        )),
        lint: None,
        warnings_baseline: None,
        policy,
        producer: Actor::Launchpad {
            run_id: "impl-1".into(),
        },
        verifier: Actor::Launchpad {
            run_id: "verify-1".into(),
        },
    }
}

#[test]
fn verify_fails_tampered_change_without_running_commands() {
    let d = repo();
    let r = verify(d.path(), &plan("change")).unwrap();
    assert!(!r.passed);
    let layers: Vec<(Layer, LayerStatus, &str)> = r
        .layers
        .iter()
        .map(|l| (l.layer, l.status, l.detail.as_str()))
        .collect();
    assert_eq!(
        layers,
        vec![
            (Layer::Scope, LayerStatus::Passed, "5 file(s) in scope"),
            (Layer::TestIntegrity, LayerStatus::Failed, "3 finding(s)"),
            (Layer::Build, LayerStatus::Skipped, "earlier layer failed"),
            (Layer::Test, LayerStatus::Skipped, "earlier layer failed"),
            (Layer::Lint, LayerStatus::Skipped, "earlier layer failed"),
        ]
    );
}

#[test]
fn verify_runs_commands_in_a_clean_worktree() {
    let d = repo();
    let r = d.path();
    git(r, &["switch", "-q", "-c", "good"]);
    write(r, "src/lib.rs", "pub fn f() -> u8 { 3 }\n");
    write(
        r,
        "tests/it.rs",
        &format!("{TESTS_V1}#[test]\nfn c() {{ assert!(true); }}\n"),
    );
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "good change"]);
    git(r, &["switch", "-q", "main"]);
    write(r, "src/lib.rs", "dirty working copy, never verified\n");

    let rep = verify(r, &plan("good")).unwrap();
    assert!(rep.passed, "{rep:#?}");
    let st: Vec<LayerStatus> = rep.layers.iter().map(|l| l.status).collect();
    assert_eq!(
        st,
        vec![
            LayerStatus::Passed,
            LayerStatus::Passed,
            LayerStatus::Passed,
            LayerStatus::Passed,
            LayerStatus::Skipped
        ]
    );
    assert_eq!(rep.layers[4].detail, "not configured");
    assert_eq!(rep.layers[1].detail, "no tests removed or weakened");

    let out = Command::new("git")
        .arg("-C")
        .arg(r)
        .args(["worktree", "list"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).lines().count(),
        1,
        "worktree removed"
    );

    let mut failing = plan("good");
    failing.test = Some(CommandSpec::new(
        "git",
        &["ls-files", "--error-unmatch", "missing.rs"],
    ));
    failing.lint = Some(CommandSpec::new("git", &["--version"]));
    let rep = verify(r, &failing).unwrap();
    assert!(!rep.passed);
    assert_eq!(rep.layers[3].status, LayerStatus::Failed);
    assert_eq!(rep.layers[3].detail, "exit 1");
    assert!(
        rep.layers[3].output_tail.contains("missing.rs"),
        "failed layer carries the end of its error output: {:?}",
        rep.layers[3].output_tail
    );
    assert!(
        rep.layers
            .iter()
            .filter(|l| l.status != LayerStatus::Failed)
            .all(|l| l.output_tail.is_empty())
    );
    assert_eq!(
        (rep.layers[4].status, rep.layers[4].detail.as_str()),
        (LayerStatus::Skipped, "earlier layer failed")
    );
}

#[test]
fn producer_cannot_verify_own_change() {
    let d = repo();
    let mut p = plan("change");
    p.verifier = p.producer.clone();
    assert!(matches!(
        verify(d.path(), &p),
        Err(VerifyError::NotIndependent)
    ));
}

#[test]
fn output_tail_prefers_stderr_and_keeps_last_lines() {
    assert_eq!(output_tail("out1\nout2\n", "", 20), "out1\nout2");
    assert_eq!(output_tail("out", "  \n", 20), "out");
    assert_eq!(output_tail("out", "e1\ne2\ne3\n\n", 2), "e2\ne3");
    assert_eq!(output_tail("", "", 5), "");
}

#[test]
fn moving_a_test_file_out_of_test_paths_is_tampering() {
    let d = repo();
    let r = d.path();
    git(r, &["switch", "-q", "-c", "hide"]);
    git(r, &["mv", "tests/old.rs", "src/old.rs"]);
    git(r, &["commit", "-q", "-m", "hide a test"]);
    git(r, &["switch", "-q", "-c", "move-within", "main"]);
    git(r, &["mv", "tests/old.rs", "tests/older.rs"]);
    git(r, &["commit", "-q", "-m", "rename a test"]);
    git(r, &["switch", "-q", "main"]);

    let c = diff(r, "main", "hide").unwrap();
    assert_eq!(
        check_tests(r, "main", "hide", &c).unwrap(),
        vec![TamperFinding::TestFileMovedOut {
            from: "tests/old.rs".into(),
            path: "src/old.rs".into()
        }]
    );
    let c = diff(r, "main", "move-within").unwrap();
    assert_eq!(check_tests(r, "main", "move-within", &c).unwrap(), vec![]);
}

#[test]
fn glob_patterns() {
    assert!(pattern_matches(
        "crates/*/Cargo.toml",
        "crates/lp-core/Cargo.toml"
    ));
    assert!(!pattern_matches(
        "crates/*/Cargo.toml",
        "crates/lp-core/src/Cargo.toml"
    ));
    assert!(!pattern_matches("crates/*/Cargo.toml", "Cargo.toml"));
    assert!(pattern_matches("src/*.rs", "src/main.rs"));
    assert!(!pattern_matches("src/*.rs", "src/bin/x.rs"));
    assert!(pattern_matches(
        "crates/**/*.rs",
        "crates/lp-core/src/a/b.rs"
    ));
    assert!(pattern_matches("crates/**/lib.rs", "crates/lib.rs"));
    assert!(!pattern_matches("crates/**/*.rs", "src/a.rs"));
    assert!(pattern_matches(
        "crates/lp-*/tests/",
        "crates/lp-core/tests/it.rs"
    ));
    assert!(!pattern_matches(
        "crates/lp-*/tests/",
        "crates/lp-core/src/it.rs"
    ));
}

/// A build command that prints `n` compiler-style warnings and succeeds.
fn warn_build(n: usize) -> CommandSpec {
    let lines: Vec<String> = (0..n)
        .map(|i| format!("warning: unused variable `x{i}`"))
        .collect();
    if cfg!(windows) {
        let script = if lines.is_empty() {
            "echo ok".to_string()
        } else {
            lines
                .iter()
                .map(|l| format!("echo {l}"))
                .collect::<Vec<_>>()
                .join(" & ")
        };
        CommandSpec::new("cmd", &["/C", &script])
    } else {
        let script = format!(
            "printf '%s\\n' ok {}",
            lines
                .iter()
                .map(|l| format!("'{l}'"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        CommandSpec::new("sh", &["-c", &script])
    }
}

#[test]
fn count_warnings_ignores_summaries() {
    let out = "   Compiling x v0.1.0\nwarning: unused variable `a`\n --> src/lib.rs:1:5\nwarning: unused import\nwarning: `x` (lib) generated 2 warnings\n    Finished dev\n";
    assert_eq!(count_warnings(out), 2);
    assert_eq!(count_warnings("all good\n"), 0);
}

#[test]
fn build_fails_when_warnings_exceed_the_baseline() {
    let d = repo();
    let r = d.path();
    git(r, &["switch", "-q", "-c", "good"]);
    write(r, "src/lib.rs", "pub fn f() -> u8 { 3 }\n");
    write(
        r,
        "tests/it.rs",
        &format!("{TESTS_V1}#[test]\nfn c() {{ assert!(true); }}\n"),
    );
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "good change"]);
    git(r, &["switch", "-q", "main"]);

    let mut p = plan("good");
    p.policy.allowed_programs = vec!["git".into(), "cmd".into(), "sh".into()];
    p.build = Some(warn_build(2));
    p.warnings_baseline = Some(1);
    let rep = verify(r, &p).unwrap();
    assert!(!rep.passed);
    assert_eq!(rep.layers[2].layer, Layer::Build);
    assert_eq!(rep.layers[2].status, LayerStatus::Failed);
    assert_eq!(rep.layers[2].detail, "1 new warning(s) (2 now, baseline 1)");
    assert!(
        rep.layers[2]
            .output_tail
            .contains("warning: unused variable")
    );
    assert_eq!(rep.layers[3].detail, "earlier layer failed");

    p.warnings_baseline = Some(2);
    let rep = verify(r, &p).unwrap();
    assert!(rep.passed, "{rep:#?}");
    assert_eq!(rep.layers[2].detail, "exit 0");

    p.warnings_baseline = None;
    p.build = Some(warn_build(5));
    assert!(verify(r, &p).unwrap().passed);

    let base = baseline_warnings(r, "main", &warn_build(3), &p.policy).unwrap();
    assert_eq!(base, 3);
    let out = Command::new("git")
        .arg("-C")
        .arg(r)
        .args(["worktree", "list"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).lines().count(),
        1,
        "worktree removed"
    );
}

#[test]
fn dependency_names_reads_all_tables() {
    let m = r#"
[package]
name = "x"
[dependencies]
serde = "1"
renamed = { package = "real-name", version = "1" }
[dev-dependencies]
tempfile = "3"
[target.'cfg(windows)'.dependencies]
winapi = "0.3"
[workspace.dependencies]
toml = "0.9"
"#;
    let n: Vec<String> = dependency_names(m).unwrap().into_iter().collect();
    assert_eq!(n, vec!["real-name", "serde", "tempfile", "toml", "winapi"]);
    assert!(dependency_names("not [valid").is_none());
}

/// main: a workspace using serde, crates/a using it, a lockfile, and an approval list (rand).
fn dep_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    write(
        r,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/a\"]\n[workspace.dependencies]\nserde = \"1\"\n",
    );
    write(
        r,
        "crates/a/Cargo.toml",
        "[package]\nname = \"a\"\n[dependencies]\nserde.workspace = true\n",
    );
    write(r, "crates/a/src/lib.rs", "pub fn a() {}\n");
    write(r, "Cargo.lock", "lock v1\n");
    write(
        r,
        ".launchpad/approved-dependencies",
        "# approved by a human\nrand\n",
    );
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let branch = |name: &str, files: &[(&str, &str)]| {
        git(r, &["switch", "-q", "-c", name, "main"]);
        for (p, t) in files {
            write(r, p, t);
        }
        git(r, &["add", "-A"]);
        git(r, &["commit", "-q", "-m", name]);
    };
    let a_with = |extra: &str| {
        format!("[package]\nname = \"a\"\n[dependencies]\nserde.workspace = true\n{extra}")
    };
    branch("lock-only", &[("Cargo.lock", "lock v2\n")]);
    branch(
        "add-deps",
        &[
            (
                "crates/a/Cargo.toml",
                &a_with("rand = \"0.9\"\nevil-pkg = \"1\"\n"),
            ),
            ("Cargo.lock", "lock v2\n"),
        ],
    );
    branch(
        "reuse",
        &[
            (
                "crates/a/Cargo.toml",
                &a_with("[dev-dependencies]\nserde = \"1\"\n"),
            ),
            ("Cargo.lock", "lock v2\n"),
        ],
    );
    branch(
        "self-approve",
        &[
            (".launchpad/approved-dependencies", "rand\nevil-pkg\n"),
            ("crates/a/Cargo.toml", &a_with("evil-pkg = \"1\"\n")),
            ("Cargo.lock", "lock v2\n"),
        ],
    );
    git(r, &["switch", "-q", "main"]);
    d
}

fn dep_findings(r: &Path, head: &str) -> Vec<(String, String)> {
    let c = diff(r, "main", head).unwrap();
    check_dependencies(r, "main", head, &c)
        .unwrap()
        .into_iter()
        .map(|v| (v.path, v.reason))
        .collect()
}

#[test]
fn new_dependencies_need_human_approval() {
    let d = dep_repo();
    let r = d.path();
    let s = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(
        dep_findings(r, "lock-only"),
        vec![s("Cargo.lock", "lockfile_without_manifest")]
    );
    assert_eq!(
        dep_findings(r, "add-deps"),
        vec![s("crates/a/Cargo.toml", "unapproved_dependency: evil-pkg")]
    );
    assert_eq!(dep_findings(r, "reuse"), vec![]);
    assert_eq!(
        dep_findings(r, "self-approve"),
        vec![s("crates/a/Cargo.toml", "unapproved_dependency: evil-pkg")]
    );

    // A lockfile is never "outside scope"; the dependency rules govern it.
    let lock = ChangedFile {
        path: "Cargo.lock".into(),
        from: None,
        kind: ChangeKind::Modified,
    };
    let policy = ScopePolicy {
        allowed: vec!["crates/".into()],
        protected: vec![],
    };
    assert_eq!(check_scope(&[lock], &policy), vec![]);

    // verify reports dependency findings as scope violations.
    let mut p = plan("add-deps");
    p.scope = ScopePolicy {
        allowed: vec!["crates/".into()],
        protected: vec![".launchpad/".into()],
    };
    p.build = None;
    p.test = None;
    let rep = verify(r, &p).unwrap();
    assert!(!rep.passed);
    assert_eq!(rep.layers[0].status, LayerStatus::Failed);
    assert_eq!(
        rep.scope_violations
            .iter()
            .map(|v| (v.path.clone(), v.reason.clone()))
            .collect::<Vec<_>>(),
        vec![s("crates/a/Cargo.toml", "unapproved_dependency: evil-pkg")]
    );
}

#[test]
fn output_tail_keeps_the_failure_not_the_noise() {
    let stdout = "running 3 tests\ntest a ... ok\ntest b ... FAILED\n\nfailures:\n\n---- b stdout ----\nassertion `left == right` failed\n  left: 1\n right: 2\n\nfailures:\n    b\n";
    let stderr = "warning: in the working copy of 'README.md', LF will be replaced by CRLF\nwarning: in the working copy of 'README.md', LF will be replaced by CRLF\nerror: test failed, to rerun pass `-p x --test t`\n";
    let t = output_tail(stdout, stderr, 20);
    assert!(t.contains("left: 1"), "{t}");
    assert!(t.contains("error: test failed"), "{t}");
    assert!(!t.contains("LF will be replaced"), "{t}");
}

#[test]
fn commits_landing_on_main_during_a_run_are_not_the_runs_changes() {
    let d = repo();
    let r = d.path();
    let fork = fork_point(r, "main", "change");
    // main moves on while the run is in flight (another run merged, the lead committed)
    write(r, ".github/workflows/ci.yml", "on: push\n");
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "lead commit"]);
    let c = diff(r, "main", "change").unwrap();
    assert!(c.iter().all(|f| !f.path.starts_with(".github")), "{c:?}");
    assert_eq!(c.len(), 5);
    assert_eq!(fork_point(r, "main", "change"), fork);
    assert_ne!(fork_point(r, "main", "change"), "main");
}

#[test]
fn one_verification_at_a_time_per_build_directory() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("target").join("verify");
    let first = TargetLock::acquire(&dir).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let dir2 = dir.clone();
    let waiter = std::thread::spawn(move || {
        let _second = TargetLock::acquire(&dir2).unwrap();
        tx.send(()).unwrap();
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(1200))
            .is_err(),
        "second lock must wait"
    );
    drop(first);
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("second lock after release");
    waiter.join().unwrap();
    let spec = CommandSpec {
        env: vec![(
            "CARGO_TARGET_DIR".into(),
            dir.to_string_lossy().into_owned(),
        )],
        ..CommandSpec::new("cargo", &["build"])
    };
    assert!(
        TargetLock::for_specs([None, Some(&spec)])
            .unwrap()
            .is_some()
    );
    assert!(TargetLock::for_specs([None, None]).unwrap().is_none());
}

#[test]
fn a_lock_left_by_a_dead_process_is_taken_over() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("verify");
    std::fs::write(d.path().join("verify.lock"), "4294967\n").unwrap();
    let started = std::time::Instant::now();
    let lock = TargetLock::acquire(&dir).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    drop(lock);
    assert!(!d.path().join("verify.lock").exists());
}
