#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_declared::{Rule, Status};
use lp_history::WorkKind;
use lp_observe::*;
use std::fs;
use std::path::Path;
use std::process::Command;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn git(dir: &Path, args: &[&str], date: &str) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Secret Person",
            "-c",
            "user.email=secret.person@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
            // No background maintenance: it writes into .git after the
            // fixture is built and races the "nothing is written" check.
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

/// 10 commits over 3 weeks: 5 fix (3 with tests), 3 feat, 1 docs, 1 non-conventional.
fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"], "2026-01-01T00:00:00Z");
    write(
        r,
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    );
    write(r, "src/lib.rs", "pub fn f() {}\n");
    write(
        r,
        "CONTRIBUTING.md",
        "Use conventional commits.\nEvery change must update the CHANGELOG.\n",
    );
    let commits: [(&str, &str, &[&str]); 10] = [
        (
            "2026-01-01T00:00:00Z",
            "feat: initial",
            &["Cargo.toml", "src/lib.rs", "CONTRIBUTING.md"],
        ),
        (
            "2026-01-03T00:00:00Z",
            "fix: one",
            &["src/a.rs", "tests/a.rs"],
        ),
        ("2026-01-05T00:00:00Z", "fix: two", &["src/b.rs"]),
        ("2026-01-07T00:00:00Z", "feat: three", &["src/c.rs"]),
        (
            "2026-01-09T00:00:00Z",
            "fix: four",
            &["src/d.rs", "tests/d.rs"],
        ),
        ("2026-01-11T00:00:00Z", "docs: five", &["README.md"]),
        (
            "2026-01-13T00:00:00Z",
            "fix: six",
            &["src/e.rs", "tests/e.rs"],
        ),
        ("2026-01-15T00:00:00Z", "feat: seven", &["src/f.rs"]),
        ("2026-01-17T00:00:00Z", "fix: eight", &["src/g.rs"]),
        ("2026-01-22T00:00:00Z", "Tidy up", &["src/h.rs"]),
    ];
    for (i, (date, msg, files)) in commits.iter().enumerate() {
        for f in *files {
            let p = r.join(f);
            if !p.exists() || i > 0 {
                write(r, f, &format!("// {msg} {i}\n"));
            }
        }
        git(r, &["add", "-A"], date);
        git(r, &["commit", "-q", "-m", msg], date);
    }
    d
}

#[test]
fn dates() {
    assert_eq!(date(0), "1970-01-01");
    assert_eq!(date(1_767_225_600), "2026-01-01");
    assert_eq!(date(951_782_400), "2000-02-29");
    assert_eq!(date(-86_400), "1969-12-31");
}

#[test]
fn names() {
    assert_eq!(rule_name(Rule::ConventionalCommits), "conventional_commits");
    assert_eq!(
        status_name(Status::UndeclaredPractice),
        "undeclared_practice"
    );
}

#[test]
fn assesses_a_repository() {
    let d = fixture();
    let a = assess(d.path(), Options::default()).unwrap();

    assert_eq!(a.history.commits_analyzed, 10);
    assert_eq!(a.history.contributors, 1);
    assert_eq!(a.history.first_time, Some(1_767_225_600));
    assert_eq!(a.history.last_time, Some(1_767_225_600 + 21 * 86_400));
    assert!((a.history.commits_per_week - 10.0 / 3.0).abs() < 1e-9);
    assert_eq!(a.modules.len(), 1);
    assert_eq!(a.commands.test, vec!["cargo test --workspace"]);
    assert_eq!(a.test_file_count, 3);
    assert!(!a.has_codeowners);

    let conv = a
        .process
        .iter()
        .find(|f| f.rule == Rule::ConventionalCommits)
        .unwrap();
    assert_eq!((conv.adherence, conv.status), (Some(0.9), Status::Followed));
    let changelog = a
        .process
        .iter()
        .find(|f| f.rule == Rule::ChangelogRequired)
        .unwrap();
    assert_eq!(changelog.status, Status::Diverges);

    let kinds: Vec<(WorkKind, usize, bool)> = a
        .leverage
        .iter()
        .map(|l| (l.kind, l.commits, l.verifiable))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (WorkKind::Fix, 5, true),
            (WorkKind::Feature, 3, true),
            (WorkKind::Docs, 1, false),
            (WorkKind::Other, 1, false)
        ]
    );
    assert_eq!(
        a.leverage[0].note,
        "50% of analyzed commits; machine-verifiable with `cargo test --workspace`"
    );
    assert_eq!(a.leverage[2].note, "10% of analyzed commits");

    assert_eq!(a.notes, vec!["Declared changelog_required but observed adherence is 0%; the declared process may be out of date.".to_string()]);
}

#[test]
fn markdown_and_json_carry_no_personal_data() {
    let d = fixture();
    let a = assess(d.path(), Options::default()).unwrap();
    let md = to_markdown(&a);
    let json = serde_json::to_string(&a).unwrap();
    for text in [&md, &json] {
        assert!(
            !text.contains("Secret Person") && !text.contains("secret.person"),
            "no names or emails"
        );
    }
    let order = [
        "# Observation report: ",
        "## Codebase",
        "## Modules",
        "## Build and test",
        "## History",
        "## Declared vs observed process",
        "## Leverage candidates",
        "## Notes",
    ];
    let mut at = 0;
    for h in order {
        let i = md[at..]
            .find(h)
            .unwrap_or_else(|| panic!("missing or out of order: {h}"));
        at += i + h.len();
    }
    assert!(md.contains(
        "10 commits analyzed from 2026-01-01 to 2026-01-22; 1 contributors; 3.3 commits per week."
    ));
    assert!(md.contains("| fix | 5 | 50% |"));
    assert!(md.contains("| conventional_commits | CONTRIBUTING.md | 90% | followed |"));
    assert!(md.contains("| fix | 50% | yes |"));
    assert!(md.contains("- Test: `cargo test --workspace`"));
}

#[test]
fn plain_folder_without_history() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "notes.txt", "hello\n");
    let a = assess(d.path(), Options::default()).unwrap();
    assert_eq!(a.history.commits_analyzed, 0);
    assert_eq!(a.history.commits_per_week, 0.0);
    assert!(a.leverage.is_empty());
    assert!(a.notes[0].starts_with("History unavailable: "));
    assert_eq!(
        a.notes[1],
        "No test command detected; changes cannot be machine-verified yet."
    );
    assert_eq!(a.notes[2], "No test files found.");
    let md = to_markdown(&a);
    assert!(md.contains("No history available."));
    assert!(md.contains("- Build: none detected"));
}

#[test]
fn max_commits_limits_history_and_nothing_is_written() {
    let d = fixture();
    let before = listing(d.path());
    let a = assess(d.path(), Options { max_commits: 4 }).unwrap();
    assert_eq!(a.history.commits_analyzed, 4);
    assert_eq!(listing(d.path()), before);
}

fn listing(root: &Path) -> Vec<(String, u64)> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(&dir).unwrap() {
            let e = e.unwrap();
            let md = e.metadata().unwrap();
            if md.is_dir() {
                stack.push(e.path());
            }
            out.push((e.path().display().to_string(), md.len()));
        }
    }
    out.sort();
    out
}

#[test]
fn weekly_rate_uses_fractional_weeks() {
    // 3 commits spread over 10.5 days = 1.5 weeks -> 2.0 per week (not 3.0).
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"], "2026-01-01T00:00:00Z");
    for (i, date) in [
        "2026-01-01T00:00:00Z",
        "2026-01-06T00:00:00Z",
        "2026-01-11T12:00:00Z",
    ]
    .iter()
    .enumerate()
    {
        write(r, &format!("f{i}.txt"), "x\n");
        git(r, &["add", "-A"], date);
        git(r, &["commit", "-q", "-m", "chore: tick"], date);
    }
    let a = assess(r, Options::default()).unwrap();
    assert!(
        (a.history.commits_per_week - 2.0).abs() < 1e-9,
        "{}",
        a.history.commits_per_week
    );
}
