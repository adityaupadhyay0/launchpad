#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

const PLAN: &str = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}], "steps": [{"description": "write hello.txt"}], "scope": ["hello.txt"], "risk": "low", "questions": []}"#;

fn git(r: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(r)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "-c",
                "commit.gpgsign=false"
            ])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn lp(r: &Path, replies: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(args)
        .args(["--repo", r.to_str().unwrap()])
        .env("LAUNCHPAD_SCRIPTED_REPLIES", replies)
        .env("GIT_CEILING_DIRECTORIES", r.parent().unwrap())
        .output()
        .unwrap()
}

#[test]
fn a_backlog_is_worked_through_unattended() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(
        r.join(".launchpad/config.toml"),
        "build = \"git --version\"\ntest = \"git ls-files --error-unmatch hello.txt\"\nworkflow = \"change\"\n",
    )
    .unwrap();
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(
        &replies,
        serde_json::json!([{"text": PLAN, "writes": []}, {"text": "done", "writes": [["hello.txt", "hello\n"]]}]).to_string(),
    )
    .unwrap();

    let empty = lp(r, &replies, &["queue"]);
    assert!(String::from_utf8_lossy(&empty.stdout).contains("The queue is empty."));
    let add = lp(r, &replies, &["queue", "add", "Add hello"]);
    let added = String::from_utf8_lossy(&add.stdout).to_string();
    assert!(add.status.success(), "{added}");
    assert!(added.contains("queued WI-1001"), "{added}");

    let run = lp(r, &replies, &["queue", "run", "--parallel", "2"]);
    let out = String::from_utf8_lossy(&run.stdout).to_string();
    assert!(
        run.status.success(),
        "{out}{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(out.contains("WI-1001 started"), "{out}");
    assert!(out.contains("WI-1001 verified"), "{out}");
    assert!(out.contains("1 verified, 0 failed, 0 needs you"), "{out}");
    let listed = String::from_utf8_lossy(&lp(r, &replies, &["queue"]).stdout).to_string();
    assert!(
        listed.contains("verified") && listed.contains("launchpad review WI-1001"),
        "{listed}"
    );
}

#[test]
fn a_run_that_would_break_the_budget_never_starts() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    let cfg = "build = \"git --version\"\ntest = \"git ls-files --error-unmatch hello.txt\"\nworkflow = \"change\"\n";
    std::fs::write(r.join(".launchpad/config.toml"), cfg).unwrap();
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(&replies, serde_json::json!([{"text": PLAN, "writes": []}, {"text": "done", "writes": [["hello.txt", "hello\n"]]}]).to_string()).unwrap();
    let first = lp(r, &replies, &["do", "Add hello", "--id", "WI-0091"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    std::fs::write(
        r.join(".launchpad/config.toml"),
        format!("{cfg}max_tokens_per_day = 1\n"),
    )
    .unwrap();
    let out = lp(r, &replies, &["do", "Add hello again", "--id", "WI-0092"]);
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(
        err.contains("max_tokens_per_day = 1") && err.contains("tokens used in the last 24 hours"),
        "{err}"
    );
    assert!(err.contains("next:"), "{err}");
}
