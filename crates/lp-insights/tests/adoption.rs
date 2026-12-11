#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_insights::adoption::*;

#[test]
fn drift_from_the_shared_way_of_working_is_visible() {
    let used = tempfile::tempdir().unwrap();
    let unused = tempfile::tempdir().unwrap();
    let lp = used.path().join(".launchpad");
    std::fs::create_dir_all(lp.join("runs")).unwrap();
    std::fs::create_dir_all(lp.join("workflows")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    std::fs::write(
        lp.join("ledger.jsonl"),
        format!("{{\"at_unix_ms\":{now}}}\n{{\"at_unix_ms\":1}}\n"),
    )
    .unwrap();
    std::fs::write(
        lp.join("runs/WI-1.json"),
        r#"{"workflow":"tdd@1.0.0","outcome":{"kind":"verified"},"attempts":[{}]}"#,
    )
    .unwrap();
    std::fs::write(
        lp.join("runs/WI-2.json"),
        r#"{"workflow":"tdd@1.0.0","outcome":{"kind":"verified"},"attempts":[{},{}]}"#,
    )
    .unwrap();
    let mut tdd = lp_workflow::find(used.path(), "tdd").unwrap();
    tdd.stages[1].max_changed_lines = Some(500);
    tdd.stages.remove(2);
    std::fs::write(
        lp.join("workflows/tdd.toml"),
        toml::to_string(&tdd).unwrap(),
    )
    .unwrap();
    let a = repo_adoption(used.path());
    assert_eq!(
        (a.runs_total, a.runs_30d, a.verified, a.first_try),
        (2, 1, 2, 1)
    );
    assert_eq!(a.workflows["tdd"], 2);
    assert_eq!(a.drift.len(), 1);
    assert!(
        a.drift[0]
            .changes
            .iter()
            .any(|c| c.contains("refactor is removed")),
        "{:?}",
        a.drift
    );
    let b = repo_adoption(unused.path());
    let md = adoption_markdown(&[a, b]);
    assert!(md.contains("not adopted"), "{md}");
    assert!(md.contains("## Drift"), "{md}");
    assert!(md.contains("50%"), "{md}");
}
