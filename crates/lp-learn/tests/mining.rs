#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::Actor;
use lp_learn::*;
use lp_ledger::{CostTerms, FileLedger, NewEntry, Outcome};
use serde_json::json;
use std::path::Path;
use std::process::Command;

#[test]
fn titles_are_classified() {
    let cases = [
        ("fix(parser): handle empty input", WorkClass::Fix),
        ("feat: add export", WorkClass::Feature),
        ("Fix the login bug", WorkClass::Fix),
        ("Move do logic into lp-surface", WorkClass::Refactor),
        ("Rename the config field", WorkClass::Refactor),
        ("docs: explain workflows", WorkClass::Docs),
        ("Document the API", WorkClass::Docs),
        ("Add tests for the ledger", WorkClass::Test),
        ("bump serde", WorkClass::Chore),
        ("Add a --version flag", WorkClass::Feature),
        (
            "io: fix a panic when the reader closes early",
            WorkClass::Fix,
        ),
        (
            "net/http: correct the timeout on idle conns",
            WorkClass::Fix,
        ),
        ("rt, macros: avoid a deadlock in block_on", WorkClass::Fix),
        (
            "sync: rename the watch receiver method",
            WorkClass::Refactor,
        ),
        ("io: add AsyncReadExt::read_buf", WorkClass::Feature),
        ("Revert \"io: speed up copy\"", WorkClass::Fix),
        (
            "Note: this is a long sentence about something else entirely",
            WorkClass::Feature,
        ),
    ];
    for (title, class) in cases {
        assert_eq!(classify_title(title), class, "{title}");
    }
}

fn run(repo: &Path, id: &str, title: &str, workflow: &str, outcome: Outcome, actions: &[&str]) {
    let dir = repo.join(".launchpad");
    for sub in ["evidence", "requests"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let run_id = format!("run-{id}");
    FileLedger::open(dir.join("ledger.jsonl"))
        .append(NewEntry {
            run_id: run_id.clone(),
            work_item: id.into(),
            work_class: Some(workflow.into()),
            actor: Actor::Launchpad {
                run_id: run_id.clone(),
            },
            at_unix_ms: 1,
            models: vec![],
            costs: CostTerms::default(),
            outcome,
        })
        .unwrap();
    std::fs::write(
        dir.join(format!("evidence/{run_id}.json")),
        json!({"run_id": run_id, "work_item": id, "intent": "i", "actions": actions}).to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join(format!("requests/{id}.json")),
        json!({"id": id, "title": title, "description": "", "workflow": workflow}).to_string(),
    )
    .unwrap();
}

#[test]
fn mining_recommends_the_workflow_that_wins_per_class() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let rec = recommend(r, WorkClass::Fix).unwrap();
    assert_eq!(rec.workflow, "test-first");
    assert_eq!(rec.reason, "default for fix work: no recorded evidence yet");
    assert_eq!(
        recommend(r, WorkClass::Refactor).unwrap().workflow,
        "safe-refactor"
    );
    assert_eq!(recommend(r, WorkClass::Feature).unwrap().workflow, "change");

    let once = ["planned", "attempt 0 with cheap"];
    let twice = ["planned", "attempt 0 with cheap", "attempt 1 with strong"];
    run(
        r,
        "WI-0001",
        "Fix crash on empty file",
        "change",
        Outcome::Accepted,
        &twice,
    );
    run(
        r,
        "WI-0002",
        "Fix wrong total",
        "change",
        Outcome::Failed,
        &twice,
    );
    run(
        r,
        "WI-0003",
        "Fix the date parser",
        "contract-first",
        Outcome::Accepted,
        &once,
    );
    run(
        r,
        "WI-0004",
        "Fix overflow",
        "contract-first",
        Outcome::Accepted,
        &once,
    );
    run(
        r,
        "WI-0005",
        "Add export",
        "change",
        Outcome::Accepted,
        &once,
    );

    let stats = mine(r).unwrap();
    let fix_change = stats
        .iter()
        .find(|s| s.class == WorkClass::Fix && s.workflow == "change")
        .unwrap();
    assert_eq!(
        (fix_change.runs, fix_change.accepted, fix_change.first_try),
        (2, 1, 0)
    );
    let rec = recommend(r, WorkClass::Fix).unwrap();
    assert_eq!(rec.workflow, "contract-first");
    assert_eq!(rec.reason, "contract-first: first try 2/2 on fix work");
    assert_eq!(rec.runs, 2);
    // One run is not evidence: the feature default stays.
    assert_eq!(recommend(r, WorkClass::Feature).unwrap().workflow, "change");
}

#[test]
fn work_classes_are_discovered_from_history() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(r)
                .args([
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.com",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q", "-b", "main"]);
    for msg in ["fix: a", "feat: b", "Fix the bug", "docs: c"] {
        git(&["commit", "-q", "--allow-empty", "-m", msg]);
    }
    let classes = classes_from_history(r, 500).unwrap();
    assert_eq!(
        classes,
        vec![
            (WorkClass::Fix, 2),
            (WorkClass::Docs, 1),
            (WorkClass::Feature, 1)
        ]
    );
}
