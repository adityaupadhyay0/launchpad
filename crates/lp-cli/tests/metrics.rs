#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

fn git(repo: &Path, date: &str, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

fn fixture(repo: &Path) {
    let d = "2024-03-01T00:00:00Z";
    git(repo, d, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    git(repo, d, &["add", "."]);
    git(repo, d, &["commit", "-q", "-m", "init"]);
    git(repo, d, &["tag", "v1"]);
}

fn lp(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn metrics_json_reports_launchpad_and_other() {
    let d = tempfile::tempdir().unwrap();
    fixture(d.path());
    let out = lp(&[
        "metrics",
        "--repo",
        d.path().to_str().unwrap(),
        "--days",
        "36500",
        "--tags",
        "v*",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.get("launchpad").is_some(), "{v}");
    assert!(v.get("other").is_some(), "{v}");
    assert_eq!(v["deployments"], 1);
}

#[test]
fn metrics_prints_a_markdown_report_with_defaults() {
    let d = tempfile::tempdir().unwrap();
    fixture(d.path());
    let out = lp(&["metrics", "--repo", d.path().to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("too few") || text.contains("n/a"), "{text}");
}

#[test]
fn metrics_outside_a_repository_fails() {
    let d = tempfile::tempdir().unwrap();
    let out = lp(&["metrics", "--repo", d.path().to_str().unwrap()]);
    assert!(!out.status.success());
}

#[test]
fn doctor_says_what_is_ready_and_how_to_fix_the_rest() {
    let d = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(["doctor", "--repo", d.path().to_str().unwrap()])
        .env("GIT_CEILING_DIRECTORIES", d.path().parent().unwrap())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("✗ git repository"), "{text}");
    assert!(text.contains("launchpad init"), "{text}");
    assert!(text.contains("not ready yet"), "{text}");
    let j = std::process::Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(["doctor", "--repo", d.path().to_str().unwrap(), "--json"])
        .env("GIT_CEILING_DIRECTORIES", d.path().parent().unwrap())
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&j.stdout).unwrap();
    assert_eq!(v["ready"], false);
}
