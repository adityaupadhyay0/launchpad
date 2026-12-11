#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::Actor;
use lp_learn::*;
use lp_ledger::{CostTerms, FileLedger, ModelUsage, NewEntry, Outcome};
use serde_json::json;
use std::path::Path;

fn record(repo: &Path, run: &str, outcome: Outcome, checks: serde_json::Value) {
    let dir = repo.join(".launchpad");
    std::fs::create_dir_all(dir.join("evidence")).unwrap();
    FileLedger::open(dir.join("ledger.jsonl"))
        .append(NewEntry {
            run_id: run.into(),
            work_item: "WI-0001".into(),
            work_class: Some("change".into()),
            actor: Actor::Launchpad { run_id: run.into() },
            at_unix_ms: 1,
            models: vec![ModelUsage {
                provider: "agy".into(),
                model: "m".into(),
                input_tokens: 40,
                output_tokens: 2,
            }],
            costs: CostTerms::default(),
            outcome,
        })
        .unwrap();
    let ev = json!({
        "run_id": run, "work_item": "WI-0001", "intent": "Add hello",
        "actions": ["planned", "attempt 0 with cheap", "attempt 1 with strong"],
        "checks": checks,
        "not_checked": ["network not isolated"]
    });
    std::fs::write(dir.join(format!("evidence/{run}.json")), ev.to_string()).unwrap();
}

#[test]
fn postmortems_are_blameless_and_built_from_evidence() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    record(
        r,
        "r1",
        Outcome::Failed,
        json!([
            {"name": "scope", "passed": true, "detail": "1 file(s) in scope"},
            {"name": "build", "passed": false, "detail": "2 new warning(s) (2 now, baseline 0)"}
        ]),
    );
    let md = postmortem(r, "r1").unwrap();
    let expected = "# Postmortem: WI-0001 (r1)\n\nOutcome: failed · Workflow: change · Tokens: 42\n\n## What was asked\nAdd hello\n\n## What happened\n- planned\n- attempt 0 with cheap\n- attempt 1 with strong\n\n## What verification found\n- scope: passed — 1 file(s) in scope\n- build: failed — 2 new warning(s) (2 now, baseline 0)\n\n## What was not checked\n- network not isolated\n\n## Contributing factors\n- warnings: the change added compiler warnings\n\nThis postmortem is blameless: it describes what the system did, not who is at fault.\n";
    assert_eq!(md, expected);
    assert!(matches!(postmortem(r, "nope"), Err(LearnError::NotFound(id)) if id == "nope"));
}

#[test]
fn recurring_failures_become_lessons() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    assert_eq!(lessons(r).unwrap(), vec![]);
    record(
        r,
        "r1",
        Outcome::Failed,
        json!([{"name": "scope", "passed": false, "detail": "1 violation(s)"}]),
    );
    record(
        r,
        "r2",
        Outcome::Failed,
        json!([{"name": "scope", "passed": false, "detail": "2 violation(s)"}]),
    );
    record(
        r,
        "r3",
        Outcome::Failed,
        json!([{"name": "test", "passed": false, "detail": "exit 101"}]),
    );
    let l = lessons(r).unwrap();
    assert_eq!(l.len(), 1, "a class seen once is not yet a lesson");
    assert_eq!(l[0].class, FailureClass::Scope);
    assert_eq!(l[0].count, 2);
    let md = lessons_markdown(&l, 3);
    assert_eq!(
        md,
        "# Lessons\n\nLearned from 3 recorded runs. Launchpad adds these to every implementation prompt.\n\n- Change only files inside the plan's scope; if the work needs more, say so instead of editing outside it. (seen 2 times: scope)\n"
    );
}
