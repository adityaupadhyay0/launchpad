#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_bench::*;
use std::path::Path;
use std::process::Command;

fn git(r: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(r)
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
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(r: &Path, files: &[(&str, &str)], msg: &str) -> String {
    for (p, t) in files {
        let f = r.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, t).unwrap();
    }
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", msg]);
    git(r, &["rev-parse", "HEAD"])
}

#[test]
fn history_tasks_are_changes_that_came_with_tests() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    commit(
        r,
        &[
            ("src/lib.rs", "pub fn a() -> u8 { 1 }\n"),
            ("tests/it.rs", "#[test]\nfn a() {}\n"),
        ],
        "init",
    );
    let feat = commit(
        r,
        &[
            ("src/lib.rs", "pub fn a() -> u8 { 2 }\n"),
            ("tests/it.rs", "#[test]\nfn a() {}\n#[test]\nfn b() {}\n"),
        ],
        "feat: a returns 2\n\nBecause two is better.",
    );
    commit(r, &[("README.md", "docs\n")], "docs: readme");
    commit(
        r,
        &[("src/lib.rs", "pub fn a() -> u8 { 3 }\n")],
        "fix: no tests here",
    );
    commit(
        r,
        &[("tests/more.rs", "#[test]\nfn c() {}\n")],
        "test: only tests",
    );
    let big: String = (0..500).map(|i| format!("// line {i}\n")).collect();
    commit(
        r,
        &[
            ("src/big.rs", big.as_str()),
            ("tests/big.rs", "#[test]\nfn big() {}\n"),
        ],
        "feat: too large to be a task",
    );

    let tasks = mine(r, 10, 1000).unwrap();
    assert_eq!(tasks.len(), 1, "{tasks:#?}");
    let t = &tasks[0];
    assert_eq!(t.commit, feat);
    assert_eq!(t.parent, git(r, &["rev-parse", &format!("{feat}^")]));
    assert_eq!(t.id, format!("task-{}", &feat[..10]));
    assert_eq!(t.title, "feat: a returns 2");
    assert_eq!(t.description, "Because two is better.");
    assert_eq!(t.test_files, vec!["tests/it.rs".to_string()]);
    assert_eq!(t.source_files, vec!["src/lib.rs".to_string()]);
    assert!(t.lines_changed >= 2);

    save_tasks(r, &tasks).unwrap();
    assert_eq!(load_tasks(r).unwrap(), tasks);
    assert!(r.join(".launchpad/bench/tasks.jsonl").is_file());
    assert_eq!(mine(r, 0, 1000).unwrap().len(), 0);
}

fn task_with_tests(tests: &[&str]) -> BenchTask {
    BenchTask {
        id: "task-x".into(),
        commit: "c".into(),
        parent: "p".into(),
        title: "t".into(),
        description: String::new(),
        test_files: tests.iter().map(|s| s.to_string()).collect(),
        source_files: vec![],
        lines_changed: 1,
    }
}

#[test]
fn grade_commands_can_name_the_held_back_tests() {
    let t = task_with_tests(&["pkg/a/b_test.go", "pkg/a/c_test.go", "cmd/d_test.go"]);
    assert_eq!(
        expand_placeholders("go test {test_pkgs}", &t),
        "go test ./cmd ./pkg/a"
    );
    assert_eq!(
        expand_placeholders("vitest run {tests}", &t),
        "vitest run pkg/a/b_test.go pkg/a/c_test.go cmd/d_test.go"
    );
    assert_eq!(expand_placeholders("x {test_dirs}", &t), "x cmd pkg/a");
    assert_eq!(expand_placeholders("cargo test", &t), "cargo test");
}

#[test]
fn tasks_are_kept_only_if_their_tests_fail_before_and_pass_after() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    commit(
        r,
        &[
            ("src/lib.rs", "one\n"),
            ("tests/it.rs", "#[test]\nfn a() {}\n"),
        ],
        "init",
    );
    // valid: the source change is what makes the grade pass
    commit(
        r,
        &[
            ("src/lib.rs", "one\nMAGIC\n"),
            ("tests/it.rs", "#[test]\nfn a() {}\n#[test]\nfn b() {}\n"),
        ],
        "feat: add magic",
    );
    // invalid: the grade already passes before the change
    commit(
        r,
        &[
            ("src/lib.rs", "one\nMAGIC\ntwo\n"),
            (
                "tests/it.rs",
                "#[test]\nfn a() {}\n#[test]\nfn b() {}\n#[test]\nfn c() {}\n",
            ),
        ],
        "feat: add two",
    );
    // chores are never tasks
    commit(
        r,
        &[
            ("src/lib.rs", "one\nMAGIC\ntwo\nthree\n"),
            ("tests/it.rs", "#[test]\nfn a() {}\n// chore\n"),
        ],
        "chore: tidy",
    );
    let tasks = mine(r, 10, 100).unwrap();
    let titles: Vec<&str> = tasks.iter().map(|t| t.title.as_str()).collect();
    assert!(!titles.contains(&"chore: tidy"), "{titles:?}");
    assert_eq!(tasks.len(), 2, "{titles:?}");

    let checked = validate(r, &tasks, "git grep -q MAGIC -- src", None).unwrap();
    let by_title = |t: &str| {
        checked
            .iter()
            .find(|v| v.task.title == t)
            .map(|v| v.verdict.clone())
            .unwrap()
    };
    assert_eq!(by_title("feat: add magic"), Verdict::Valid);
    assert_eq!(by_title("feat: add two"), Verdict::PassesBefore);

    // prepared workspaces are worktrees of the repo and are removed afterwards
    let ws = prepare(r, &tasks[0]).unwrap();
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), tasks[0].parent);
    cleanup(r, &ws).unwrap();
    assert!(!ws.exists());
    assert!(!git(r, &["worktree", "list"]).contains(&*ws.file_name().unwrap().to_string_lossy()));
}
