#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_parallel::*;
use std::path::Path;
use std::process::Command;

fn git(r: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(r)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e",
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

fn branch(r: &Path, name: &str, file: &str, text: &str) {
    git(r, &["switch", "-q", "-c", name, "main"]);
    std::fs::write(r.join(file), text).unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", name]);
    git(r, &["switch", "-q", "main"]);
}

#[test]
fn the_queue_lands_what_is_green_together_and_reports_the_rest() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("shared.txt"), "one\n").unwrap();
    std::fs::write(r.join("REQUIRED"), "keep\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    branch(r, "lp/WI-1", "a.txt", "a\n");
    branch(r, "lp/WI-2", "shared.txt", "two\n");
    branch(r, "lp/WI-3", "shared.txt", "three\n"); // conflicts with WI-2 once WI-2 is ahead
    // WI-4 deletes a file the tests require: red on top of what is ahead
    git(r, &["switch", "-q", "-c", "lp/WI-4", "main"]);
    git(r, &["rm", "-q", "REQUIRED"]);
    git(r, &["commit", "-q", "-m", "lp/WI-4"]);
    git(r, &["switch", "-q", "main"]);
    branch(r, "lp/WI-5", "b.txt", "b\n");
    let order: Vec<String> = [
        "lp/WI-1", "lp/WI-2", "lp/WI-3", "lp/WI-4", "lp/WI-5", "lp/WI-9",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let test = "git ls-files --error-unmatch REQUIRED";
    let rep = run_queue(r, "main", &order, test, true).unwrap();
    let by = |b: &str| {
        rep.entries
            .iter()
            .find(|e| e.branch == b)
            .unwrap()
            .outcome
            .clone()
    };
    assert_eq!(by("lp/WI-1"), Outcome::Accepted);
    assert_eq!(by("lp/WI-2"), Outcome::Accepted);
    assert!(
        matches!(by("lp/WI-3"), Outcome::Conflict { files } if files == vec!["shared.txt".to_string()])
    );
    assert_eq!(by("lp/WI-9"), Outcome::Missing);
    assert_eq!(by("lp/WI-5"), Outcome::Accepted);
    assert!(rep.landed);
    assert!(r.join("a.txt").exists() && r.join("b.txt").exists());
    assert_eq!(
        std::fs::read_to_string(r.join("shared.txt"))
            .unwrap()
            .trim(),
        "two"
    );
    assert!(r.join("REQUIRED").exists());
    // no scratch worktree left behind
    let wt = Command::new("git")
        .arg("-C")
        .arg(r)
        .args(["worktree", "list"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&wt.stdout).lines().count(), 1);
    assert!(matches!(by("lp/WI-4"), Outcome::Red { .. }));
}
