#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::Actor;
use lp_learn::*;
use lp_ledger::{CostTerms, FileLedger, ModelUsage, NewEntry, Outcome};
use std::path::Path;

fn record(repo: &Path, run: &str, workflow: &str, outcome: Outcome, tokens: u64, actions: &[&str]) {
    let dir = repo.join(".launchpad");
    std::fs::create_dir_all(dir.join("evidence")).unwrap();
    FileLedger::open(dir.join("ledger.jsonl"))
        .append(NewEntry {
            run_id: run.into(),
            work_item: format!("WI-{run}"),
            work_class: Some(workflow.into()),
            actor: Actor::Launchpad { run_id: run.into() },
            at_unix_ms: 1,
            models: vec![ModelUsage {
                provider: "agy".into(),
                model: "m".into(),
                input_tokens: tokens,
                output_tokens: 0,
            }],
            costs: CostTerms::default(),
            outcome,
        })
        .unwrap();
    let ev = serde_json::json!({"run_id": run, "work_item": format!("WI-{run}"), "intent": "i", "actions": actions});
    std::fs::write(dir.join(format!("evidence/{run}.json")), ev.to_string()).unwrap();
}

#[test]
fn scorecard_summarises_the_ledger_per_workflow_and_model() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    assert_eq!(scorecard(r).unwrap(), vec![], "no ledger, no rows");
    record(
        r,
        "r1",
        "change",
        Outcome::Accepted,
        110,
        &["planned", "attempt 0 with cheap"],
    );
    record(
        r,
        "r2",
        "change",
        Outcome::Accepted,
        200,
        &["planned", "attempt 0 with cheap", "attempt 1 with strong"],
    );
    record(
        r,
        "r3",
        "test-first",
        Outcome::Accepted,
        50,
        &[
            "planned",
            "attempt 0 with cheap",
            "stage red passed",
            "attempt 0 with cheap",
            "stage green passed",
        ],
    );
    record(
        r,
        "r4",
        "change",
        Outcome::Failed,
        300,
        &[
            "planned",
            "attempt 0 with cheap",
            "attempt 1 with strong",
            "attempt 2 with strong",
        ],
    );

    let rows = scorecard(r).unwrap();
    assert_eq!(rows.len(), 2);
    let c = &rows[0];
    assert_eq!((c.workflow.as_str(), c.model.as_str()), ("change", "cheap"));
    assert_eq!(
        (c.runs, c.accepted, c.failed, c.escalated, c.first_try),
        (3, 2, 1, 0, 1)
    );
    assert!((c.mean_attempts - 2.0).abs() < 1e-9);
    assert_eq!(c.tokens, 610);
    let t = &rows[1];
    assert_eq!(
        (t.workflow.as_str(), t.runs, t.first_try),
        ("test-first", 1, 1)
    );
    assert!((t.mean_attempts - 2.0).abs() < 1e-9);

    let md = scorecard_markdown(&rows);
    let lines: Vec<&str> = md.lines().collect();
    assert_eq!(
        lines[0],
        "| Workflow | Model | Runs | Accepted | First try | Mean attempts | Tokens |"
    );
    assert_eq!(lines[2], "| change | cheap | 3 | 2 | 1 | 2.0 | 610 |");
    assert_eq!(lines[3], "| test-first | cheap | 1 | 1 | 1 | 2.0 | 50 |");

    // A run whose evidence file is missing still counts, under model "unknown".
    let dir = r.join(".launchpad");
    std::fs::remove_file(dir.join("evidence/r1.json")).unwrap();
    let rows = scorecard(r).unwrap();
    assert!(rows.iter().any(|x| x.model == "unknown" && x.runs == 1));
}
