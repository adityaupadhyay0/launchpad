#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_workflow::*;

fn repo_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join(".launchpad/workflows")).unwrap();
    for (n, t) in files {
        std::fs::write(d.path().join(format!(".launchpad/workflows/{n}.toml")), t).unwrap();
    }
    d
}

const OURS: &str = r#"schema = 1
name = "our-tdd"
title = "TDD, our way"
version = "0.1.0"
principle = "TDD with a smaller green step and a look before refactoring."
harness = "strict"
extends = "tdd@1.0.0"

[[stages]]
id = "green"
instruction = "Make the failing test pass with the simplest change."
scope = "code"
check = "tests_pass"
max_changed_lines = 80

[[stages]]
id = "look"
after = "green"
instruction = "A person looks at the green code before the refactor."
scope = "any"
check = "approval"
role = "approver"

[[stages]]
id = "docs"
instruction = "Update the documentation for the new behaviour."
scope = "any"
check = "none"
max_changed_lines = 60
"#;

#[test]
fn a_team_adapts_a_workflow_without_copying_it() {
    let d = repo_with(&[("our-tdd", OURS)]);
    let w = find(d.path(), "our-tdd").unwrap();
    let ids: Vec<&str> = w.stages.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["red", "green", "look", "refactor", "docs"]);
    assert_eq!(w.stages[1].max_changed_lines, Some(80));
    assert_eq!(w.title, "TDD, our way");
    assert!(w.extends.is_none());
    let d2 = repo_with(&[("our-tdd", &OURS.replace("tdd@1.0.0", "tdd@9.9.9"))]);
    assert!(
        matches!(find(d2.path(), "our-tdd"), Err(WorkflowError::Invalid(m)) if m.contains("found 1.0.0"))
    );
    let a = OURS
        .replace("name = \"our-tdd\"", "name = \"a\"")
        .replace("tdd@1.0.0", "b");
    let b = OURS
        .replace("name = \"our-tdd\"", "name = \"b\"")
        .replace("tdd@1.0.0", "a");
    let d3 = repo_with(&[("a", &a), ("b", &b)]);
    assert!(matches!(find(d3.path(), "a"), Err(WorkflowError::Invalid(m)) if m.contains("cycle")));
    let bad = OURS.replace("after = \"green\"", "after = \"nope\"");
    let d4 = repo_with(&[("our-tdd", &bad)]);
    assert!(
        matches!(find(d4.path(), "our-tdd"), Err(WorkflowError::Invalid(m)) if m.contains("unknown stage nope"))
    );
}
