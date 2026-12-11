#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::Actor;
use lp_ledger::*;
use std::io::Write;

fn entry(run: &str, class: Option<&str>, outcome: Outcome, generation: f64) -> NewEntry {
    NewEntry {
        run_id: run.into(),
        work_item: format!("wi-{run}"),
        work_class: class.map(Into::into),
        actor: Actor::Launchpad { run_id: run.into() },
        at_unix_ms: 1_765_000_000_000,
        models: vec![ModelUsage {
            provider: "antigravity".into(),
            model: "gemini-4-hydrogen-low".into(),
            input_tokens: 1000,
            output_tokens: 200,
        }],
        costs: CostTerms {
            generation,
            verification: 0.5,
            human_minutes: 3.0,
            ..Default::default()
        },
        outcome,
    }
}

#[test]
fn money_total_excludes_human_minutes() {
    let c = CostTerms {
        specification: 1.0,
        context: 2.0,
        generation: 3.0,
        coordination: 4.0,
        verification: 5.0,
        retries: 6.0,
        human_minutes: 100.0,
    };
    assert_eq!(c.money_total(), 21.0);
}

#[test]
fn append_chains_entries() {
    let dir = tempfile::tempdir().unwrap();
    let l = FileLedger::open(dir.path().join("ledger.jsonl"));
    assert!(l.entries().unwrap().is_empty());
    assert_eq!(l.verify().unwrap(), 0);
    let a = l.append(entry("r1", None, Outcome::Accepted, 1.0)).unwrap();
    let b = l.append(entry("r2", None, Outcome::Rejected, 2.0)).unwrap();
    assert_eq!((a.seq, b.seq), (0, 1));
    assert_eq!(a.prev_hash, GENESIS);
    assert_eq!(b.prev_hash, a.hash);
    assert_eq!(a.hash.len(), 64);
    assert!(
        a.hash
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_eq!(entry_hash(&a), a.hash);
    assert_eq!(l.entries().unwrap(), vec![a, b]);
    assert_eq!(l.verify().unwrap(), 2);
    let text = std::fs::read_to_string(l.path()).unwrap();
    assert_eq!(text.lines().count(), 2);
}

#[test]
fn tampering_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.jsonl");
    let l = FileLedger::open(&path);
    for i in 0..3 {
        l.append(entry(&format!("r{i}"), None, Outcome::Accepted, 1.0))
            .unwrap();
    }
    let text = std::fs::read_to_string(&path).unwrap();
    let tampered = text.replacen("\"generation\":1.0", "\"generation\":0.1", 1);
    assert_ne!(text, tampered, "fixture must change the first entry");
    std::fs::write(&path, tampered).unwrap();
    assert!(matches!(l.verify(), Err(LedgerError::Broken(0))));
}

#[test]
fn corrupt_lines_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.jsonl");
    let l = FileLedger::open(&path);
    l.append(entry("r0", None, Outcome::Accepted, 1.0)).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    writeln!(f, "not json").unwrap();
    assert!(matches!(
        l.entries(),
        Err(LedgerError::Corrupt { line: 2, .. })
    ));
}

#[test]
fn cost_per_accepted_change_by_class() {
    let dir = tempfile::tempdir().unwrap();
    let l = FileLedger::open(dir.path().join("ledger.jsonl"));
    assert_eq!(l.cost_per_accepted_change(None).unwrap(), None);
    l.append(entry("r1", Some("bugfix"), Outcome::Accepted, 1.5))
        .unwrap(); // 2.0
    l.append(entry("r2", Some("bugfix"), Outcome::Failed, 3.5))
        .unwrap(); // 4.0
    l.append(entry("r3", Some("feature"), Outcome::Accepted, 9.5))
        .unwrap(); // 10.0
    assert_eq!(
        l.cost_per_accepted_change(Some("bugfix")).unwrap(),
        Some(6.0)
    );
    assert_eq!(l.cost_per_accepted_change(None).unwrap(), Some(8.0));
    assert_eq!(l.cost_per_accepted_change(Some("docs")).unwrap(), None);
}

#[test]
fn evidence_completeness_gate() {
    let mut b = EvidenceBundle {
        run_id: "r1".into(),
        work_item: "wi-1".into(),
        intent: " ".into(),
        instructions_in_force: vec![],
        claims: vec![
            Claim {
                text: "tests pass".into(),
                provenance: Provenance::RetrievedFact,
                sources: vec![],
            },
            Claim {
                text: "likely cause".into(),
                provenance: Provenance::Inference,
                sources: vec![],
            },
            Claim {
                text: "policy says".into(),
                provenance: Provenance::Policy,
                sources: vec![],
            },
        ],
        actions: vec![],
        checks: vec![],
        not_checked: None,
        cost: CostTerms::default(),
    };
    assert_eq!(
        b.completeness(),
        Err(vec![
            "intent is empty".to_string(),
            "no checks recorded".to_string(),
            "not_checked not stated".to_string(),
            "claim 0 has no source".to_string(),
            "claim 2 has no source".to_string(),
        ])
    );
    b.intent = "Fix null deref in parser".into();
    b.checks.push(CheckResult {
        name: "cargo test".into(),
        passed: true,
        detail: String::new(),
    });
    b.not_checked = Some(vec![]);
    b.claims[0].sources.push("ci:run/42".into());
    b.claims[2].sources.push("CONTRIBUTING.md".into());
    assert_eq!(b.completeness(), Ok(()));
}

#[test]
fn evidence_is_referenced_by_hash_and_the_ledger_exports() {
    let d = tempfile::tempdir().unwrap();
    let ev = d.path().join("evidence/run-1.json");
    std::fs::create_dir_all(ev.parent().unwrap()).unwrap();
    std::fs::write(&ev, "{\"work_item\":\"WI-1\"}").unwrap();
    let ledger = lp_ledger::FileLedger::open(d.path().join("ledger.jsonl"));
    let e = lp_ledger::NewEntry {
        run_id: "run-1".into(),
        work_item: "WI-1".into(),
        work_class: Some("change".into()),
        actor: lp_core::Actor::Launchpad {
            run_id: "run-1".into(),
        },
        at_unix_ms: 1,
        models: vec![],
        costs: lp_ledger::CostTerms::default(),
        outcome: lp_ledger::Outcome::Accepted,
    };
    let stored = ledger.append_with_evidence(e, &ev).unwrap();
    let r = stored.evidence.unwrap();
    assert_eq!(r.path, "evidence/run-1.json");
    assert_eq!(r.sha256, lp_ledger::sha256_hex(b"{\"work_item\":\"WI-1\"}"));
    assert_eq!(ledger.verify_with_evidence().unwrap(), 1);
    let csv = ledger.export_csv().unwrap();
    assert!(
        csv.lines().nth(1).unwrap().contains("evidence/run-1.json"),
        "{csv}"
    );
    // Changing the evidence is detected, though the chain itself still verifies.
    std::fs::write(&ev, "{\"work_item\":\"WI-2\"}").unwrap();
    assert_eq!(ledger.verify().unwrap(), 1);
    assert!(matches!(
        ledger.verify_with_evidence(),
        Err(lp_ledger::LedgerError::Evidence { seq: 0, .. })
    ));
}
