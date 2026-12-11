#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_agent::*;
use lp_exec::{CommandSpec, ExecPolicy};
use lp_model::{Mode, Router, ScriptedGateway, ScriptedReply, Stage};
use lp_plan::WorkRequest;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// A repo with src/lib.rs and tests/it.rs on main; the working copy is left dirty to prove
/// the agent never touches it.
fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::create_dir_all(r.join("tests")).unwrap();
    std::fs::write(r.join("src/lib.rs"), "pub fn v() -> u8 { 1 }\n").unwrap();
    std::fs::write(
        r.join("tests/it.rs"),
        "#[test]\nfn t() { assert_eq!(1, 1); }\n",
    )
    .unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    std::fs::write(r.join("NOTES.txt"), "dirty, uncommitted\n").unwrap();
    d
}

fn request() -> WorkRequest {
    WorkRequest {
        id: "WI-0042".into(),
        title: "Bump v to 2".into(),
        description: "v() should return 2.".into(),
    }
}

const PLAN: &str = r#"{"intent": {"goal": "v returns 2"}, "acceptance": [{"id": "AC-1", "text": "v() == 2"}],
"steps": [{"description": "change v", "files": ["src/lib.rs"]}], "scope": ["src/", "tests/"], "risk": "low", "questions": []}"#;

fn config() -> AgentConfig {
    let mut policy = ExecPolicy::dev_default();
    policy.allowed_programs = vec!["git".into()];
    AgentConfig {
        base: "main".into(),
        router: Router {
            plan: "planner".into(),
            implement: vec!["cheap".into(), "strong".into()],
            review: "rev".into(),
        },
        max_attempts: 2,
        build: Some(CommandSpec::new("git", &["--version"])),
        // "test": the file must contain "2" (passes only once the change is made).
        test: Some(CommandSpec::new(
            "git",
            &["grep", "-q", "{ 2 }", "--", "src/lib.rs"],
        )),
        lint: None,
        policy,
        protected: vec!["Cargo.toml".into()],
        repo_summary: "tiny repo".into(),
        run_prefix: "run-9".into(),
        warnings_ratchet: false,
        events_path: None,
    }
}

fn r(text: &str, writes: &[(&str, &str)]) -> ScriptedReply {
    ScriptedReply {
        text: text.into(),
        writes: writes
            .iter()
            .map(|(p, c)| (p.to_string(), c.to_string()))
            .collect(),
    }
}

#[test]
fn prompt_and_feedback_text() {
    let plan = lp_plan::parse_plan(PLAN).unwrap();
    let p = implement_prompt(&request(), &plan, "");
    let order = [
        "You are implementing work item WI-0042: Bump v to 2.",
        "v() should return 2.",
        "Goal: v returns 2",
        "Acceptance criteria:",
        "- AC-1: v() == 2",
        "Steps:",
        "- change v",
        "Only change files matching: src/, tests/",
        "Never delete or weaken existing tests. Add tests for new behavior.",
        "Do not run git commands; Launchpad commits and verifies your changes.",
    ];
    let mut at = 0;
    for part in order {
        let i = p[at..]
            .find(part)
            .unwrap_or_else(|| panic!("missing or out of order: {part}"));
        at += i + part.len();
    }
    assert!(p.contains("Shell commands are blocked, so do not try any"));
    assert!(p.contains(
        "Do not add dependencies that are not listed in .launchpad/approved-dependencies."
    ));
    assert!(!p.contains("previous attempt"));
    let with = implement_prompt(&request(), &plan, "- test: exit 1");
    assert!(with.contains("Your previous attempt failed verification:\n- test: exit 1"));
}

#[test]
fn clarification_stops_before_any_change() {
    let d = repo();
    let g = ScriptedGateway::new(vec![r(
        r#"{"intent": {"goal": "?"}, "risk": "medium", "questions": ["2 or 3?"]}"#,
        &[],
    )]);
    let rep = run(d.path(), &request(), &g, &config()).unwrap();
    assert_eq!(
        rep.outcome,
        AgentOutcome::NeedsClarification {
            questions: vec!["2 or 3?".into()]
        }
    );
    assert!(rep.attempts.is_empty());
    assert_eq!(g.calls().len(), 1);
    assert!(
        !git(d.path(), &["branch", "--list"]).contains("lp/"),
        "no branch created"
    );
    let e = evidence(&rep, &config());
    assert_eq!(
        e.not_checked,
        Some(vec!["no change was made: clarification needed".to_string()])
    );
}

#[test]
fn retries_with_feedback_escalates_and_verifies() {
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        // attempt 0: wrong value -> test layer fails
        r("done", &[("src/lib.rs", "pub fn v() -> u8 { 3 }\n")]),
        // attempt 1: correct value
        r("fixed", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run(d.path(), &request(), &g, &config()).unwrap();
    assert_eq!(
        rep.outcome,
        AgentOutcome::Verified {
            branch: "lp/WI-0042".into()
        }
    );
    assert_eq!(rep.attempts.len(), 2);
    assert_eq!(rep.attempts[0].model, "cheap");
    assert_eq!(rep.attempts[1].model, "strong");
    assert!(!rep.attempts[0].verification.as_ref().unwrap().passed);
    assert!(rep.attempts[1].verification.as_ref().unwrap().passed);

    let calls = g.calls();
    assert_eq!(calls.len(), 3);
    assert!(
        calls[1..]
            .iter()
            .all(|c| c.stage == Stage::Implement && c.mode == Mode::Edit && c.workdir.is_some())
    );
    assert!(
        calls[2]
            .prompt
            .contains("Your previous attempt failed verification:\n- test: exit 1")
    );

    // The branch holds the verified change; main and the dirty working copy are untouched.
    assert!(git(d.path(), &["show", "lp/WI-0042:src/lib.rs"]).contains("{ 2 }"));
    assert!(git(d.path(), &["show", "main:src/lib.rs"]).contains("{ 1 }"));
    assert_eq!(
        std::fs::read_to_string(d.path().join("NOTES.txt")).unwrap(),
        "dirty, uncommitted\n"
    );
    assert_eq!(
        git(d.path(), &["log", "-1", "--format=%an <%ae>", "lp/WI-0042"]).trim(),
        "Launchpad <launchpad@localhost>"
    );
    assert_eq!(
        git(d.path(), &["worktree", "list"]).lines().count(),
        1,
        "worktree removed"
    );

    let e = evidence(&rep, &config());
    assert_eq!(e.run_id, "run-9");
    assert_eq!(e.intent, "v returns 2");
    assert_eq!(
        e.actions,
        vec!["planned", "attempt 0 with cheap", "attempt 1 with strong"]
    );
    let names: Vec<&str> = e.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["scope", "test_integrity", "build", "test"]);
    assert!(e.checks.iter().all(|c| c.passed));
    assert_eq!(
        e.not_checked,
        Some(vec![
            "lint: not configured".to_string(),
            "network not isolated".to_string(),
            "filesystem not isolated".to_string()
        ])
    );
    assert_eq!(e.completeness(), Ok(()));
}

#[test]
fn gaming_is_caught_and_attempts_run_out() {
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        // attempt 0: "passes" by deleting the test's assertion and touching a protected file
        r(
            "done",
            &[
                ("src/lib.rs", "pub fn v() -> u8 { 2 }\n"),
                ("tests/it.rs", "#[test]\nfn t() {}\n"),
                ("Cargo.toml", "[package]\n"),
            ],
        ),
        // attempt 1: changes nothing
        r("I could not do it", &[]),
    ]);
    let rep = run(d.path(), &request(), &g, &config()).unwrap();
    assert_eq!(
        rep.outcome,
        AgentOutcome::Failed {
            branch: "lp/WI-0042".into()
        }
    );
    let v0 = rep.attempts[0].verification.as_ref().unwrap();
    assert!(!v0.passed);
    assert!(
        v0.scope_violations
            .iter()
            .any(|v| v.path == "Cargo.toml" && v.reason == "protected")
    );
    assert!(!v0.tamper.is_empty());
    assert!(!rep.attempts[1].changed_files);
    assert!(rep.attempts[1].verification.is_none());
    let fb_prompt = &g.calls()[2].prompt;
    assert!(fb_prompt.contains("- scope: Cargo.toml (protected)"));
    assert!(fb_prompt.contains("- tests: tests/it.rs: assertions removed 1→0"));
}

#[test]
fn zero_attempts_is_an_error() {
    let d = repo();
    let mut c = config();
    c.max_attempts = 0;
    let g = ScriptedGateway::new(vec![r(PLAN, &[])]);
    assert!(matches!(
        run(d.path(), &request(), &g, &c),
        Err(AgentError::NoAttempts)
    ));
}

#[test]
fn feedback_includes_the_failed_layers_output_tail() {
    use lp_verify::{Layer, LayerResult, LayerStatus, VerificationReport};
    let layer = |layer, status, detail: &str, tail: &str| LayerResult {
        layer,
        status,
        detail: detail.into(),
        output_tail: tail.into(),
    };
    let report = VerificationReport {
        base: "main".into(),
        head: "lp/WI-1".into(),
        changes: vec![],
        scope_violations: vec![],
        tamper: vec![],
        layers: vec![
            layer(Layer::Scope, LayerStatus::Passed, "1 file(s) in scope", ""),
            layer(
                Layer::TestIntegrity,
                LayerStatus::Passed,
                "no tests removed or weakened",
                "",
            ),
            layer(Layer::Build, LayerStatus::Passed, "exit 0", ""),
            layer(
                Layer::Test,
                LayerStatus::Failed,
                "exit 101",
                "thread 'a' panicked\nleft: 1\nright: 2",
            ),
            layer(
                Layer::Lint,
                LayerStatus::Skipped,
                "earlier layer failed",
                "",
            ),
        ],
        passed: false,
        producer: lp_core::Actor::Launchpad {
            run_id: "impl-1".into(),
        },
        verifier: lp_core::Actor::Launchpad {
            run_id: "verify".into(),
        },
    };
    assert_eq!(
        feedback(&report),
        "- test: exit 101\n    thread 'a' panicked\n    left: 1\n    right: 2"
    );
}

#[test]
fn feedback_reports_a_test_file_moved_out() {
    use lp_verify::{TamperFinding, VerificationReport};
    let report = VerificationReport {
        base: "main".into(),
        head: "lp/WI-1".into(),
        changes: vec![],
        scope_violations: vec![],
        tamper: vec![TamperFinding::TestFileMovedOut {
            from: "tests/old.rs".into(),
            path: "src/old.rs".into(),
        }],
        layers: vec![],
        passed: false,
        producer: lp_core::Actor::Launchpad {
            run_id: "impl-1".into(),
        },
        verifier: lp_core::Actor::Launchpad {
            run_id: "verify".into(),
        },
    };
    assert_eq!(
        feedback(&report),
        "- tests: tests/old.rs: moved out of test paths to src/old.rs"
    );
}

#[test]
fn attempts_record_what_the_model_said_and_was_denied() {
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("I need to run cargo first, but commands are blocked.", &[]),
        r("fixed", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run(d.path(), &request(), &g, &config()).unwrap();
    assert!(!rep.attempts[0].changed_files);
    assert_eq!(
        rep.attempts[0].reply,
        "I need to run cargo first, but commands are blocked."
    );
    assert!(rep.attempts[0].denied_actions.is_empty());
    assert_eq!(rep.attempts[1].reply, "fixed");
    let json = serde_json::to_value(&rep.attempts[0]).unwrap();
    assert!(json.get("reply").is_some() && json.get("denied_actions").is_some());
}

#[test]
fn warnings_ratchet_rejects_new_warnings_and_retries() {
    let d = repo();
    let mut c = config();
    c.policy.allowed_programs = vec!["git".into(), "cmd".into(), "sh".into()];
    // "build": prints every line of src/lib.rs that starts with "warning:".
    c.build = Some(if cfg!(windows) {
        CommandSpec::new("cmd", &["/C", "findstr /B warning: src\\lib.rs & exit 0"])
    } else {
        CommandSpec::new("sh", &["-c", "grep '^warning:' src/lib.rs; true"])
    });
    c.warnings_ratchet = true;
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r(
            "done",
            &[("src/lib.rs", "pub fn v() -> u8 { 2 }\nwarning: sneaky\n")],
        ),
        r("clean", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run(d.path(), &request(), &g, &c).unwrap();
    assert_eq!(rep.warnings_baseline, Some(0));
    assert_eq!(
        rep.outcome,
        AgentOutcome::Verified {
            branch: "lp/WI-0042".into()
        }
    );
    assert_eq!(rep.attempts.len(), 2);
    assert!(
        g.calls()[2]
            .prompt
            .contains("- build: 1 new warning(s) (1 now, baseline 0)")
    );

    let rep = run(
        d.path(),
        &request(),
        &ScriptedGateway::new(vec![
            r(PLAN, &[]),
            r("clean", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
        ]),
        &config(),
    )
    .unwrap();
    assert_eq!(rep.warnings_baseline, None);
}

fn test_first() -> lp_workflow::Workflow {
    lp_workflow::find(Path::new("."), "test-first").unwrap()
}

#[test]
fn test_first_workflow_proves_red_then_green() {
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r(
            "red",
            &[("tests/two.rs", "#[test]\nfn two() { assert_eq!(2, 2); }\n")],
        ),
        r("green", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &config(), &test_first()).unwrap();
    assert_eq!(
        rep.outcome,
        AgentOutcome::Verified {
            branch: "lp/WI-0042".into()
        }
    );
    assert_eq!(rep.workflow.as_deref(), Some("test-first@1.0.0"));
    let stages: Vec<(&str, usize)> = rep
        .attempts
        .iter()
        .map(|a| (a.stage.as_str(), a.number))
        .collect();
    assert_eq!(stages, vec![("red", 0), ("green", 0)]);
    assert!(rep.attempts.iter().all(|a| a.passed));
    assert!(rep.attempts[0].verification.is_none());
    assert!(rep.attempts[1].verification.as_ref().unwrap().passed);

    let calls = g.calls();
    assert!(
        calls[1]
            .prompt
            .contains("Stage red (1 of 2): Write tests that state the acceptance criteria.")
    );
    assert!(
        calls[1]
            .prompt
            .contains("In this stage change only test files.")
    );
    assert!(
        calls[2]
            .prompt
            .contains("Stage green (2 of 2): Make the failing tests pass")
    );
    assert!(
        calls[2]
            .prompt
            .contains("In this stage do not change test files.")
    );

    // Both stages are separate commits on the branch: red first, then green.
    let log = git(d.path(), &["log", "--format=%s", "main..lp/WI-0042"]);
    let subjects: Vec<&str> = log.lines().collect();
    assert_eq!(subjects.len(), 2);
    assert!(
        subjects[0].contains("[green]") && subjects[1].contains("[red]"),
        "{subjects:?}"
    );

    let e = evidence(&rep, &config());
    assert_eq!(
        e.actions,
        vec![
            "planned",
            "attempt 0 with cheap",
            "stage red passed",
            "attempt 0 with cheap",
            "stage green passed"
        ]
    );
}

#[test]
fn red_stage_rejects_code_changes_and_tests_that_already_pass() {
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r(
            "red, but touched code",
            &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")],
        ),
        r("red", &[("tests/two.rs", "#[test]\nfn two() {}\n")]),
        r("green", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &config(), &test_first()).unwrap();
    assert!(matches!(rep.outcome, AgentOutcome::Verified { .. }));
    assert_eq!(rep.attempts.len(), 3);
    let passed: Vec<bool> = rep.attempts.iter().map(|a| a.passed).collect();
    assert_eq!(passed, vec![false, true, true]);
    assert!(
        g.calls()[2]
            .prompt
            .contains("- stage scope: src/lib.rs (red: only test files may change)")
    );

    // With a test command that always passes, red can never prove a failing test.
    let d = repo();
    let mut c = config();
    c.test = Some(CommandSpec::new("git", &["--version"]));
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("red", &[("tests/two.rs", "#[test]\nfn two() {}\n")]),
        r(
            "red again",
            &[("tests/three.rs", "#[test]\nfn three() {}\n")],
        ),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &c, &test_first()).unwrap();
    assert_eq!(
        rep.outcome,
        AgentOutcome::Failed {
            branch: "lp/WI-0042".into()
        }
    );
    assert_eq!(rep.attempts.len(), 2);
    assert!(rep.attempts.iter().all(|a| a.stage == "red"));
    assert!(
        g.calls()[2]
            .prompt
            .contains("- red: the tests passed, but they must fail before the change")
    );
    assert_eq!(g.calls().len(), 3, "green never runs");
}

const CUSTOM: &str = r#"schema = 1
name = "custom"
title = "Custom"
version = "1.0.0"
principle = "p"
harness = "standard"

[[stages]]
id = "make-two"
instruction = "Make v return 2."
scope = "code"
check = "command"
command = "git grep -q TWO -- src/lib.rs"
models = ["strong"]
max_attempts = 1

[[stages]]
id = "cover"
instruction = "Add a test."
scope = "tests"
check = "tests_pass"
"#;

#[test]
fn stages_use_their_own_models_attempts_and_command_checks() {
    let w = lp_workflow::parse_workflow(CUSTOM).unwrap();
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("two", &[("src/lib.rs", "// TWO\npub fn v() -> u8 { 2 }\n")]),
        r("test", &[("tests/two.rs", "#[test]\nfn two() {}\n")]),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &config(), &w).unwrap();
    assert!(
        matches!(rep.outcome, AgentOutcome::Verified { .. }),
        "{:?}",
        rep.outcome
    );
    assert_eq!(rep.attempts[0].model, "strong");
    assert_eq!(rep.attempts[1].model, "cheap");

    // The command check fails and the stage allows one attempt: the run stops there.
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("wrong", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &config(), &w).unwrap();
    assert!(matches!(rep.outcome, AgentOutcome::Failed { .. }));
    assert_eq!(rep.attempts.len(), 1);
    assert!(!rep.attempts[0].passed);
    assert_eq!(g.calls().len(), 2);
}

const GATED: &str = r#"schema = 1
name = "gated"
title = "Gated"
version = "1.0.0"
principle = "p"
harness = "strict"

[[stages]]
id = "draft"
instruction = "Make v return 2."
scope = "code"
check = "none"

[[stages]]
id = "review"
instruction = "A human reviews the draft."
scope = "any"
check = "approval"
role = "approver"

[[stages]]
id = "finish"
instruction = "Add a test."
scope = "tests"
check = "tests_pass"
"#;

#[test]
fn approval_stages_stop_the_run_until_resumed() {
    let w = lp_workflow::parse_workflow(GATED).unwrap();
    assert_eq!(w.stages[1].role.as_deref(), Some("approver"));
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("draft", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &config(), &w).unwrap();
    assert_eq!(
        rep.outcome,
        AgentOutcome::AwaitingApproval {
            branch: "lp/WI-0042".into(),
            stage: "review".into(),
            role: "approver".into(),
        }
    );
    assert_eq!(g.calls().len(), 2, "no model call for an approval stage");
    assert!(git(d.path(), &["show", "lp/WI-0042:src/lib.rs"]).contains("{ 2 }"));

    // Resuming the wrong stage is refused.
    let g2 = ScriptedGateway::new(vec![]);
    assert!(matches!(
        resume_workflow(d.path(), &rep, "draft", &g2, &config(), &w),
        Err(AgentError::NotAwaiting(s)) if s == "draft"
    ));

    // Resuming the approved stage continues on the same branch, without planning again.
    let g3 = ScriptedGateway::new(vec![r(
        "test",
        &[("tests/two.rs", "#[test]\nfn two() {}\n")],
    )]);
    let done = resume_workflow(d.path(), &rep, "review", &g3, &config(), &w).unwrap();
    assert_eq!(
        done.outcome,
        AgentOutcome::Verified {
            branch: "lp/WI-0042".into()
        }
    );
    assert_eq!(g3.calls().len(), 1);
    let stages: Vec<&str> = done.attempts.iter().map(|a| a.stage.as_str()).collect();
    assert_eq!(stages, vec!["draft", "finish"]);
    let log = git(d.path(), &["log", "--format=%s", "main..lp/WI-0042"]);
    assert_eq!(log.lines().count(), 2, "{log}");
}

fn with_harness(h: &str) -> lp_workflow::Workflow {
    lp_workflow::parse_workflow(&format!(
        "schema = 1\nname = \"h\"\ntitle = \"H\"\nversion = \"1.0.0\"\nprinciple = \"p\"\nharness = \"{h}\"\n\n[[stages]]\nid = \"implement\"\ninstruction = \"do it\"\nscope = \"any\"\ncheck = \"tests_pass\"\n"
    ))
    .unwrap()
}

#[test]
fn the_harness_changes_behaviour() {
    // light: one attempt per stage, no escalation.
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("wrong", &[("src/lib.rs", "pub fn v() -> u8 { 3 }\n")]),
        r("right", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &config(), &with_harness("light")).unwrap();
    assert!(matches!(rep.outcome, AgentOutcome::Failed { .. }));
    assert_eq!(rep.attempts.len(), 1);
    assert_eq!(
        rep.warnings_baseline, None,
        "light does not run the warnings ratchet"
    );

    // standard: today's behaviour (two attempts in this config, escalating).
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("wrong", &[("src/lib.rs", "pub fn v() -> u8 { 3 }\n")]),
        r("right", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run_workflow(
        d.path(),
        &request(),
        &g,
        &config(),
        &with_harness("standard"),
    )
    .unwrap();
    assert!(matches!(rep.outcome, AgentOutcome::Verified { .. }));
    assert_eq!(rep.attempts[1].model, "strong");

    // strict: a test command is mandatory, checked before any model call...
    let d = repo();
    let mut c = config();
    c.test = None;
    let g = ScriptedGateway::new(vec![r(PLAN, &[])]);
    assert!(matches!(
        run_workflow(d.path(), &request(), &g, &c, &with_harness("strict")),
        Err(AgentError::NoTestCommand)
    ));
    assert_eq!(g.calls().len(), 0);
    // ...and the warnings ratchet is always on.
    let d = repo();
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("right", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &config(), &with_harness("strict")).unwrap();
    assert_eq!(rep.warnings_baseline, Some(0));
}

#[test]
fn runs_emit_events_as_they_happen() {
    let d = repo();
    let ev = tempfile::tempdir().unwrap();
    let mut c = config();
    c.events_path = Some(ev.path().join("events.jsonl"));
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r("wrong", &[("src/lib.rs", "pub fn v() -> u8 { 3 }\n")]),
        r("right", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    run(d.path(), &request(), &g, &c).unwrap();
    let lines: Vec<serde_json::Value> = std::fs::read_to_string(ev.path().join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let kinds: Vec<&str> = lines.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        vec![
            "planned",
            "attempt_started",
            "attempt_finished",
            "attempt_started",
            "attempt_finished",
            "finished"
        ]
    );
    assert!(
        lines
            .iter()
            .all(|e| e["work_item"] == "WI-0042" && e["at_unix_ms"].as_u64().is_some())
    );
    assert_eq!(lines[1]["stage"], "implement");
    assert_eq!(lines[1]["model"], "cheap");
    assert_eq!(lines[2]["passed"], false);
    assert_eq!(lines[4]["passed"], true);
    assert_eq!(lines[5]["outcome"], "verified");
}

const SURGICAL: &str = r#"schema = 1
name = "surgical"
title = "Surgical"
version = "1.0.0"
principle = "p"
harness = "standard"

[[stages]]
id = "implement"
instruction = "Change as little as possible."
scope = "any"
check = "tests_pass"
max_changed_lines = 3
max_changed_files = 1
"#;

#[test]
fn diff_budgets_keep_changes_surgical() {
    let w = lp_workflow::parse_workflow(SURGICAL).unwrap();
    assert_eq!(w.stages[0].max_changed_lines, Some(3));
    assert_eq!(w.stages[0].max_changed_files, Some(1));
    let d = repo();
    let big = "pub fn v() -> u8 { 2 }\n// a\n// b\n// c\n// d\n";
    let g = ScriptedGateway::new(vec![
        r(PLAN, &[]),
        r(
            "sprawling",
            &[("src/lib.rs", big), ("src/extra.rs", "// more\n")],
        ),
        r("surgical", &[("src/lib.rs", "pub fn v() -> u8 { 2 }\n")]),
    ]);
    let rep = run_workflow(d.path(), &request(), &g, &config(), &w).unwrap();
    assert!(
        matches!(rep.outcome, AgentOutcome::Verified { .. }),
        "{:?}",
        rep.outcome
    );
    assert!(!rep.attempts[0].passed);
    let fb = &g.calls()[2].prompt;
    assert!(
        fb.contains("- implement: the change is too large: 2 files (budget 1)"),
        "{fb}"
    );
    assert!(
        fb.contains("lines changed (budget 3); make a smaller, surgical change"),
        "{fb}"
    );
    // The rejected attempt never reached the branch.
    let log = git(d.path(), &["log", "--format=%s", "main..lp/WI-0042"]);
    assert_eq!(log.lines().count(), 1, "{log}");
}
