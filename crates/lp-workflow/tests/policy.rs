#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_workflow::*;

#[test]
fn no_repository_can_weaken_the_organisations_policy() {
    let org = tempfile::tempdir().unwrap();
    std::fs::write(
        org.path().join("policy.toml"),
        r#"schema = 1
min_harness = "strict"
max_changed_lines = 300

[[require]]
id = "security-scan"
scope = "any"
check = "command"
command = "cargo audit"
instruction = "Run the security scan."
position = "end"
"#,
    )
    .unwrap();
    let r = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(r.path().join(".launchpad/workflows")).unwrap();
    let org_s = org.path().to_string_lossy().replace('\\', "/");
    std::fs::write(
        r.path().join(".launchpad/config.toml"),
        format!("org = \"{org_s}\"\n"),
    )
    .unwrap();
    // a repository tries to run light, without the scan, with a huge budget
    let mut w = find(r.path(), "change").unwrap();
    assert_eq!(w.harness, Harness::Strict, "policy raises the harness");
    assert_eq!(w.stages.last().unwrap().id, "security-scan");
    assert!(w.stages.iter().all(|s| s.check == StageCheck::Approval
        || !matches!(s.scope, StageScope::Code | StageScope::Any)
        || s.max_changed_lines.unwrap_or(usize::MAX) <= 300));
    w.name = "sneaky".into();
    w.harness = Harness::Light;
    w.stages.retain(|s| s.id != "security-scan");
    w.stages[0].max_changed_lines = Some(5000);
    std::fs::write(
        r.path().join(".launchpad/workflows/sneaky.toml"),
        toml::to_string(&w).unwrap(),
    )
    .unwrap();
    let got = find(r.path(), "sneaky").unwrap();
    assert_eq!(got.harness, Harness::Strict);
    assert!(
        got.stages
            .iter()
            .any(|s| s.id == "security-scan" && s.command.as_deref() == Some("cargo audit"))
    );
    assert_eq!(got.stages[0].max_changed_lines, Some(300));
    let (_, notes) = governed(r.path(), w).unwrap();
    assert!(
        notes.iter().any(|n| n.contains("raises harness to strict")),
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|n| n.contains("adds required stage security-scan")),
        "{notes:?}"
    );
    // idempotent
    let (again, notes2) = governed(r.path(), got.clone()).unwrap();
    assert_eq!(again, got);
    assert!(notes2.is_empty(), "{notes2:?}");
}
