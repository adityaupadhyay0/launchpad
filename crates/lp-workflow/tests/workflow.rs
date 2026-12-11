#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_workflow::*;
use std::fs;

const OK: &str = r#"schema = 1
name = "x"
title = "X"
version = "1.0.0"
principle = "p"
harness = "light"

[[stages]]
id = "do"
instruction = "do it"
scope = "any"
check = "tests_pass"
"#;

fn invalid(text: &str) -> String {
    match parse_workflow(text) {
        Err(WorkflowError::Invalid(m)) => m,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

#[test]
fn builtin_packs_parse_and_keep_the_verification_floor() {
    let b = builtin();
    let names: Vec<&str> = b.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "change",
            "contract-first",
            "incident",
            "karpathy-guidelines",
            "proof-first",
            "safe-refactor",
            "spec-first",
            "tdd",
            "test-first",
            "tidy-first",
        ]
    );
    let tf = b.iter().find(|w| w.name == "test-first").unwrap();
    assert_eq!(tf.harness, Harness::Strict);
    assert!(tf.source.as_deref().unwrap().contains("Kent Beck"));
    let stages: Vec<(&str, StageScope, StageCheck)> = tf
        .stages
        .iter()
        .map(|s| (s.id.as_str(), s.scope, s.check))
        .collect();
    assert_eq!(
        stages,
        vec![
            ("red", StageScope::Tests, StageCheck::TestsFail),
            ("green", StageScope::Code, StageCheck::TestsPass)
        ]
    );
    for w in &b {
        assert!(!w.principle.is_empty(), "{}", w.name);
        assert_eq!(w.stages.last().unwrap().check, StageCheck::TestsPass);
    }
    assert_eq!(
        b.iter().find(|w| w.name == "change").unwrap().harness,
        Harness::Standard
    );
}

#[test]
fn validation_errors() {
    let w = parse_workflow(OK).unwrap();
    assert_eq!(w.harness, Harness::Light);
    assert_eq!(w.source, None);
    assert_eq!(
        invalid(&OK.replacen("schema = 1", "schema = 2", 1)),
        "unsupported schema 2"
    );
    assert_eq!(
        invalid(&OK.replacen("name = \"x\"", "name = \"X y\"", 1)),
        "invalid name: X y"
    );
    assert_eq!(
        invalid(&OK.replacen("version = \"1.0.0\"", "version = \"one\"", 1)),
        "invalid version: one"
    );
    assert_eq!(
        invalid(&OK.replacen("check = \"tests_pass\"", "check = \"tests_fail\"", 1)),
        "the last stage must check tests_pass"
    );
    let dup = format!(
        "{OK}\n[[stages]]\nid = \"do\"\ninstruction = \"again\"\nscope = \"any\"\ncheck = \"tests_pass\"\n"
    );
    assert_eq!(invalid(&dup), "duplicate stage id: do");
    let no_stages = OK.split("[[stages]]").next().unwrap();
    assert_eq!(invalid(no_stages), "no stages");
    assert!(matches!(
        parse_workflow("not toml ["),
        Err(WorkflowError::Parse(_))
    ));
    assert!(matches!(
        parse_workflow(&OK.replacen("scope = \"any\"", "scope = \"everything\"", 1)),
        Err(WorkflowError::Parse(_))
    ));
}

#[test]
fn repo_workflows_override_and_extend_the_builtins() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join(".launchpad/workflows");
    fs::create_dir_all(&dir).unwrap();
    let custom_tf = builtin()
        .into_iter()
        .find(|w| w.name == "test-first")
        .map(|_| {
            OK.replacen("name = \"x\"", "name = \"test-first\"", 1)
                .replacen("version = \"1.0.0\"", "version = \"2.0.0\"", 1)
        })
        .unwrap();
    fs::write(dir.join("test-first.toml"), custom_tf).unwrap();
    fs::write(
        dir.join("my-flow.toml"),
        OK.replacen("name = \"x\"", "name = \"my-flow\"", 1),
    )
    .unwrap();
    fs::write(dir.join("notes.txt"), "not a workflow").unwrap();

    assert_eq!(find(d.path(), "test-first").unwrap().version, "2.0.0");
    assert_eq!(find(d.path(), "change").unwrap().version, "1.0.0");
    let listed: Vec<(String, Origin)> = list(d.path())
        .unwrap()
        .into_iter()
        .map(|(w, o)| (w.name, o))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("change".to_string(), Origin::Builtin),
            ("contract-first".to_string(), Origin::Builtin),
            ("incident".to_string(), Origin::Builtin),
            ("karpathy-guidelines".to_string(), Origin::Builtin),
            ("my-flow".to_string(), Origin::Repo),
            ("proof-first".to_string(), Origin::Builtin),
            ("safe-refactor".to_string(), Origin::Builtin),
            ("spec-first".to_string(), Origin::Builtin),
            ("tdd".to_string(), Origin::Builtin),
            ("test-first".to_string(), Origin::Repo),
            ("tidy-first".to_string(), Origin::Builtin),
        ]
    );
    assert!(matches!(find(d.path(), "nope"), Err(WorkflowError::NotFound(n)) if n == "nope"));

    fs::write(
        dir.join("wrong.toml"),
        OK.replacen("name = \"x\"", "name = \"other\"", 1),
    )
    .unwrap();
    assert!(matches!(
        find(d.path(), "wrong"),
        Err(WorkflowError::Invalid(m)) if m == "wrong.toml declares name other"
    ));
    assert!(list(d.path()).is_err());

    // A repository without a workflows folder sees the builtins.
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(list(empty.path()).unwrap().len(), 10);
}

#[test]
fn repo_can_disable_builtin_workflow() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join(".launchpad/workflows");
    fs::create_dir_all(&dir).unwrap();

    fs::write(dir.join("change.toml"), "disabled = true\n").unwrap();
    fs::write(
        dir.join("my-flow.toml"),
        OK.replacen("name = \"x\"", "name = \"my-flow\"", 1),
    )
    .unwrap();

    assert!(matches!(
        find(d.path(), "change"),
        Err(WorkflowError::NotFound(n)) if n == "change"
    ));
    assert_eq!(
        find(d.path(), "safe-refactor").unwrap().name,
        "safe-refactor"
    );

    let listed: Vec<(String, Origin)> = list(d.path())
        .unwrap()
        .into_iter()
        .map(|(w, o)| (w.name, o))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("contract-first".to_string(), Origin::Builtin),
            ("incident".to_string(), Origin::Builtin),
            ("karpathy-guidelines".to_string(), Origin::Builtin),
            ("my-flow".to_string(), Origin::Repo),
            ("proof-first".to_string(), Origin::Builtin),
            ("safe-refactor".to_string(), Origin::Builtin),
            ("spec-first".to_string(), Origin::Builtin),
            ("tdd".to_string(), Origin::Builtin),
            ("test-first".to_string(), Origin::Builtin),
            ("tidy-first".to_string(), Origin::Builtin),
        ]
    );
}

#[test]
fn disabled_non_builtin_is_ignored() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join(".launchpad/workflows");
    fs::create_dir_all(&dir).unwrap();

    fs::write(dir.join("not-a-builtin.toml"), "disabled = true\n").unwrap();

    assert!(matches!(
        find(d.path(), "not-a-builtin"),
        Err(WorkflowError::NotFound(n)) if n == "not-a-builtin"
    ));
    let listed: Vec<(String, Origin)> = list(d.path())
        .unwrap()
        .into_iter()
        .map(|(w, o)| (w.name, o))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("change".to_string(), Origin::Builtin),
            ("contract-first".to_string(), Origin::Builtin),
            ("incident".to_string(), Origin::Builtin),
            ("karpathy-guidelines".to_string(), Origin::Builtin),
            ("proof-first".to_string(), Origin::Builtin),
            ("safe-refactor".to_string(), Origin::Builtin),
            ("spec-first".to_string(), Origin::Builtin),
            ("tdd".to_string(), Origin::Builtin),
            ("test-first".to_string(), Origin::Builtin),
            ("tidy-first".to_string(), Origin::Builtin),
        ]
    );
}

#[test]
fn non_only_disabled_toml_keeps_existing_behavior() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join(".launchpad/workflows");
    fs::create_dir_all(&dir).unwrap();

    fs::write(dir.join("change.toml"), "disabled = false\n").unwrap();
    assert!(matches!(
        find(d.path(), "change"),
        Err(WorkflowError::Parse(_))
    ));
    assert!(list(d.path()).is_err());

    fs::write(
        dir.join("change.toml"),
        "disabled = true\nname = \"change\"\n",
    )
    .unwrap();
    assert!(matches!(
        find(d.path(), "change"),
        Err(WorkflowError::Parse(_))
    ));
    assert!(list(d.path()).is_err());
}

#[test]
fn stages_can_set_models_attempts_and_command_checks() {
    let text = r#"schema = 1
name = "lint-then-test"
title = "Lint, then test"
version = "1.0.0"
principle = "p"
harness = "standard"

[[stages]]
id = "lint"
instruction = "make the linter happy"
scope = "code"
check = "command"
command = "cargo clippy -- -D warnings"
models = ["gemini-4-neon-high"]
max_attempts = 1

[[stages]]
id = "test"
instruction = "make tests pass"
scope = "any"
check = "tests_pass"
"#;
    let w = parse_workflow(text).unwrap();
    assert_eq!(w.stages[0].check, StageCheck::Command);
    assert_eq!(
        w.stages[0].command.as_deref(),
        Some("cargo clippy -- -D warnings")
    );
    assert_eq!(w.stages[0].models, vec!["gemini-4-neon-high".to_string()]);
    assert_eq!(w.stages[0].max_attempts, Some(1));
    assert!(w.stages[1].models.is_empty());
    assert_eq!(w.stages[1].max_attempts, None);

    assert_eq!(
        invalid(&text.replacen("command = \"cargo clippy -- -D warnings\"\n", "", 1)),
        "stage lint: a command check needs a command"
    );
    assert_eq!(
        invalid(&text.replacen("max_attempts = 1", "max_attempts = 0", 1)),
        "stage lint: max_attempts must be at least 1"
    );
}

#[test]
fn approval_stages_name_a_role() {
    let text = OK.replacen(
        "[[stages]]",
        "[[stages]]\nid = \"review\"\ninstruction = \"look\"\nscope = \"any\"\ncheck = \"approval\"\n\n[[stages]]",
        1,
    );
    let w = parse_workflow(&text).unwrap();
    assert_eq!(w.stages[0].check, StageCheck::Approval);
    assert_eq!(
        w.stages[0].role.as_deref(),
        Some("approver"),
        "default role"
    );
    let admin = text.replacen(
        "check = \"approval\"",
        "check = \"approval\"\nrole = \"admin\"",
        1,
    );
    assert_eq!(
        parse_workflow(&admin).unwrap().stages[0].role.as_deref(),
        Some("admin")
    );
    let bad = text.replacen(
        "check = \"approval\"",
        "check = \"approval\"\nrole = \"boss\"",
        1,
    );
    assert_eq!(invalid(&bad), "stage review: unknown role boss");
}

#[test]
fn diff_budgets_must_be_positive() {
    let bad = OK.replacen(
        "check = \"tests_pass\"",
        "check = \"tests_pass\"\nmax_changed_lines = 0",
        1,
    );
    assert_eq!(
        invalid(&bad),
        "stage do: max_changed_lines must be at least 1"
    );
    let bad = OK.replacen(
        "check = \"tests_pass\"",
        "check = \"tests_pass\"\nmax_changed_files = 0",
        1,
    );
    assert_eq!(
        invalid(&bad),
        "stage do: max_changed_files must be at least 1"
    );
}

#[test]
fn workflows_export_to_other_harnesses() {
    let tf = builtin()
        .into_iter()
        .find(|w| w.name == "test-first")
        .unwrap();
    let skill = export(&tf, ExportFormat::ClaudeSkill);
    assert!(
        skill.starts_with("---\nname: test-first\ndescription: "),
        "{skill}"
    );
    assert!(skill.contains("1. **red**"), "{skill}");
    assert!(skill.contains("change only test files"), "{skill}");
    assert!(
        skill.contains("the new tests must fail before the change"),
        "{skill}"
    );
    assert!(skill.contains("2. **green**"), "{skill}");
    assert!(
        skill.contains("Kent Beck"),
        "the source is credited: {skill}"
    );
    assert!(
        skill.contains("change_verify"),
        "it ends by asking Launchpad to verify when available: {skill}"
    );
    assert!(
        skill.contains("Outside Launchpad these steps are advice"),
        "{skill}"
    );

    let agents = export(&tf, ExportFormat::AgentsMd);
    assert!(
        agents.starts_with("## Workflow: Test-first change"),
        "{agents}"
    );
    assert!(
        !agents.contains("---\nname:"),
        "no frontmatter in AGENTS.md: {agents}"
    );

    let cursor = export(&tf, ExportFormat::CursorRules);
    assert!(cursor.starts_with("---\ndescription: "), "{cursor}");
    assert!(cursor.contains("alwaysApply: false"), "{cursor}");

    let prompt: serde_json::Value =
        serde_json::from_str(&export(&tf, ExportFormat::McpPrompt)).unwrap();
    assert_eq!(prompt["name"], "test-first");
    assert_eq!(prompt["messages"][0]["role"], "user");
    assert!(
        prompt["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("1. **red**")
    );

    let budgets = parse_workflow(&OK.replacen(
        "check = \"tests_pass\"",
        "check = \"tests_pass\"\nmax_changed_lines = 40\nmax_changed_files = 2",
        1,
    ))
    .unwrap();
    assert!(
        export(&budgets, ExportFormat::AgentsMd)
            .contains("keep the change under 40 lines and 2 files")
    );
}

#[test]
fn lint_warns_about_weak_workflows_without_rejecting_them() {
    let weak = r#"
schema = 1
name = "weak"
title = "Weak"
version = "0.1.0"
principle = "Just do it."
harness = "standard"

[[stages]]
id = "red"
scope = "tests"
check = "tests_fail"
instruction = "Write a failing test that shows the problem."

[[stages]]
id = "go"
scope = "any"
check = "none"
instruction = "Fix it."
"#;
    let wf = parse_workflow(weak).unwrap();
    let w = lint(&wf);
    let joined = w.join("\n");
    assert!(
        joined.contains("no stage checks that tests pass"),
        "{joined}"
    );
    assert!(
        joined.contains("stage red: tests_fail is not followed by a tests_pass stage"),
        "{joined}"
    );
    assert!(
        joined.contains("stage go: scope any has no size budget and no check"),
        "{joined}"
    );
    assert!(
        joined.contains("stage go: instruction is too short to guide a model"),
        "{joined}"
    );

    for good in builtin() {
        assert!(lint(&good).is_empty(), "{}: {:?}", good.name, lint(&good));
    }
}

#[test]
fn a_new_workflow_starts_from_a_template_and_is_valid() {
    let text = new_workflow("my-flow", "test-first").unwrap();
    let wf = parse_workflow(&text).unwrap();
    assert_eq!(wf.name, "my-flow");
    assert_eq!(wf.version, "0.1.0");
    assert_eq!(
        wf.stages.len(),
        find(std::path::Path::new("."), "test-first")
            .unwrap()
            .stages
            .len()
    );
    assert!(
        text.contains("# "),
        "the file explains itself with comments"
    );
    assert!(matches!(
        new_workflow("Bad Name", "change"),
        Err(WorkflowError::Invalid(_))
    ));
    assert!(matches!(
        new_workflow("ok", "nope"),
        Err(WorkflowError::NotFound(_))
    ));
}

#[test]
fn every_workflow_reads_at_four_levels_and_edits_read_as_plain_changes() {
    for w in builtin() {
        let s = describe(&w, Level::Sentence);
        assert!(s.starts_with(&w.title) && !s.contains('\n'), "{s}");
        let steps = describe(&w, Level::Steps);
        assert_eq!(steps.lines().count(), w.stages.len() + 1, "{steps}");
        assert!(describe(&w, Level::Details).contains(&w.principle));
        assert!(parse_workflow(&describe(&w, Level::Source)).is_ok());
        assert!(lint(&w).is_empty(), "{}: {:?}", w.name, lint(&w));
    }
    let names: Vec<String> = builtin().iter().map(|w| w.name.clone()).collect();
    for n in [
        "proof-first",
        "tdd",
        "karpathy-guidelines",
        "spec-first",
        "tidy-first",
    ] {
        assert!(names.iter().any(|x| x == n), "{n} missing");
    }
    let tdd = builtin().into_iter().find(|w| w.name == "tdd").unwrap();
    let mut edited = tdd.clone();
    edited.harness = Harness::Standard;
    edited.stages[1].max_changed_lines = Some(80);
    edited.stages.remove(2);
    let d = describe::diff(&tdd, &edited);
    assert!(d.iter().any(|x| x.contains("less is checked")), "{d:?}");
    assert!(
        d.iter().any(|x| x.starts_with("Stage refactor is removed")),
        "{d:?}"
    );
    assert!(
        d.iter()
            .any(|x| x.contains("at most 80 lines") && x.contains("was: at most 200 lines")),
        "{d:?}"
    );
    assert_eq!(Level::parse("steps"), Some(Level::Steps));
}

#[test]
fn files_are_migrated_one_schema_at_a_time_and_current_files_are_left_alone() {
    let text = "schema = 1\nname = \"x\"\ntitle = \"X\"\nversion = \"1.0.0\"\nprinciple = \"p\"\nharness = \"standard\"\n\n[[stages]]\nid = \"implement\"\ninstruction = \"Do it well.\"\nscope = \"any\"\ncheck = \"tests_pass\"\n";
    let (same, notes) = lp_workflow::migrate_text(text).unwrap();
    assert_eq!((same.as_str(), notes.len()), (text, 0));

    fn rename_instruction(v: &mut toml::Value) -> Vec<String> {
        if let Some(stages) = v.get_mut("stages").and_then(|s| s.as_array_mut()) {
            for st in stages {
                if let Some(t) = st.as_table_mut()
                    && let Some(i) = t.remove("instruction")
                {
                    t.insert("guidance".into(), i);
                }
            }
        }
        vec!["instruction is now guidance".into()]
    }
    let table: &[lp_workflow::Migration] = &[(1, rename_instruction)];
    let (new, notes) = lp_workflow::migrate_with(text, table, 2).unwrap();
    assert!(
        new.contains("schema = 2") && new.contains("guidance ="),
        "{new}"
    );
    assert_eq!(notes, vec!["instruction is now guidance", "schema 1 -> 2"]);
    assert!(
        lp_workflow::migrate_with(text, &[], 2).is_err(),
        "no silent jump without a migration"
    );
    assert!(
        lp_workflow::parse_workflow(&text.replace("schema = 1", "schema = 9"))
            .unwrap_err()
            .to_string()
            .contains("unsupported schema 9")
    );
}
