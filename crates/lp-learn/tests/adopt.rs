#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_learn::adopt::{observe_practice, propose};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn write(repo: &Path, rel: &str, text: &str) {
    let p = repo.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// Commit `files` (path, content) under `title`.
fn commit(repo: &Path, title: &str, files: &[(&str, String)]) {
    for (rel, text) in files {
        write(repo, rel, text);
    }
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", title]);
}

fn lines(n: usize) -> String {
    (0..n).map(|i| format!("line {i}\n")).collect()
}

fn new_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q"]);
    d
}

/// Four fixes (all but one change tests, sizes 10/20/30/45) plus a refactor.
fn fixture() -> tempfile::TempDir {
    let d = new_repo();
    let r = d.path();
    commit(
        r,
        "chore: start",
        &[
            ("Cargo.toml", "[package]\nname = \"x\"\nversion = \"0.1.0\"\n".into()),
            (
                "CONTRIBUTING.md",
                "# Contributing\nAll changes must include a test.\nBe kind.\n".into(),
            ),
            (
                ".github/workflows/ci.yml",
                "jobs:\n  b:\n    steps:\n      - run: cargo clippy --all-targets\n      - run: cargo test\n".into(),
            ),
        ],
    );
    for (i, n) in [10usize, 20, 30, 45].iter().enumerate() {
        let mut files = vec![(format!("src/f{i}.rs"), lines(*n))];
        if i != 3 {
            files.push((format!("tests/t{i}.rs"), "x\n".into()));
        }
        let files: Vec<(&str, String)> =
            files.iter().map(|(a, b)| (a.as_str(), b.clone())).collect();
        commit(r, &format!("fix: bug {i}"), &files);
    }
    commit(r, "refactor: move things", &[("src/m.rs", lines(100))]);
    d
}

#[test]
fn observes_commits_per_class_and_conventional_share() {
    let d = fixture();
    let p = observe_practice(d.path(), 2000).unwrap();
    let v = serde_json::to_value(&p).unwrap();
    let s = v.to_string();
    assert!(s.contains("conventional"), "{s}");
    let fix = &v["classes"]["fix"];
    assert_eq!(fix["commits"], 4, "{s}");
    let share = fix["test_share"].as_f64().unwrap();
    assert!((share - 0.75).abs() < 1e-9, "{s}");
    assert!(fix["p90_lines"].as_u64().unwrap() >= 30, "{s}");
    assert!(fix["p50_lines"].as_u64().unwrap() >= 10, "{s}");
    assert_eq!(v["classes"]["refactor"]["commits"], 1, "{s}");
}

#[test]
fn observes_ci_commands_and_contributor_docs() {
    let d = fixture();
    let v = serde_json::to_value(observe_practice(d.path(), 2000).unwrap()).unwrap();
    let s = v.to_string();
    assert!(s.contains(".github/workflows/ci.yml"), "{s}");
    assert!(s.contains("cargo clippy --all-targets"), "{s}");
    assert!(s.contains("cargo test"), "{s}");
    assert!(s.contains("CONTRIBUTING.md"), "{s}");
    assert!(s.contains("All changes must include a test."), "{s}");
    assert!(!s.contains("Be kind."), "{s}");
}

#[test]
fn detects_commands_from_manifests() {
    let d = new_repo();
    commit(
        d.path(),
        "chore: init",
        &[(
            "package.json",
            r#"{"scripts":{"test":"jest","lint":"eslint .","build":"tsc"}}"#.into(),
        )],
    );
    let s = serde_json::to_value(observe_practice(d.path(), 10).unwrap())
        .unwrap()
        .to_string();
    assert!(s.contains("jest") || s.contains("npm test"), "{s}");
    assert!(s.contains("eslint") || s.contains("npm run lint"), "{s}");
}

#[test]
fn max_commits_bounds_the_history_read() {
    let d = fixture();
    let v = serde_json::to_value(observe_practice(d.path(), 2).unwrap()).unwrap();
    let total: u64 = v["classes"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["commits"].as_u64().unwrap())
        .sum();
    assert!(total <= 2, "{v}");
}

#[test]
fn proposes_fixes_and_refactors_workflows_that_lint_clean() {
    let d = fixture();
    let prop = propose(&observe_practice(d.path(), 2000).unwrap());
    let names: Vec<&str> = prop.workflows.iter().map(|(n, _)| n.as_str()).collect();
    assert!(names.contains(&"fixes.toml"), "{names:?}");
    assert!(names.contains(&"refactors.toml"), "{names:?}");
    let fixes = &prop
        .workflows
        .iter()
        .find(|(n, _)| n == "fixes.toml")
        .unwrap()
        .1;
    // p90 of fix sizes is 45-ish lines (+ test line) -> rounded up to 10.
    assert!(
        fixes.contains("max_changed_lines = 50") || fixes.contains("max_changed_lines = 40"),
        "{fixes}"
    );
    assert!(
        prop.reasons.iter().any(|r| r.contains("75%")),
        "{:?}",
        prop.reasons
    );
    for (name, text) in &prop.workflows {
        let w = lp_workflow::parse_workflow(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let l = lp_workflow::lint(&w);
        assert!(l.is_empty(), "{name}: {l:?}");
    }
}

#[test]
fn docs_requiring_tests_make_every_proposal_strict() {
    let d = fixture();
    let prop = propose(&observe_practice(d.path(), 2000).unwrap());
    assert!(prop.config_toml.contains("strict"), "{}", prop.config_toml);
    let all = new_repo();
    commit(
        all.path(),
        "chore: init",
        &[("Cargo.toml", "[package]\nname=\"y\"\n".into())],
    );
    let prop = propose(&observe_practice(all.path(), 10).unwrap());
    assert!(
        prop.config_toml.contains("standard"),
        "{}",
        prop.config_toml
    );
    assert!(!prop.config_toml.contains("strict"));
}

#[test]
fn ci_lint_command_fills_in_when_none_detected() {
    let d = new_repo();
    commit(
        d.path(),
        "chore: init",
        &[(
            ".github/workflows/ci.yml",
            "steps:\n  - run: ruff check .\n  - run: echo hello\n".into(),
        )],
    );
    let prop = propose(&observe_practice(d.path(), 10).unwrap());
    assert!(
        prop.config_toml.contains("ruff check ."),
        "{}",
        prop.config_toml
    );
}

#[test]
fn weak_evidence_proposes_no_fix_workflow() {
    let d = new_repo();
    commit(d.path(), "fix: a", &[("src/a.rs", lines(5))]);
    commit(d.path(), "fix: b", &[("src/b.rs", lines(5))]);
    let prop = propose(&observe_practice(d.path(), 10).unwrap());
    assert!(prop.workflows.iter().all(|(n, _)| n != "fixes.toml"));
}
