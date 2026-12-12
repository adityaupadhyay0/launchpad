#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The record of decisions is append-only in the sense that matters: any edit, deletion,
//! reordering or insertion of a past entry is detected. These tests try every such change on
//! every position of records of several lengths, the property a proof would state for all.

use lp_orch::record::{self, Decision};

fn written(n: usize) -> (tempfile::TempDir, Vec<Decision>) {
    let d = tempfile::tempdir().unwrap();
    for i in 0..n {
        record::append(
            d.path(),
            "ana",
            "test.decide",
            serde_json::json!({ "i": i }),
        )
        .unwrap();
    }
    let list = record::entries(d.path()).unwrap();
    (d, list)
}

#[test]
fn an_untouched_record_verifies() {
    for n in 0..6 {
        let (d, list) = written(n);
        assert_eq!(record::verify(d.path()).unwrap(), n as u64);
        assert_eq!(list.len(), n);
    }
}

#[test]
fn every_edit_of_a_past_decision_is_detected() {
    for n in 1..6 {
        let (_d, list) = written(n);
        for i in 0..n {
            for change in 0..4 {
                let mut l = list.clone();
                match change {
                    0 => l[i].by = "mallory".into(),
                    1 => l[i].detail = serde_json::json!({ "i": 99 }),
                    2 => l[i].kind = "other".into(),
                    _ => l[i].at_unix_ms += 1,
                }
                assert!(
                    record::verify_entries(&l).is_err(),
                    "edit {change} at {i} of {n}"
                );
            }
        }
    }
}

#[test]
fn deleting_reordering_or_inserting_is_detected() {
    for n in 2..6 {
        let (_d, list) = written(n);
        for i in 0..n {
            let mut l = list.clone();
            l.remove(i);
            // Removing the last entry leaves a valid shorter record: truncation of the tail
            // is the one change a hash chain alone cannot see, so the count is reported.
            if i + 1 < n {
                assert!(record::verify_entries(&l).is_err(), "delete {i} of {n}");
            } else {
                assert_eq!(record::verify_entries(&l).unwrap(), (n - 1) as u64);
            }
        }
        for i in 0..n - 1 {
            let mut l = list.clone();
            l.swap(i, i + 1);
            assert!(record::verify_entries(&l).is_err(), "swap {i} of {n}");
        }
        for i in 0..n {
            let mut l = list.clone();
            let copy = l[i].clone();
            l.insert(i, copy);
            assert!(record::verify_entries(&l).is_err(), "insert at {i} of {n}");
        }
    }
}

#[test]
fn a_tampered_file_fails_verification() {
    let (d, _) = written(3);
    let p = d.path().join(record::RECORD_FILE);
    let text = std::fs::read_to_string(&p).unwrap().replace("ana", "eve");
    std::fs::write(&p, text).unwrap();
    assert!(record::verify(d.path()).is_err());
}

/// The chain rule checked exhaustively on every record of up to four entries over a small
/// hash space: every honest record verifies; every edit, inner removal, swap and insertion
/// fails. This is the bounded check the Kani harnesses in record.rs state as proofs.
#[test]
fn the_chain_rule_holds_for_every_small_record() {
    use lp_orch::record::{Link, check_links};
    let hashes: Vec<[u8; 4]> = {
        let mut v = Vec::new();
        for a in 1..=5u8 {
            for b in 1..=5u8 {
                for c in 1..=5u8 {
                    for d in 1..=5u8 {
                        let h = [a, b, c, d];
                        if (0..4).all(|i| (0..4).all(|j| i == j || h[i] != h[j])) {
                            v.push(h);
                        }
                    }
                }
            }
        }
        v
    };
    let honest = |n: usize, h: &[u8; 4]| {
        let mut out = Vec::new();
        let mut prev = 0u8;
        for (i, x) in h.iter().take(n).enumerate() {
            out.push(Link {
                seq: i as u64 + 1,
                prev,
                hash: *x,
                recomputed: *x,
            });
            prev = *x;
        }
        out
    };
    let mut cases = 0u32;
    for h in &hashes {
        for n in 0..=4 {
            let l = honest(n, h);
            assert!(check_links(&l).is_ok());
            for i in 0..n {
                for edited in 0..=5u8 {
                    if edited != h[i] {
                        let mut e = l.clone();
                        e[i].recomputed = edited;
                        assert!(check_links(&e).is_err());
                        cases += 1;
                    }
                }
                if i + 1 < n {
                    let mut r = l.clone();
                    r.remove(i);
                    assert!(check_links(&r).is_err());
                    let mut s = l.clone();
                    s.swap(i, i + 1);
                    assert!(check_links(&s).is_err());
                    let mut ins = l.clone();
                    ins.insert(i, l[i].clone());
                    assert!(check_links(&ins).is_err());
                    cases += 3;
                }
            }
        }
    }
    assert!(cases > 8_000, "{cases}");
}
