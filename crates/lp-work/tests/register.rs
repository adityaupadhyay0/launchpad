#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::Actor;
use lp_work::*;

fn human() -> Actor {
    Actor::Human {
        principal: "adi".into(),
    }
}

#[test]
fn transitions_table() {
    use WorkState::*;
    let all = [
        Proposed, Ready, InProgress, InReview, Blocked, Done, Rejected,
    ];
    let allowed = [
        (Proposed, Ready),
        (Proposed, Rejected),
        (Ready, InProgress),
        (Ready, Blocked),
        (Ready, Rejected),
        (InProgress, InReview),
        (InProgress, Blocked),
        (InProgress, Ready),
        (InReview, Done),
        (InReview, InProgress),
        (InReview, Rejected),
        (Blocked, Ready),
        (Blocked, Rejected),
    ];
    for a in all {
        for b in all {
            assert_eq!(
                a.can_move_to(b),
                allowed.contains(&(a, b)),
                "{a:?} -> {b:?}"
            );
        }
    }
}

#[test]
fn add_transition_link_classify_and_persist() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("work.json");
    let mut r = WorkRegister::open(&path).unwrap();
    assert!(r.list(None).is_empty());

    let a = r
        .add(
            "  Fix parser crash  ",
            Origin::Discovered {
                source: "git:abc".into(),
            },
            10,
        )
        .unwrap();
    let b = r
        .add("Add CSV export", Origin::Requested { by: "pm".into() }, 20)
        .unwrap();
    assert_eq!((a.as_str(), b.as_str()), ("WI-0001", "WI-0002"));
    assert_eq!(r.get(&a).unwrap().title, "Fix parser crash");
    assert_eq!(r.get(&a).unwrap().state, WorkState::Proposed);
    assert!(r.get(&a).unwrap().history.is_empty());
    assert!(matches!(
        r.add("   ", Origin::Human { by: "x".into() }, 0),
        Err(WorkError::EmptyTitle)
    ));

    r.transition(&a, WorkState::Ready, human(), 30, "triaged")
        .unwrap();
    r.transition(
        &a,
        WorkState::InProgress,
        Actor::Launchpad {
            run_id: "r1".into(),
        },
        40,
        "",
    )
    .unwrap();
    let err = r
        .transition(&a, WorkState::Done, human(), 50, "")
        .unwrap_err();
    assert!(matches!(
        err,
        WorkError::IllegalTransition {
            from: WorkState::InProgress,
            to: WorkState::Done,
            ..
        }
    ));
    assert_eq!(
        r.get(&a).unwrap().state,
        WorkState::InProgress,
        "illegal move changes nothing"
    );
    assert_eq!(r.get(&a).unwrap().history.len(), 2);
    assert_eq!(
        r.get(&a).unwrap().history[0],
        Transition {
            from: WorkState::Proposed,
            to: WorkState::Ready,
            at_unix_ms: 30,
            actor: human(),
            note: "triaged".into()
        }
    );
    assert!(matches!(
        r.transition("WI-9999", WorkState::Ready, human(), 0, ""),
        Err(WorkError::NotFound(_))
    ));

    r.link(&a, "commit", "abc").unwrap();
    r.link(&a, "commit", "abc").unwrap();
    r.link(&a, "test", "parser::crash").unwrap();
    assert_eq!(r.get(&a).unwrap().links.len(), 2);
    r.classify(&b, "feature").unwrap();
    assert_eq!(r.get(&b).unwrap().work_class.as_deref(), Some("feature"));

    assert_eq!(
        r.list(Some(WorkState::InProgress))
            .iter()
            .map(|w| w.id.as_str())
            .collect::<Vec<_>>(),
        vec!["WI-0001"]
    );
    assert_eq!(r.list(None).len(), 2);

    r.save().unwrap();
    assert!(!dir.path().join("work.json.tmp").exists());
    let mut again = WorkRegister::open(&path).unwrap();
    assert_eq!(again.list(None).len(), 2);
    assert_eq!(again.get(&a).unwrap().links.len(), 2);
    assert_eq!(
        again
            .add("Third", Origin::Human { by: "adi".into() }, 60)
            .unwrap(),
        "WI-0003",
        "ids continue after reload"
    );
}

#[test]
fn ids_keep_counting_past_four_digits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.json");
    std::fs::write(&path, r#"{"next": 9999, "items": []}"#).unwrap();
    let mut r = WorkRegister::open(&path).unwrap();
    assert_eq!(
        r.add("a", Origin::Human { by: "x".into() }, 0).unwrap(),
        "WI-9999"
    );
    assert_eq!(
        r.add("b", Origin::Human { by: "x".into() }, 0).unwrap(),
        "WI-10000"
    );
}

#[test]
fn corrupt_file_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.json");
    std::fs::write(&path, "not json").unwrap();
    assert!(matches!(
        WorkRegister::open(&path),
        Err(WorkError::Corrupt(_))
    ));
}
