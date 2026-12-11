#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

const PLAN: &str = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}], "steps": [{"description": "write hello.txt"}], "scope": ["hello.txt", "package.json"], "risk": "low", "questions": []}"#;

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
fn every_verified_change_comes_with_a_review_packet() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join(".launchpad")).unwrap();
    std::fs::write(r.join(".launchpad/config.toml"), "build = \"git --version\"\ntest = \"git ls-files --error-unmatch hello.txt\"\nworkflow = \"change\"\n").unwrap();
    std::fs::write(r.join(".launchpad/approved-dependencies"), "left-pad\n").unwrap();
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let dir = tempfile::tempdir().unwrap();
    let replies = dir.path().join("r.json");
    std::fs::write(&replies, serde_json::json!([{"text": PLAN, "writes": []}, {"text": "done", "writes": [["hello.txt", "hello\n"], ["package.json", "{\"name\": \"demo\"}\n"]]}]).to_string()).unwrap();
    let run = lp(r, &replies, &["do", "Add hello", "--id", "WI-0090"]);
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let review = lp(r, &replies, &["review", "WI-0090"]);
    let text = String::from_utf8_lossy(&review.stdout).to_string();
    assert!(review.status.success(), "{text}");
    assert!(text.contains("Risk: high"), "{text}");
    assert!(
        text.contains("dependencies changed: `package.json`"),
        "{text}"
    );
    let packet = std::fs::read_to_string(r.join(".launchpad/reviews/WI-0090.md")).unwrap();
    for part in [
        "# Review: WI-0090 Add hello",
        "## What was asked",
        "## Proof",
        "## Look closely at",
        "## Not checked",
    ] {
        assert!(packet.contains(part), "missing {part}:\n{packet}");
    }
}
