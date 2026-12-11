#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_exec::{CommandSpec, ExecPolicy, Limits, Sandbox};
use lp_runtime::*;

fn sandbox(dir: &std::path::Path) -> Sandbox {
    let mut p = ExecPolicy::dev_default();
    p.allowed_programs = vec!["git".into(), "ping".into(), "sleep".into()];
    p.limits = Limits {
        timeout_ms: 30_000,
        max_output_bytes: 1 << 20,
    };
    Sandbox::new(dir, p).unwrap()
}

fn ok_gate(name: &str) -> Gate {
    Gate {
        name: name.into(),
        command: CommandSpec::new("git", &["--version"]),
        required: true,
    }
}
fn bad_gate(name: &str, required: bool) -> Gate {
    Gate {
        name: name.into(),
        command: CommandSpec::new("git", &["definitely-not-a-command"]),
        required,
    }
}
fn slow_gate(name: &str) -> Gate {
    let cmd = if cfg!(windows) {
        CommandSpec::new("ping", &["-n", "2", "127.0.0.1"])
    } else {
        CommandSpec::new("sleep", &["1"])
    };
    Gate {
        name: name.into(),
        command: cmd,
        required: true,
    }
}

fn plan(stages: Vec<Stage>) -> RunPlan {
    RunPlan {
        run_id: "run-1".into(),
        work_item: "WI-0001".into(),
        intent: "Fix parser crash".into(),
        stages,
        budget: Budget {
            max_wall_ms: 60_000,
            max_cost_usd: 1.0,
        },
        prior_cost_usd: 0.25,
    }
}

#[test]
fn all_gates_pass() {
    let d = tempfile::tempdir().unwrap();
    let p = plan(vec![
        Stage {
            name: "build".into(),
            gates: vec![ok_gate("compile")],
        },
        Stage {
            name: "test".into(),
            gates: vec![
                ok_gate("unit"),
                bad_gate("flaky-optional", false),
                ok_gate("integration"),
            ],
        },
    ]);
    let r = execute(&p, &sandbox(d.path())).unwrap();
    assert_eq!(r.outcome, RunOutcome::Passed);
    assert_eq!(r.gates.len(), 4);
    assert!(r.skipped.is_empty());
    let opt = &r.gates[2];
    assert_eq!(
        (
            opt.stage.as_str(),
            opt.name.as_str(),
            opt.required,
            opt.passed,
            opt.exit_code
        ),
        ("test", "flaky-optional", false, false, Some(1))
    );
    assert!(r.gates[0].output_tail.contains("git version"));
}

#[test]
fn first_required_failure_stops_the_run() {
    let d = tempfile::tempdir().unwrap();
    let p = plan(vec![
        Stage {
            name: "build".into(),
            gates: vec![ok_gate("compile"), bad_gate("lint", true), ok_gate("docs")],
        },
        Stage {
            name: "test".into(),
            gates: vec![ok_gate("unit")],
        },
    ]);
    let r = execute(&p, &sandbox(d.path())).unwrap();
    assert_eq!(
        r.outcome,
        RunOutcome::GateFailed {
            stage: "build".into(),
            gate: "lint".into()
        }
    );
    assert_eq!(r.gates.len(), 2);
    assert_eq!(r.skipped, vec!["build/docs", "test/unit"]);
}

#[test]
fn budgets_are_enforced_before_each_gate() {
    let d = tempfile::tempdir().unwrap();
    let mut p = plan(vec![Stage {
        name: "s".into(),
        gates: vec![slow_gate("slow"), ok_gate("after")],
    }]);
    p.budget.max_wall_ms = 300;
    let r = execute(&p, &sandbox(d.path())).unwrap();
    assert_eq!(
        r.outcome,
        RunOutcome::BudgetExceeded {
            what: "wall_time".into()
        }
    );
    assert_eq!(r.gates.len(), 1);
    assert_eq!(r.skipped, vec!["s/after"]);

    let mut p = plan(vec![Stage {
        name: "s".into(),
        gates: vec![ok_gate("a")],
    }]);
    p.prior_cost_usd = 2.0;
    let r = execute(&p, &sandbox(d.path())).unwrap();
    assert_eq!(
        r.outcome,
        RunOutcome::BudgetExceeded {
            what: "cost".into()
        }
    );
    assert!(r.gates.is_empty());
    assert_eq!(r.skipped, vec!["s/a"]);
}

#[test]
fn policy_refusal_is_an_error_outcome() {
    let d = tempfile::tempdir().unwrap();
    let g = Gate {
        name: "net".into(),
        command: CommandSpec::new("curl", &["https://example.com"]),
        required: true,
    };
    let r = execute(
        &plan(vec![Stage {
            name: "s".into(),
            gates: vec![g, ok_gate("b")],
        }]),
        &sandbox(d.path()),
    )
    .unwrap();
    assert!(
        matches!(&r.outcome, RunOutcome::Error { stage, gate, message } if stage == "s" && gate == "net" && message.contains("curl"))
    );
    assert_eq!(r.skipped, vec!["s/b"]);
}

#[test]
fn plans_are_validated_and_parsed() {
    let d = tempfile::tempdir().unwrap();
    let s = sandbox(d.path());
    let msg = |p: RunPlan| match execute(&p, &s) {
        Err(PlanError::Invalid(m)) => m,
        other => panic!("{other:?}"),
    };
    let mut p = plan(vec![Stage {
        name: "a".into(),
        gates: vec![ok_gate("x")],
    }]);
    p.run_id = " ".into();
    assert_eq!(msg(p), "run_id is empty");
    assert_eq!(msg(plan(vec![])), "no stages");
    assert_eq!(
        msg(plan(vec![
            Stage {
                name: "a".into(),
                gates: vec![ok_gate("x")]
            },
            Stage {
                name: "b".into(),
                gates: vec![]
            }
        ])),
        "stage 1 has no gates"
    );
    assert_eq!(
        msg(plan(vec![
            Stage {
                name: "a".into(),
                gates: vec![ok_gate("x")]
            },
            Stage {
                name: "a".into(),
                gates: vec![ok_gate("y")]
            }
        ])),
        "duplicate stage name a"
    );
    let mut p = plan(vec![Stage {
        name: "a".into(),
        gates: vec![ok_gate("x")],
    }]);
    p.budget.max_cost_usd = 0.0;
    assert_eq!(msg(p), "budget must be positive");

    let text = r#"
run_id = "run-7"
work_item = "WI-0007"
intent = "Add CSV export"

[budget]
max_wall_ms = 120000
max_cost_usd = 2.5

[[stages]]
name = "test"

[[stages.gates]]
name = "cargo test"
command = { program = "cargo", args = ["test", "--workspace"] }

[[stages.gates]]
name = "fmt"
required = false
command = { program = "cargo", args = ["fmt", "--check"], cwd = "crates" }
"#;
    let p = RunPlan::from_toml(text).unwrap();
    assert_eq!(p.prior_cost_usd, 0.0);
    assert!(p.stages[0].gates[0].required);
    assert_eq!(p.stages[0].gates[0].command.cwd, ".");
    assert!(!p.stages[0].gates[1].required);
    assert_eq!(p.stages[0].gates[1].command.cwd, "crates");
    assert!(p.validate().is_ok());
    assert!(matches!(
        RunPlan::from_toml("run_id = "),
        Err(PlanError::Parse(_))
    ));
}

#[test]
fn evidence_is_complete_and_honest() {
    let d = tempfile::tempdir().unwrap();
    let s = sandbox(d.path());
    let p = plan(vec![
        Stage {
            name: "build".into(),
            gates: vec![ok_gate("compile"), bad_gate("optional-lint", false)],
        },
        Stage {
            name: "test".into(),
            gates: vec![bad_gate("unit", true), ok_gate("e2e")],
        },
    ]);
    let r = execute(&p, &s).unwrap();
    let e = evidence(&p, &r, &s);
    assert_eq!(
        (e.run_id.as_str(), e.work_item.as_str(), e.intent.as_str()),
        ("run-1", "WI-0001", "Fix parser crash")
    );
    let checks: Vec<(&str, bool, &str)> = e
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.passed, c.detail.as_str()))
        .collect();
    assert_eq!(
        checks,
        vec![
            ("build/compile", true, "exit 0"),
            ("build/optional-lint", false, "exit 1 (optional)"),
            ("test/unit", false, "exit 1")
        ]
    );
    assert_eq!(
        e.not_checked,
        Some(vec![
            "skipped: test/e2e".to_string(),
            "network not isolated".to_string(),
            "filesystem not isolated".to_string()
        ])
    );
    assert_eq!(
        e.actions,
        vec![
            "ran build/compile",
            "ran build/optional-lint",
            "ran test/unit"
        ]
    );
    assert_eq!(e.cost.generation, 0.25);
    assert_eq!(e.completeness(), Ok(()));
}
