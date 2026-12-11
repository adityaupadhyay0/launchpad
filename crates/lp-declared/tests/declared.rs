#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_declared::*;
use lp_history::{Commit, FileChange};
use std::fs;
use std::path::Path;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

#[test]
fn finds_declarations_in_priority_order() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(
        r,
        ".github/CONTRIBUTING.md",
        "# Contributing\n\nPlease use Conventional Commits for messages.\nAll fixes MUST include a regression test.\nUpdate the CHANGELOG.md in every PR.\n",
    );
    write(
        r,
        "CONTRIBUTING.md",
        "We love contributions.\nRead the changelog policy below.\n",
    );
    write(
        r,
        ".github/pull_request_template.md",
        "Fixes #\n\n- [ ] Signed-off-by line present (DCO)\n",
    );
    write(r, "CODEOWNERS", "* @core\n");
    let decls = find_declarations(r).unwrap();
    let got: Vec<(Rule, &str, &str)> = decls
        .iter()
        .map(|d| (d.rule, d.source.as_str(), d.evidence.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                Rule::ConventionalCommits,
                ".github/CONTRIBUTING.md",
                "Please use Conventional Commits for messages."
            ),
            (
                Rule::ChangelogRequired,
                "CONTRIBUTING.md",
                "Read the changelog policy below."
            ),
            (
                Rule::TestsRequired,
                ".github/CONTRIBUTING.md",
                "All fixes MUST include a regression test."
            ),
            (
                Rule::SignedOffBy,
                ".github/pull_request_template.md",
                "- [ ] Signed-off-by line present (DCO)"
            ),
            (
                Rule::IssueLinkRequired,
                ".github/pull_request_template.md",
                "Fixes #"
            ),
            (
                Rule::CodeOwnersReview,
                "CODEOWNERS",
                "CODEOWNERS file present"
            ),
        ]
    );
}

#[test]
fn no_documents_no_declarations() {
    let d = tempfile::tempdir().unwrap();
    assert!(find_declarations(d.path()).unwrap().is_empty());
}

#[test]
fn long_evidence_is_truncated_on_char_boundary() {
    let d = tempfile::tempdir().unwrap();
    let line = format!("{}é changelog", "x".repeat(199));
    write(d.path(), "CONTRIBUTING.md", &line);
    let decls = find_declarations(d.path()).unwrap();
    assert_eq!(decls[0].evidence.chars().count(), 200);
    assert!(decls[0].evidence.ends_with('é'));
}

fn c(subject: &str, files: &[&str]) -> Commit {
    Commit {
        hash: subject.into(),
        author_name: "n".into(),
        author_email: "e".into(),
        time: 0,
        subject: subject.into(),
        files: files
            .iter()
            .map(|p| FileChange {
                path: (*p).into(),
                added: Some(1),
                deleted: Some(0),
            })
            .collect(),
    }
}

fn decl(rule: Rule) -> Declaration {
    Declaration {
        rule,
        source: "CONTRIBUTING.md".into(),
        evidence: "x".into(),
    }
}

#[test]
fn compares_declared_and_observed() {
    let commits = vec![
        c(
            "fix: parser crash (#12)",
            &["src/parser.rs", "tests/parser.rs", "CHANGELOG.md"],
        ),
        c("feat: export", &["src/export.rs"]),
        c("fix: typo", &["src/a.rs", "src/a_test.go"]),
        c("Update docs", &["docs/x.md"]),
        c("chore: deps #7", &["Cargo.lock"]),
    ];
    let decls = vec![
        decl(Rule::ConventionalCommits),
        decl(Rule::TestsRequired),
        decl(Rule::ChangelogRequired),
        decl(Rule::SignedOffBy),
    ];
    let f = compare(&decls, &commits);
    assert_eq!(
        f.iter().map(|x| x.rule).collect::<Vec<_>>(),
        ALL_RULES.to_vec()
    );

    // 4 of 5 conventional = 0.8 → Followed
    assert_eq!(
        (f[0].adherence, f[0].sample, f[0].status),
        (Some(0.8), 5, Status::Followed)
    );
    // changelog 1 of 5 = 0.2 → Diverges
    assert_eq!(
        (f[1].adherence, f[1].sample, f[1].status),
        (Some(0.2), 5, Status::Diverges)
    );
    // fix/feat commits: 3; with tests: 2 → 0.666.. → Partial
    assert_eq!((f[2].sample, f[2].status), (3, Status::Partial));
    assert!((f[2].adherence.unwrap() - 2.0 / 3.0).abs() < 1e-9);
    // signed-off: declared but unmeasurable
    assert_eq!(
        (f[3].adherence, f[3].sample, f[3].status),
        (None, 0, Status::Unmeasured)
    );
    assert!(f[3].declared.is_some());
    // issue links: 2 of 5 = 0.4, not declared → NotDeclared
    assert_eq!(
        (f[4].adherence, f[4].status),
        (Some(0.4), Status::NotDeclared)
    );
    assert!(f[4].declared.is_none());
    // codeowners: unmeasured
    assert_eq!(f[5].status, Status::Unmeasured);
}

#[test]
fn hidden_conventions_and_empty_history() {
    let commits = vec![
        c("fix: a", &["a"]),
        c("feat: b", &["b"]),
        c("docs: c", &["c"]),
    ];
    let f = compare(&[], &commits);
    assert_eq!(f[0].status, Status::UndeclaredPractice);
    assert_eq!(f[0].adherence, Some(1.0));

    let empty = compare(&[decl(Rule::ConventionalCommits)], &[]);
    assert!(
        empty
            .iter()
            .all(|x| x.status == Status::Unmeasured && x.sample == 0)
    );
    assert_eq!(empty[2].adherence, None);
}
