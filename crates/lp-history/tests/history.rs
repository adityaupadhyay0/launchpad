#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_history::*;
use std::path::Path;
use std::process::Command;

fn record(
    hash: &str,
    name: &str,
    email: &str,
    time: i64,
    subject: &str,
    numstat: &[&str],
) -> String {
    let mut s = format!("\u{1e}{hash}\u{1f}{name}\u{1f}{email}\u{1f}{time}\u{1f}{subject}\n");
    if !numstat.is_empty() {
        s.push('\n');
        for l in numstat {
            s.push_str(l);
            s.push('\n');
        }
    }
    s
}

#[test]
fn parses_records_numstat_binary_and_renames() {
    let text = record(
        "aaa",
        "Ann",
        "ann@x.io",
        1_700_000_100,
        "fix: null deref in parser",
        &[
            "3\t1\tsrc/parser.rs",
            "-\t-\tassets/logo.png",
            "10\t0\tsrc/{old => new}/mod.rs",
            "1\t1\tREADME.md => docs/README.md",
        ],
    ) + &record("bbb", "Bo", "bo@x.io", 1_700_000_000, "Initial commit", &[]);
    let cs = parse_log(&text).unwrap();
    assert_eq!(cs.len(), 2);
    assert_eq!(cs[0].hash, "aaa");
    assert_eq!(cs[0].time, 1_700_000_100);
    assert_eq!(cs[0].subject, "fix: null deref in parser");
    assert_eq!(
        cs[0].files,
        vec![
            FileChange {
                path: "src/parser.rs".into(),
                added: Some(3),
                deleted: Some(1)
            },
            FileChange {
                path: "assets/logo.png".into(),
                added: None,
                deleted: None
            },
            FileChange {
                path: "src/new/mod.rs".into(),
                added: Some(10),
                deleted: Some(0)
            },
            FileChange {
                path: "docs/README.md".into(),
                added: Some(1),
                deleted: Some(1)
            },
        ]
    );
    assert!(cs[1].files.is_empty());
}

#[test]
fn crlf_and_subjects_with_separators_like_colons() {
    let text = record(
        "ccc",
        "C",
        "c@x.io",
        5,
        "chore: bump: deps",
        &["1\t2\ta.txt"],
    )
    .replace('\n', "\r\n");
    let cs = parse_log(&text).unwrap();
    assert_eq!(cs[0].subject, "chore: bump: deps");
    assert_eq!(cs[0].files[0].path, "a.txt");
}

#[test]
fn malformed_records() {
    assert!(matches!(
        parse_log("\u{1e}abc\u{1f}only-two\n"),
        Err(HistoryError::Malformed { index: 0, .. })
    ));
    let bad_time = record("a", "n", "e", 0, "s", &[]).replace("\u{1f}0\u{1f}", "\u{1f}soon\u{1f}");
    assert!(matches!(
        parse_log(&bad_time),
        Err(HistoryError::Malformed { .. })
    ));
    assert!(parse_log("").unwrap().is_empty());
}

#[test]
fn conventional_detection() {
    for s in [
        "fix: x",
        "feat(parser): add y",
        "refactor!: drop z",
        "docs(api)!: rename",
    ] {
        assert!(is_conventional(s), "{s}");
    }
    for s in [
        "Fix: x", "fix:x", "fix: ", "fix x", "feat(: y", "123: z", "wip",
    ] {
        assert!(!is_conventional(s), "{s}");
    }
}

#[test]
fn classification() {
    let cases = [
        ("fix(api): handle 404", WorkKind::Fix),
        ("feat: dark mode", WorkKind::Feature),
        ("perf: faster hash", WorkKind::Refactor),
        ("ci: cache cargo", WorkKind::Build),
        ("style: fmt", WorkKind::Chore),
        ("tests: more", WorkKind::Test),
        ("release: 1.0", WorkKind::Other),
        ("Fixed crash on startup", WorkKind::Fix),
        ("Hotfix for login", WorkKind::Fix),
        ("Add CSV export", WorkKind::Feature),
        ("Implementing retries", WorkKind::Feature),
        ("Refactoring the store", WorkKind::Refactor),
        ("Move utils into core", WorkKind::Refactor),
        ("Docs: clarify setup", WorkKind::Docs),
        ("README tweaks", WorkKind::Docs),
        ("Testing harness", WorkKind::Test),
        ("Revert \"Add CSV export\"", WorkKind::Revert),
        ("[WIP] stuff", WorkKind::Other),
        ("Bump version", WorkKind::Other),
    ];
    for (s, k) in cases {
        assert_eq!(classify(s), k, "{s}");
    }
}

fn commit(subject: &str, email: &str, files: &[(u64, u64)]) -> Commit {
    Commit {
        hash: subject.into(),
        author_name: "x".into(),
        author_email: email.into(),
        time: 0,
        subject: subject.into(),
        files: files
            .iter()
            .enumerate()
            .map(|(i, (a, d))| FileChange {
                path: format!("f{i}"),
                added: Some(*a),
                deleted: Some(*d),
            })
            .collect(),
    }
}

#[test]
fn summary_and_contributors() {
    let cs = vec![
        commit("fix: a", "A@x.io", &[(1, 1)]),
        commit("fix: b", "a@x.io", &[(2, 0), (1, 0), (0, 1)]),
        commit("feat: c", "b@x.io", &[(5, 5), (1, 1)]),
        commit("fix: d", "c@x.io", &[(1, 0), (1, 0)]),
        commit("docs: e", "c@x.io", &[(3, 0)]),
    ];
    let s = summarize(&cs);
    assert_eq!(
        s,
        vec![
            KindStat {
                kind: WorkKind::Fix,
                commits: 3,
                lines_changed: 8,
                median_files: 2
            },
            KindStat {
                kind: WorkKind::Feature,
                commits: 1,
                lines_changed: 12,
                median_files: 2
            },
            KindStat {
                kind: WorkKind::Docs,
                commits: 1,
                lines_changed: 3,
                median_files: 1
            },
        ]
    );
    assert_eq!(contributor_count(&cs), 3);
    assert!(summarize(&[]).is_empty());
}

fn git(dir: &Path, args: &[&str], date: &str) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn reads_a_real_repository() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"], "2026-01-01T00:00:00Z");
    std::fs::write(r.join("a.txt"), "one\n").unwrap();
    git(r, &["add", "."], "2026-01-01T00:00:00Z");
    git(
        r,
        &["commit", "-q", "-m", "feat: first"],
        "2026-01-01T00:00:00Z",
    );
    std::fs::write(r.join("a.txt"), "one\ntwo\n").unwrap();
    git(
        r,
        &["commit", "-q", "-am", "fix: second"],
        "2026-01-02T00:00:00Z",
    );

    let cs = read_history(r, None).unwrap();
    assert_eq!(cs.len(), 2);
    assert_eq!(cs[0].subject, "fix: second", "newest first");
    assert_eq!(cs[0].time, 1_767_312_000);
    assert_eq!(
        cs[0].files,
        vec![FileChange {
            path: "a.txt".into(),
            added: Some(1),
            deleted: Some(0)
        }]
    );
    assert_eq!(read_history(r, Some(1)).unwrap().len(), 1);

    let not_repo = tempfile::tempdir().unwrap();
    assert!(matches!(
        read_history(not_repo.path(), None),
        Err(HistoryError::Git(_))
    ));
}
