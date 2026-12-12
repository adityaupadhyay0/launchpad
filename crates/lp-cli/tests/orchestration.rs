#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Contract for `launchpad orchestration`, `intent`, `reviews` and `measures`: how the team
//! works is a file the team changes, every change is a recorded decision, agents never open
//! more changes than the team can review, and repeated review comments become checks.

use std::path::Path;
use std::process::{Command, Output};

fn lp(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(args)
        .env("LAUNCHPAD_COLOR", "never")
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn git(r: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(r)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    std::fs::create_dir_all(r.join("src/pay")).unwrap();
    std::fs::create_dir_all(r.join("tests")).unwrap();
    std::fs::write(r.join("src/pay/refund.rs"), "pub fn refund() {}\n").unwrap();
    std::fs::write(r.join("tests/refund.rs"), "#[test]\nfn holds() {}\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "start"]);
    d
}

#[test]
fn the_team_changes_how_it_works_and_every_change_is_recorded() {
    let d = repo();
    let r = d.path().to_str().unwrap();

    let o = lp(&["orchestration", "--repo", r]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("LAUNCHPAD METHOD"), "{}", text(&o));

    assert!(lp(&["orchestration", "--repo", r, "init"]).status.success());
    // Twice is refused: the team's file is theirs.
    assert!(!lp(&["orchestration", "--repo", r, "init"]).status.success());

    let o = lp(&[
        "orchestration",
        "--repo",
        r,
        "set",
        "area:src/pay",
        "rigour=proof",
    ]);
    assert!(o.status.success(), "{}", text(&o));
    let o = lp(&[
        "orchestration",
        "--repo",
        r,
        "set",
        "area:src/pay",
        "rigour=heroic",
    ]);
    assert!(!o.status.success(), "{}", text(&o));

    let o = lp(&[
        "orchestration",
        "--repo",
        r,
        "show",
        "--path",
        "src/pay/refund.rs",
    ]);
    let t = text(&o);
    assert!(t.contains("set by area src/pay"), "{t}");
    assert!(t.contains("proof"), "{t}");

    let o = lp(&["orchestration", "--repo", r, "estimate"]);
    assert!(o.status.success(), "{}", text(&o));

    let o = lp(&["--json", "orchestration", "--repo", r, "record"]);
    assert!(o.status.success(), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["intact"], true);
    assert_eq!(v["decisions"].as_array().unwrap().len(), 2);

    // A hand edit of the record is detected.
    let p = d.path().join(".launchpad/decisions.jsonl");
    let tampered = std::fs::read_to_string(&p)
        .unwrap()
        .replace("proof", "light");
    std::fs::write(&p, tampered).unwrap();
    assert_eq!(
        lp(&["orchestration", "--repo", r, "record"]).status.code(),
        Some(1)
    );
}

#[test]
fn agents_never_open_more_changes_than_the_team_can_review() {
    let d = repo();
    let r = d.path().to_str().unwrap();
    assert!(lp(&["orchestration", "--repo", r, "init"]).status.success());
    assert!(
        lp(&[
            "orchestration",
            "--repo",
            r,
            "set",
            "defaults",
            "wip_limit=1"
        ])
        .status
        .success()
    );
    git(d.path(), &["checkout", "-qb", "lp/WI-1"]);
    std::fs::write(d.path().join("a.txt"), "a\n").unwrap();
    git(d.path(), &["add", "a.txt"]);
    git(d.path(), &["commit", "-qm", "agent change"]);
    git(d.path(), &["checkout", "-q", "-"]);

    let o = lp(&["do", "--repo", r, "--title", "Another", "--plan-only"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("the team's limit is 1"), "{}", text(&o));
}

#[test]
fn intents_are_confirmed_and_held_by_tests() {
    let d = repo();
    let r = d.path().to_str().unwrap();
    let o = lp(&[
        "intent",
        "--repo",
        r,
        "new",
        "Refunds never exceed the charge",
        "--area",
        "src/pay",
        "--must",
        "refund at most what was charged",
        "--test",
        "tests/refund.rs",
    ]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("must: refund at most what was charged"),
        "{}",
        text(&o)
    );
    assert!(
        lp(&["intent", "--repo", r, "confirm", "IN-0001"])
            .status
            .success()
    );
    assert!(lp(&["intent", "--repo", r, "check"]).status.success());
    std::fs::write(d.path().join("tests/refund.rs"), "// gone\n").unwrap();
    let o = lp(&["intent", "--repo", r, "check"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("confirm again"), "{}", text(&o));
}

#[test]
fn repeated_review_comments_become_a_checked_rule() {
    let d = repo();
    let r = d.path().to_str().unwrap();
    let comments = serde_json::json!([
        {"body": "Please use `tracing::warn!` instead of `println!` here", "path": "src/a.rs", "user": {"login": "ana"}},
        {"body": "use `tracing::info!` instead of `println!`", "path": "src/b.rs", "user": {"login": "ben"}},
        {"body": "nice", "path": "src/c.rs", "user": {"login": "ana"}}
    ]);
    let f = d.path().join("comments.json");
    std::fs::write(&f, comments.to_string()).unwrap();
    let fs = f.to_str().unwrap();

    let o = lp(&["reviews", "--repo", r, "--from", fs]);
    let t = text(&o);
    assert!(o.status.success(), "{t}");
    assert!(t.contains("println!"), "{t}");
    assert!(t.contains("2 times, 2 reviewers"), "{t}");

    let o = lp(&["reviews", "--repo", r, "--from", fs, "--rule", "println!"]);
    assert!(o.status.success(), "{}", text(&o));
    std::fs::write(
        d.path().join("src/pay/refund.rs"),
        "pub fn refund() { println!(\"x\"); }\n",
    )
    .unwrap();
    let o = lp(&["conventions", "--repo", r, "--check"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("Reviewers asked"), "{}", text(&o));
}

#[test]
fn measures_are_about_changes_not_people() {
    let d = repo();
    let r = d.path().to_str().unwrap();
    let o = lp(&["--json", "measures", "--repo", r, "--days", "30"]);
    assert!(o.status.success(), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["changes"], 1);
    assert!(v.get("authors").is_none());
}

const DO_PLAN: &str = r#"{"intent": {"goal": "add hello"}, "acceptance": [{"id": "AC-1", "text": "hello.txt exists"}], "steps": [{"description": "write hello.txt"}], "scope": ["hello.txt"], "risk": "low", "questions": []}"#;

fn scripted(dir: &Path, name: &str, replies: serde_json::Value) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, replies.to_string()).unwrap();
    p
}

#[test]
fn the_orchestration_gates_a_verified_agent_change() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("README.md"), "demo\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "base"]);
    let rs = r.to_str().unwrap();
    assert!(
        lp(&["orchestration", "--repo", rs, "init"])
            .status
            .success()
    );
    assert!(
        lp(&[
            "orchestration",
            "--repo",
            rs,
            "set",
            "defaults",
            "rigour=strict"
        ])
        .status
        .success()
    );
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "orchestration"]);

    let s = tempfile::tempdir().unwrap();
    let work = scripted(
        s.path(),
        "work.json",
        serde_json::json!([
            {"text": DO_PLAN, "writes": []},
            {"text": "done", "writes": [["hello.txt", "hello\n"]]}
        ]),
    );
    let review = scripted(
        s.path(),
        "review.json",
        serde_json::json!([
            {"text": "{\"verdict\": \"approve\", \"concerns\": []}", "writes": []}
        ]),
    );
    let run = |id: &str| {
        Command::new(env!("CARGO_BIN_EXE_launchpad"))
            .env("LAUNCHPAD_SCRIPTED_REPLIES", &work)
            .env("LAUNCHPAD_SCRIPTED_REVIEW", &review)
            .env("LAUNCHPAD_COLOR", "never")
            .args([
                "do",
                "--repo",
                rs,
                "--id",
                id,
                "--title",
                "Add hello",
                "--build",
                "git --version",
                "--test",
                "git ls-files --error-unmatch hello.txt",
            ])
            .output()
            .unwrap()
    };

    // Strict rigour wants a model review; the default auto-approve limit is $0, so the
    // change is held with its price and nothing is spent.
    let o = run("WI-1");
    let t = text(&o);
    assert_eq!(o.status.code(), Some(4), "{t}");
    assert!(t.contains("ORCHESTRATION GATE"), "{t}");
    assert!(t.contains("would cost about $"), "{t}");
    let g: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(r.join(".launchpad/gates/WI-1.json")).unwrap(),
    )
    .unwrap();
    assert!(g["review"].is_null());

    // A person approves the spend: the review runs and finds nothing.
    let o = Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .env("LAUNCHPAD_SCRIPTED_REVIEW", &review)
        .env("LAUNCHPAD_COLOR", "never")
        .args([
            "gate",
            "WI-1",
            "--repo",
            rs,
            "--base",
            "main",
            "--approve-spend",
        ])
        .output()
        .unwrap();
    let t = text(&o);
    assert!(o.status.success(), "{t}");
    assert!(t.contains("found nothing tests miss"), "{t}");

    // Agents are not allowed in this area: held without any model call.
    assert!(
        lp(&[
            "orchestration",
            "--repo",
            rs,
            "set",
            "defaults",
            "agents=false"
        ])
        .status
        .success()
    );
    let o = Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .env("LAUNCHPAD_COLOR", "never")
        .args(["gate", "WI-1", "--repo", rs, "--base", "main"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(4));
    assert!(text(&o).contains("does not let agents"), "{}", text(&o));
}

#[test]
fn an_intent_is_drafted_from_a_ticket_and_read_back_by_another_model() {
    let d = repo();
    let r = d.path().to_str().unwrap();
    let s = tempfile::tempdir().unwrap();
    let ticket = s.path().join("PAY-12.md");
    std::fs::write(
        &ticket,
        "Refunds: never refund more than was charged; partial refunds allowed.\n",
    )
    .unwrap();
    let replies = scripted(
        s.path(),
        "r.json",
        serde_json::json!([
            {"text": "{\"title\": \"Refunds stay within the charge\", \"must\": [\"allow partial refunds\"], \"never\": [\"refund more than was charged\"]}", "writes": []},
            {"text": "A change must allow refunding part of a payment and must not refund more than the payment.", "writes": []}
        ]),
    );
    let o = Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .env("LAUNCHPAD_SCRIPTED_REVIEW", &replies)
        .env("LAUNCHPAD_COLOR", "never")
        .args([
            "intent",
            "--repo",
            r,
            "from-ticket",
            ticket.to_str().unwrap(),
            "--area",
            "src/pay",
            "--test",
            "tests/refund.rs",
        ])
        .output()
        .unwrap();
    let t = text(&o);
    assert!(o.status.success(), "{t}");
    assert!(t.contains("never: refund more than was charged"), "{t}");
    assert!(t.contains("WITHOUT THE TICKET"), "{t}");
    assert!(t.contains("must not refund more than the payment"), "{t}");
    let saved = std::fs::read_to_string(d.path().join(".launchpad/intents/IN-0001.toml")).unwrap();
    assert!(saved.contains("restatement"), "{saved}");
    assert!(saved.contains("status = \"draft\""), "{saved}");
}
