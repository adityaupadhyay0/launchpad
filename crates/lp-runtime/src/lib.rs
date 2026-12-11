//! Runtime (RT): a run is a sequence of stages; each stage has gates (commands that must
//! succeed). The run stops at the first failed required gate (quality at the source) or
//! when the budget is exhausted, and always produces an evidence bundle (EVD-01) that says
//! what was checked, what was not, and what the sandbox did not enforce (EXE-08).
//! The runtime is deterministic and never calls a model (RT-02).

use lp_exec::{CommandSpec, Sandbox};
use lp_ledger::{CheckResult, CostTerms, EvidenceBundle};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Instant;
use thiserror::Error;

/// Limits for a whole run.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    /// Wall-clock limit for the run, milliseconds.
    pub max_wall_ms: u64,
    /// Money limit, USD, including `prior_cost_usd`.
    pub max_cost_usd: f64,
}

/// A gate: a command that must succeed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate {
    /// Name shown in reports, e.g. `cargo test`.
    pub name: String,
    /// The command.
    pub command: CommandSpec,
    /// A failed required gate stops the run; an optional one is recorded only.
    #[serde(default = "yes")]
    pub required: bool,
}

fn yes() -> bool {
    true
}

/// A named group of gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    /// Stage name, e.g. `build`.
    pub name: String,
    /// Gates in order.
    pub gates: Vec<Gate>,
}

/// What to run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunPlan {
    /// Run id.
    pub run_id: String,
    /// Work item id.
    pub work_item: String,
    /// What the change is meant to achieve.
    pub intent: String,
    /// Stages in order.
    pub stages: Vec<Stage>,
    /// Budget.
    pub budget: Budget,
    /// Money already spent on this run before the gates (e.g. model calls), USD.
    #[serde(default)]
    pub prior_cost_usd: f64,
}

/// Result of one gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateReport {
    /// Stage name.
    pub stage: String,
    /// Gate name.
    pub name: String,
    /// Whether it was required.
    pub required: bool,
    /// Exit code 0 and not timed out.
    pub passed: bool,
    /// Exit code.
    pub exit_code: Option<i32>,
    /// Whether it timed out.
    pub timed_out: bool,
    /// Duration, ms.
    pub duration_ms: u64,
    /// Last 2 000 characters of stdout followed by stderr (joined with a newline), for diagnosis.
    pub output_tail: String,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunOutcome {
    /// Every required gate passed.
    Passed,
    /// A required gate failed.
    GateFailed {
        /// Stage name.
        stage: String,
        /// Gate name.
        gate: String,
    },
    /// The budget ran out before a gate could start.
    BudgetExceeded {
        /// `wall_time` or `cost`.
        what: String,
    },
    /// A gate could not be started (policy refusal or spawn failure).
    Error {
        /// Stage name.
        stage: String,
        /// Gate name.
        gate: String,
        /// Error text.
        message: String,
    },
}

/// The full report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunReport {
    /// Run id.
    pub run_id: String,
    /// Work item id.
    pub work_item: String,
    /// Gates that ran, in order.
    pub gates: Vec<GateReport>,
    /// `stage/gate` names that never ran, in plan order.
    pub skipped: Vec<String>,
    /// Outcome.
    pub outcome: RunOutcome,
    /// Wall time of the whole run, ms.
    pub wall_ms: u64,
}

/// Plan errors.
#[derive(Debug, Error)]
pub enum PlanError {
    /// TOML parse error.
    #[error("cannot parse plan: {0}")]
    Parse(String),
    /// The plan is structurally invalid.
    #[error("invalid plan: {0}")]
    Invalid(String),
}

impl RunPlan {
    /// Parse a plan from TOML.
    pub fn from_toml(text: &str) -> Result<Self, PlanError> {
        toml::from_str(text).map_err(|e| PlanError::Parse(e.to_string()))
    }

    /// Structural checks, first failure wins, messages exactly:
    /// `"run_id is empty"`, `"no stages"`, `"stage {i} has no gates"`,
    /// `"duplicate stage name {name}"`, `"budget must be positive"` (max_wall_ms 0 or
    /// max_cost_usd ≤ 0).
    pub fn validate(&self) -> Result<(), PlanError> {
        if self.run_id.trim().is_empty() {
            return Err(PlanError::Invalid("run_id is empty".into()));
        }
        if self.stages.is_empty() {
            return Err(PlanError::Invalid("no stages".into()));
        }
        for (i, stage) in self.stages.iter().enumerate() {
            if stage.gates.is_empty() {
                return Err(PlanError::Invalid(format!("stage {i} has no gates")));
            }
        }
        let mut seen = HashSet::new();
        for stage in &self.stages {
            if !seen.insert(stage.name.as_str()) {
                return Err(PlanError::Invalid(format!(
                    "duplicate stage name {}",
                    stage.name
                )));
            }
        }
        if self.budget.max_wall_ms == 0 || self.budget.max_cost_usd <= 0.0 {
            return Err(PlanError::Invalid("budget must be positive".into()));
        }
        Ok(())
    }
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(count - max_chars).collect()
    }
}

/// Execute a plan in the sandbox. Validates first (an invalid plan is an `Err`).
///
/// For each gate in order: if `prior_cost_usd > max_cost_usd`, stop with
/// `BudgetExceeded { what: "cost" }`; if elapsed wall time ≥ `max_wall_ms`, stop with
/// `BudgetExceeded { what: "wall_time" }`. Otherwise run it. A sandbox error stops the run
/// with `RunOutcome::Error`. A failed required gate stops the run with `GateFailed`;
/// a failed optional gate is recorded and the run continues. Everything not run is listed
/// in `skipped` as `stage/gate`.
pub fn execute(plan: &RunPlan, sandbox: &Sandbox) -> Result<RunReport, PlanError> {
    plan.validate()?;
    let start = Instant::now();

    let mut pairs: Vec<(&str, &Gate)> = Vec::new();
    for stage in &plan.stages {
        for gate in &stage.gates {
            pairs.push((stage.name.as_str(), gate));
        }
    }

    let mut gates = Vec::new();
    let mut skipped = Vec::new();
    let mut outcome = RunOutcome::Passed;

    for (idx, (stage_name, gate)) in pairs.iter().enumerate() {
        // RT-04: enforce budget before each gate
        if plan.prior_cost_usd > plan.budget.max_cost_usd {
            outcome = RunOutcome::BudgetExceeded {
                what: "cost".into(),
            };
            skipped.extend(pairs[idx..].iter().map(|(s, g)| format!("{s}/{}", g.name)));
            break;
        }
        if start.elapsed().as_millis() as u64 >= plan.budget.max_wall_ms {
            outcome = RunOutcome::BudgetExceeded {
                what: "wall_time".into(),
            };
            skipped.extend(pairs[idx..].iter().map(|(s, g)| format!("{s}/{}", g.name)));
            break;
        }

        match sandbox.run(&gate.command) {
            Err(e) => {
                outcome = RunOutcome::Error {
                    stage: (*stage_name).to_string(),
                    gate: gate.name.clone(),
                    message: e.to_string(),
                };
                skipped.extend(
                    pairs[idx + 1..]
                        .iter()
                        .map(|(s, g)| format!("{s}/{}", g.name)),
                );
                break;
            }
            Ok(res) => {
                let passed = res.success();
                let combined = format!("{}\n{}", res.stdout, res.stderr);
                let output_tail = tail_chars(&combined, 2000);
                gates.push(GateReport {
                    stage: (*stage_name).to_string(),
                    name: gate.name.clone(),
                    required: gate.required,
                    passed,
                    exit_code: res.exit_code,
                    timed_out: res.timed_out,
                    duration_ms: res.duration_ms,
                    output_tail,
                });
                // RT-01: stop at the first failed required gate
                if !passed && gate.required {
                    outcome = RunOutcome::GateFailed {
                        stage: (*stage_name).to_string(),
                        gate: gate.name.clone(),
                    };
                    skipped.extend(
                        pairs[idx + 1..]
                            .iter()
                            .map(|(s, g)| format!("{s}/{}", g.name)),
                    );
                    break;
                }
            }
        }
    }

    Ok(RunReport {
        run_id: plan.run_id.clone(),
        work_item: plan.work_item.clone(),
        gates,
        skipped,
        outcome,
        wall_ms: start.elapsed().as_millis() as u64,
    })
}

/// Turn a report into an evidence bundle (EVD-01, VER-07):
/// - `run_id`, `work_item`, `intent` from the plan;
/// - one check per gate report: name `stage/gate`, passed, detail `exit {code}` or
///   `timed out` (and ` (optional)` appended for optional gates);
/// - `not_checked`: each skipped `stage/gate` as `skipped: stage/gate`, then
///   `network not isolated` and `filesystem not isolated` when the sandbox capabilities say so;
/// - `actions`: `ran stage/gate` for each gate that ran;
/// - cost: default except `generation` = `prior_cost_usd`.
pub fn evidence(plan: &RunPlan, report: &RunReport, sandbox: &Sandbox) -> EvidenceBundle {
    let checks = report
        .gates
        .iter()
        .map(|g| {
            let mut detail = if g.timed_out {
                "timed out".to_string()
            } else if let Some(code) = g.exit_code {
                format!("exit {code}")
            } else {
                "exit none".to_string()
            };
            if !g.required {
                detail.push_str(" (optional)");
            }
            CheckResult {
                name: format!("{}/{}", g.stage, g.name),
                passed: g.passed,
                detail,
            }
        })
        .collect();

    let mut not_checked: Vec<String> = report
        .skipped
        .iter()
        .map(|s| format!("skipped: {s}"))
        .collect();
    let caps = sandbox.capabilities();
    if !caps.network_isolated {
        not_checked.push("network not isolated".to_string());
    }
    if !caps.filesystem_isolated {
        not_checked.push("filesystem not isolated".to_string());
    }

    let actions = report
        .gates
        .iter()
        .map(|g| format!("ran {}/{}", g.stage, g.name))
        .collect();

    EvidenceBundle {
        run_id: plan.run_id.clone(),
        work_item: plan.work_item.clone(),
        intent: plan.intent.clone(),
        instructions_in_force: Vec::new(),
        claims: Vec::new(),
        actions,
        checks,
        not_checked: Some(not_checked),
        cost: CostTerms {
            generation: plan.prior_cost_usd,
            ..Default::default()
        },
    }
}
