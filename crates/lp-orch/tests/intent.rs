#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Intents: drafted, read back, confirmed by a person, and held by tests that cannot change
//! unnoticed.

use lp_orch::intent::{self, IntentStatus, IssueKind};

#[test]
fn an_intent_asks_again_when_its_tests_change() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    std::fs::create_dir_all(r.join("tests")).unwrap();
    std::fs::write(
        r.join("tests/refund.rs"),
        "#[test] fn refund_never_exceeds_charge() {}\n",
    )
    .unwrap();

    let i = intent::create(
        r,
        "Refunds",
        "src/pay",
        vec!["refund at most what was charged".into()],
        vec!["refund twice".into()],
        vec!["tests/refund.rs".into()],
        Some("TICKET-12".into()),
    )
    .unwrap();
    assert_eq!(i.id, "IN-0001");
    assert!(intent::readback(&i).contains("must never: refund twice"));
    assert_eq!(intent::check(r).unwrap()[0].kind, IssueKind::Unconfirmed);

    let c = intent::confirm(r, "IN-0001", "ana").unwrap();
    assert_eq!(c.status, IntentStatus::Confirmed);
    assert!(intent::check(r).unwrap().is_empty());

    // Line endings alone are not a change.
    std::fs::write(
        r.join("tests/refund.rs"),
        "#[test] fn refund_never_exceeds_charge() {}\r\n",
    )
    .unwrap();
    assert!(intent::check(r).unwrap().is_empty());

    std::fs::write(
        r.join("tests/refund.rs"),
        "#[test] fn refund_never_exceeds_charge() { /* weaker */ }\n",
    )
    .unwrap();
    assert_eq!(intent::check(r).unwrap()[0].kind, IssueKind::TestsChanged);

    std::fs::remove_file(r.join("tests/refund.rs")).unwrap();
    assert_eq!(intent::check(r).unwrap()[0].kind, IssueKind::TestMissing);

    let all = intent::list(r).unwrap();
    assert_eq!(intent::covering(&all, "src/pay/refund.rs").len(), 1);
    assert!(intent::covering(&all, "src/payroll.rs").is_empty());
}

#[test]
fn an_intent_needs_something_to_hold() {
    let d = tempfile::tempdir().unwrap();
    assert!(intent::create(d.path(), "x", "src", vec![], vec![], vec![], None).is_err());
    assert!(intent::create(d.path(), "", "src", vec!["a".into()], vec![], vec![], None).is_err());
}
