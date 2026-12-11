//! The general path (GEN, WF-10): handle any work item end to end.
//!
//! 1. Plan (lp-plan). Questions → stop and return them to a human (HUM-06).
//! 2. Create a branch `lp/<work item id>` from `base` and a worktree for it.
//! 3. Implement: an `Edit` model call in the worktree (cheapest model first).
//! 4. Commit the worktree's changes on the branch, then verify independently with
//!    lp-verify (producer = implementer run, verifier = a different run; VER-02).
//! 5. On failure, retry with feedback (failed layers, scope violations, tampering),
//!    escalating models per the router (MOD-02); at most `max_attempts`.
//! 6. Always remove the worktree; leave the branch for a human to review and merge
//!    (Launchpad never merges in this version).
//!
//! Every model call's usage and the final verification go into the report and an
//! evidence bundle (EVD-01).

use lp_core::Actor;
use lp_exec::{CommandSpec, ExecPolicy};
use lp_ledger::EvidenceBundle;
use lp_model::{ModelGateway, Router, Usage};
use lp_plan::{Plan, WorkRequest};
use lp_verify::{LayerStatus, TamperFinding, VerificationReport};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Base revision to branch from, e.g. `main`.
    pub base: String,
    /// Model routing.
    pub router: Router,
    /// Implementation attempts at most (≥ 1).
    pub max_attempts: usize,
    /// Build command for verification.
    pub build: Option<CommandSpec>,
    /// Test command for verification.
    pub test: Option<CommandSpec>,
    /// Lint command for verification.
    pub lint: Option<CommandSpec>,
    /// Execution policy for verification commands.
    pub policy: ExecPolicy,
    /// Paths the change may never touch, in addition to the plan's scope.
    pub protected: Vec<String>,
    /// A short description of the repository for the planner.
    pub repo_summary: String,
    /// Run id prefix; implementer runs are `{prefix}-impl-{n}`, the verifier `{prefix}-verify`.
    pub run_prefix: String,
    /// Reject changes that introduce new compiler warnings (ratchet).
    pub warnings_ratchet: bool,
    /// Optional path to append JSONL run events to (INT-07).
    pub events_path: Option<PathBuf>,
}

/// How the run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentOutcome {
    /// The plan asks questions; nothing was changed.
    NeedsClarification {
        /// The questions.
        questions: Vec<String>,
    },
    /// A verified change is on the branch, ready for human review.
    Verified {
        /// Branch name.
        branch: String,
    },
    /// Every attempt failed verification.
    Failed {
        /// Branch name (holds the last attempt's commit, if any).
        branch: String,
    },
    /// Run paused at a human approval stage.
    AwaitingApproval {
        /// Branch name (holds the commits so far).
        branch: String,
        /// Stage id awaiting approval.
        stage: String,
        /// Role required to approve the stage.
        role: String,
    },
}

/// One implementation attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    /// 0-based attempt number.
    pub number: usize,
    /// Stage id within the workflow.
    pub stage: String,
    /// Model used.
    pub model: String,
    /// Model usage.
    pub usage: Usage,
    /// Whether the implementer changed any file.
    pub changed_files: bool,
    /// First 500 characters of the model's reply.
    pub reply: String,
    /// Actions denied during this attempt.
    pub denied_actions: Vec<String>,
    /// Whether this attempt passed its stage check.
    pub passed: bool,
    /// Verification report (absent when nothing changed).
    pub verification: Option<VerificationReport>,
}

/// The full report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentReport {
    /// Work item id.
    pub work_item: String,
    /// The plan.
    pub plan: Plan,
    /// Usage of the planning calls.
    pub plan_usage: Vec<Usage>,
    /// Attempts in order.
    pub attempts: Vec<Attempt>,
    /// Baseline compiler warnings on `base`, when the warnings ratchet ran.
    pub warnings_baseline: Option<usize>,
    /// Workflow name and version (`{name}@{version}`), when run via a workflow.
    pub workflow: Option<String>,
    /// Wall-clock duration of the planning phase in milliseconds (NFR-03).
    #[serde(default)]
    pub plan_ms: u64,
    /// Wall-clock duration of model implementation attempts in milliseconds (NFR-03).
    #[serde(default)]
    pub implement_ms: u64,
    /// Wall-clock duration of verification layers in milliseconds (NFR-03).
    #[serde(default)]
    pub verify_ms: u64,
    /// Total wall-clock duration of the run in milliseconds (NFR-03).
    #[serde(default)]
    pub total_ms: u64,
    /// Outcome.
    pub outcome: AgentOutcome,
}

/// Errors that stop a run before any outcome.
#[derive(Debug, Error)]
pub enum AgentError {
    /// Planning failed.
    #[error(transparent)]
    Plan(#[from] lp_plan::PlanError),
    /// A git operation failed.
    #[error("git failed: {0}")]
    Git(String),
    /// Execution error (worktree).
    #[error(transparent)]
    Exec(#[from] lp_exec::ExecError),
    /// Verification could not run (not a failed verification).
    #[error(transparent)]
    Verify(#[from] lp_verify::VerifyError),
    /// Model error during implementation.
    #[error(transparent)]
    Model(#[from] lp_model::ModelError),
    /// `max_attempts` is 0.
    #[error("max_attempts must be at least 1")]
    NoAttempts,
    /// No test command configured for a `tests_fail` stage or a `strict` workflow.
    #[error("no test command configured")]
    NoTestCommand,
    /// Workflow lookup or execution error.
    #[error("workflow error: {0}")]
    Workflow(String),
    /// Resume called when the previous report is not awaiting approval for the given stage.
    #[error("not awaiting approval for stage: {0}")]
    NotAwaiting(String),
}

/// The implementation prompt. Contains, in order: `You are implementing work item {id}: {title}.`;
/// the description; `Goal: {intent.goal}`; a line `Acceptance criteria:` followed by
/// `- {id}: {text}` lines; a line `Steps:` followed by `- {description}` lines; a line
/// `Only change files matching: {scope joined with ", "}` (omitted when scope is empty);
/// `Never delete or weaken existing tests. Add tests for new behavior.`;
/// `Do not add dependencies that are not listed in .launchpad/approved-dependencies.`;
/// `Do not run git commands; Launchpad commits and verifies your changes.`;
/// `Shell commands are blocked, so do not try any (no builds or tests either): read and edit
/// files directly, then end with one line saying what you changed.`;
/// and, when `feedback` is non-empty, a line `Your previous attempt failed verification:`
/// followed by the feedback.
pub fn implement_prompt(request: &WorkRequest, plan: &Plan, feedback: &str) -> String {
    // GEN-01
    let mut lines = vec![
        format!(
            "You are implementing work item {}: {}.",
            request.id, request.title
        ),
        request.description.clone(),
        format!("Goal: {}", plan.intent.goal),
        "Acceptance criteria:".to_string(),
    ];
    for c in &plan.acceptance {
        lines.push(format!("- {}: {}", c.id, c.text));
    }
    lines.push("Steps:".to_string());
    for s in &plan.steps {
        lines.push(format!("- {}", s.description));
    }
    if !plan.scope.is_empty() {
        lines.push(format!(
            "Only change files matching: {}",
            plan.scope.join(", ")
        ));
    }
    lines.push("Never delete or weaken existing tests. Add tests for new behavior.".to_string());
    lines.push(
        "Do not add dependencies that are not listed in .launchpad/approved-dependencies."
            .to_string(),
    );
    lines.push("Do not run git commands; Launchpad commits and verifies your changes.".to_string());
    lines.push(
        "Shell commands are blocked, so do not try any (no builds or tests either): never call \
         the Bash or terminal tool. Use only your file viewing, searching and editing tools to read \
         and edit files directly, then end with one line saying what you changed."
            .to_string(),
    );
    if !feedback.is_empty() {
        lines.push("Your previous attempt failed verification:".to_string());
        lines.push(feedback.to_string());
    }
    lines.join("\n")
}

/// Feedback text for a failed verification: one line per failed layer
/// `- {layer}: {detail}` (followed by any non-empty `output_tail` lines indented by four spaces),
/// one per scope violation `- scope: {path} ({reason})`, one per tamper finding
/// `- tests: {path}: {kind}` where kind is `deleted`, `tests removed {before}→{after}`, or
/// `assertions removed {before}→{after}`, or `- tests: {from}: moved out of test paths to {path}`.
/// Layer names snake_case.
pub fn feedback(report: &VerificationReport) -> String {
    // VER-05
    let mut lines = Vec::new();
    for layer in &report.layers {
        if layer.status == LayerStatus::Failed {
            let name = serde_json::to_string(&layer.layer)
                .map(|s| s.trim_matches('"').to_string())
                .unwrap_or_default();
            lines.push(format!("- {name}: {}", layer.detail));
            if !layer.output_tail.is_empty() {
                for tail_line in layer.output_tail.lines() {
                    lines.push(format!("    {tail_line}"));
                }
            }
        }
    }
    for v in &report.scope_violations {
        lines.push(format!("- scope: {} ({})", v.path, v.reason));
    }
    for t in &report.tamper {
        let line = match t {
            TamperFinding::TestFileDeleted { path } => format!("- tests: {path}: deleted"),
            TamperFinding::TestFileMovedOut { from, path } => {
                format!("- tests: {from}: moved out of test paths to {path}")
            }
            TamperFinding::TestsRemoved {
                path,
                before,
                after,
            } => format!("- tests: {path}: tests removed {before}→{after}"),
            TamperFinding::AssertionsRemoved {
                path,
                before,
                after,
            } => format!("- tests: {path}: assertions removed {before}→{after}"),
        };
        lines.push(line);
    }
    lines.join("\n")
}

/// Run the general path using the built-in `change` workflow.
pub fn run(
    repo: &Path,
    request: &WorkRequest,
    gateway: &dyn ModelGateway,
    config: &AgentConfig,
) -> Result<AgentReport, AgentError> {
    let workflow = lp_workflow::builtin()
        .into_iter()
        .find(|w| w.name == "change")
        .ok_or_else(|| AgentError::Workflow("builtin 'change' workflow not found".to_string()))?;
    run_workflow(repo, request, gateway, config, &workflow)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EffectiveSettings {
    max_attempts: usize,
    escalate_models: bool,
    warnings_ratchet: bool,
}

fn effective_settings(
    config: &AgentConfig,
    workflow: &lp_workflow::Workflow,
) -> Result<EffectiveSettings, AgentError> {
    if config.max_attempts == 0 {
        return Err(AgentError::NoAttempts);
    }
    match workflow.harness {
        lp_workflow::Harness::Light => Ok(EffectiveSettings {
            max_attempts: 1,
            escalate_models: false,
            warnings_ratchet: false,
        }),
        lp_workflow::Harness::Standard => Ok(EffectiveSettings {
            max_attempts: config.max_attempts,
            escalate_models: true,
            warnings_ratchet: config.warnings_ratchet,
        }),
        lp_workflow::Harness::Strict => {
            if config.test.is_none() {
                return Err(AgentError::NoTestCommand);
            }
            Ok(EffectiveSettings {
                max_attempts: config.max_attempts,
                escalate_models: true,
                warnings_ratchet: true,
            })
        }
    }
}

/// Run a workflow stage by stage. See the crate docs for the sequence. Details:
/// - Branch `lp/{id}` is created from `base` (`git branch -f lp/{id} base`, so re-runs start
///   fresh), and a worktree for it under a new temporary directory
///   (`git worktree add <dir> lp/{id}`), using `GIT_CEILING_DIRECTORIES` as elsewhere.
/// - Stages run in order; each stage gets up to `max_attempts` attempts, numbered from 0 within
///   the stage, with models from `router.model_for(Implement, n)`.
/// - Before each attempt after the first, the worktree is reset to the branch tip
///   (`git reset --hard` and `git clean -fd` in the worktree) only if the previous attempt
///   produced no commit; otherwise the next attempt builds on the previous commit.
/// - After an implementation call, if `git status --porcelain` in the worktree is empty,
///   the attempt records `changed_files: false, verification: None` and counts as failed
///   with feedback `- no files were changed`.
/// - Otherwise changed paths are checked against the stage scope using `lp_repo::is_test_path`;
///   any violation discards the attempt's changes and retries with feedback.
/// - In-scope changes are committed as `lp: {title} [{stage id}] (attempt {n})` with author
///   `Launchpad <launchpad@localhost>`, then checked according to `stage.check`
///   (`tests_fail`, `tests_pass`, or `none`).
/// - When `warnings_ratchet` is true and `build` is configured, computes
///   `lp_verify::baseline_warnings` on `base` once before the first attempt and passes it as
///   `warnings_baseline` to every `tests_pass` verification's `VerifyPlan`.
/// - Last stage passed → `Verified`; any stage out of attempts → `Failed`. The worktree is always removed.
pub fn run_workflow(
    repo: &Path,
    request: &WorkRequest,
    gateway: &dyn ModelGateway,
    config: &AgentConfig,
    workflow: &lp_workflow::Workflow,
) -> Result<AgentReport, AgentError> {
    run_workflow_inner(repo, request, gateway, config, workflow, None)
}

/// Run a workflow stage by stage using a pre-built plan instead of calling the planning model (UX-06).
pub fn run_workflow_with_plan(
    repo: &Path,
    request: &WorkRequest,
    plan: Plan,
    gateway: &dyn ModelGateway,
    config: &AgentConfig,
    workflow: &lp_workflow::Workflow,
) -> Result<AgentReport, AgentError> {
    run_workflow_inner(repo, request, gateway, config, workflow, Some(plan))
}

fn run_workflow_inner(
    repo: &Path,
    request: &WorkRequest,
    gateway: &dyn ModelGateway,
    config: &AgentConfig,
    workflow: &lp_workflow::Workflow,
    prebuilt_plan: Option<Plan>,
) -> Result<AgentReport, AgentError> {
    // GEN-01, GEN-02, RT-03, VER-02, MOD-02, HUM-06, UX-06, NFR-03
    let total_start = std::time::Instant::now();
    let effective = effective_settings(config, workflow)?;
    let workflow_tag = Some(format!("{}@{}", workflow.name, workflow.version));

    let plan_start = std::time::Instant::now();
    let (planned, plan_source) = match prebuilt_plan {
        Some(plan) => (
            lp_plan::Planned {
                plan,
                usage: Vec::new(),
            },
            "description",
        ),
        None => (
            lp_plan::make_plan(gateway, &config.router, request, &config.repo_summary)?,
            "model",
        ),
    };
    let plan_ms = plan_start.elapsed().as_millis() as u64;
    emit_event(
        config,
        serde_json::json!({
            "kind": "planned",
            "work_item": request.id,
            "at_unix_ms": now_unix_ms(),
            "questions": planned.plan.questions.len(),
            "source": plan_source,
        }),
    );
    if lp_plan::needs_clarification(&planned.plan) {
        let questions = planned.plan.questions.clone();
        emit_event(
            config,
            serde_json::json!({
                "kind": "finished",
                "work_item": request.id,
                "at_unix_ms": now_unix_ms(),
                "outcome": "questions",
            }),
        );
        return Ok(AgentReport {
            work_item: request.id.clone(),
            plan: planned.plan,
            plan_usage: planned.usage,
            attempts: Vec::new(),
            warnings_baseline: None,
            workflow: workflow_tag,
            plan_ms,
            implement_ms: 0,
            verify_ms: 0,
            total_ms: total_start.elapsed().as_millis() as u64,
            outcome: AgentOutcome::NeedsClarification { questions },
        });
    }

    let warnings_baseline = match (effective.warnings_ratchet, config.build.as_ref()) {
        (true, Some(build)) => Some(lp_verify::baseline_warnings(
            repo,
            &config.base,
            build,
            &config.policy,
        )?),
        _ => None,
    };

    let branch = format!("lp/{}", request.id);
    reclaim_stale_worktree(repo, &branch);
    git_in(repo, &["branch", "-f", &branch, &config.base])?;

    let (attempts, outcome, implement_ms, verify_ms) = run_stages(
        repo,
        request,
        &planned.plan,
        warnings_baseline,
        &branch,
        gateway,
        config,
        workflow,
        &effective,
        0,
    )?;

    emit_event(
        config,
        serde_json::json!({
            "kind": "finished",
            "work_item": request.id,
            "at_unix_ms": now_unix_ms(),
            "outcome": outcome_label(&outcome),
        }),
    );

    Ok(AgentReport {
        work_item: request.id.clone(),
        plan: planned.plan,
        plan_usage: planned.usage,
        attempts,
        warnings_baseline,
        workflow: workflow_tag,
        plan_ms,
        implement_ms,
        verify_ms,
        total_ms: total_start.elapsed().as_millis() as u64,
        outcome,
    })
}

/// Resume a workflow paused at `AwaitingApproval` for `approved_stage` on the same branch.
pub fn resume_workflow(
    repo: &Path,
    previous: &AgentReport,
    approved_stage: &str,
    gateway: &dyn ModelGateway,
    config: &AgentConfig,
    workflow: &lp_workflow::Workflow,
) -> Result<AgentReport, AgentError> {
    let effective = effective_settings(config, workflow)?;
    let branch = match &previous.outcome {
        AgentOutcome::AwaitingApproval { branch, stage, .. } if stage == approved_stage => {
            branch.clone()
        }
        _ => return Err(AgentError::NotAwaiting(approved_stage.to_string())),
    };
    let approved_idx = workflow
        .stages
        .iter()
        .position(|s| s.id == approved_stage)
        .ok_or_else(|| {
            AgentError::Workflow(format!("stage {approved_stage} not found in workflow"))
        })?;
    let request = WorkRequest {
        id: previous.work_item.clone(),
        title: previous.plan.intent.goal.clone(),
        description: String::new(),
    };
    let warnings_baseline = if effective.warnings_ratchet {
        match (previous.warnings_baseline, config.build.as_ref()) {
            (Some(n), _) => Some(n),
            (None, Some(build)) => Some(lp_verify::baseline_warnings(
                repo,
                &config.base,
                build,
                &config.policy,
            )?),
            (None, None) => None,
        }
    } else {
        None
    };
    let resume_start = std::time::Instant::now();
    let (new_attempts, outcome, new_implement_ms, new_verify_ms) = run_stages(
        repo,
        &request,
        &previous.plan,
        warnings_baseline,
        &branch,
        gateway,
        config,
        workflow,
        &effective,
        approved_idx + 1,
    )?;
    emit_event(
        config,
        serde_json::json!({
            "kind": "finished",
            "work_item": previous.work_item,
            "at_unix_ms": now_unix_ms(),
            "outcome": outcome_label(&outcome),
        }),
    );
    let mut attempts = previous.attempts.clone();
    attempts.extend(new_attempts);
    Ok(AgentReport {
        work_item: previous.work_item.clone(),
        plan: previous.plan.clone(),
        plan_usage: previous.plan_usage.clone(),
        attempts,
        warnings_baseline,
        workflow: previous.workflow.clone(),
        plan_ms: previous.plan_ms,
        implement_ms: previous.implement_ms + new_implement_ms,
        verify_ms: previous.verify_ms + new_verify_ms,
        total_ms: previous.total_ms + resume_start.elapsed().as_millis() as u64,
        outcome,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_stages(
    repo: &Path,
    request: &WorkRequest,
    plan: &Plan,
    warnings_baseline: Option<usize>,
    branch: &str,
    gateway: &dyn ModelGateway,
    config: &AgentConfig,
    workflow: &lp_workflow::Workflow,
    effective: &EffectiveSettings,
    start_stage: usize,
) -> Result<(Vec<Attempt>, AgentOutcome, u64, u64), AgentError> {
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let wt_dir = std::env::temp_dir().join(format!("launchpad-agent-{pid}-{nanos}"));
    let wt_str = wt_dir.to_string_lossy().into_owned();
    git_in(repo, &["worktree", "add", &wt_str, branch])?;

    let loop_res = (|| -> Result<(Vec<Attempt>, AgentOutcome, u64, u64), AgentError> {
        let mut attempts = Vec::new();
        let mut implement_ms = 0u64;
        let mut verify_ms = 0u64;
        let mut prev_committed = true;
        let total_stages = workflow.stages.len();

        for (stage_idx, stage) in workflow.stages.iter().enumerate().skip(start_stage) {
            if stage.check == lp_workflow::StageCheck::Approval {
                let role = stage.role.clone().unwrap_or_else(|| "approver".to_string());
                emit_event(
                    config,
                    serde_json::json!({
                        "kind": "awaiting_approval",
                        "work_item": request.id,
                        "at_unix_ms": now_unix_ms(),
                        "stage": stage.id,
                        "role": role,
                    }),
                );
                return Ok((
                    attempts,
                    AgentOutcome::AwaitingApproval {
                        branch: branch.to_string(),
                        stage: stage.id.clone(),
                        role,
                    },
                    implement_ms,
                    verify_ms,
                ));
            }
            let mut prev_feedback = String::new();
            let mut stage_passed = false;

            let stage_attempts = stage.max_attempts.unwrap_or(effective.max_attempts);
            for n in 0..stage_attempts {
                if (stage_idx > start_stage || n > 0) && !prev_committed {
                    git_in(&wt_dir, &["reset", "--hard"])?;
                    git_in(&wt_dir, &["clean", "-fd"])?;
                }

                let model = if !stage.models.is_empty() {
                    stage.models[n.min(stage.models.len() - 1)].clone()
                } else {
                    let model_idx = if effective.escalate_models { n } else { 0 };
                    config
                        .router
                        .model_for(lp_model::Stage::Implement, model_idx)
                        .to_string()
                };
                emit_event(
                    config,
                    serde_json::json!({
                        "kind": "attempt_started",
                        "work_item": request.id,
                        "at_unix_ms": now_unix_ms(),
                        "stage": stage.id,
                        "attempt": n,
                        "model": model,
                    }),
                );
                let prompt = stage_prompt(
                    request,
                    plan,
                    stage,
                    stage_idx + 1,
                    total_stages,
                    &prev_feedback,
                );
                let req = lp_model::ModelRequest {
                    stage: lp_model::Stage::Implement,
                    model: model.clone(),
                    prompt,
                    mode: lp_model::Mode::Edit,
                    workdir: Some(wt_dir.clone()),
                    timeout_s: 900,
                };
                let impl_start = std::time::Instant::now();
                let resp = match gateway.complete(&req) {
                    Ok(resp) => resp,
                    Err(e) if e.is_quota() => {
                        // The next attempt escalates to the next model, which may draw on another
                        // quota pool; the run does not die on one provider's limit.
                        implement_ms += impl_start.elapsed().as_millis() as u64;
                        prev_committed = false;
                        prev_feedback = format!("- model {model} unavailable: quota reached");
                        attempts.push(Attempt {
                            number: n,
                            stage: stage.id.clone(),
                            model,
                            usage: lp_model::Usage::default(),
                            changed_files: false,
                            reply: String::new(),
                            denied_actions: Vec::new(),
                            passed: false,
                            verification: None,
                        });
                        emit_attempt_finished(
                            config,
                            &request.id,
                            &stage.id,
                            n,
                            false,
                            true,
                            &prev_feedback,
                        );
                        continue;
                    }
                    Err(e) if e.is_timeout() => lp_model::ModelResponse {
                        text: format!("(the model ran out of time: {e})"),
                        status: "TIMEOUT".into(),
                        usage: lp_model::Usage::default(),
                        denied_actions: Vec::new(),
                        provider: gateway.name().to_string(),
                        model: model.clone(),
                    },
                    Err(e) => return Err(e.into()),
                };
                implement_ms += impl_start.elapsed().as_millis() as u64;
                let reply = truncate_reply(&resp.text);
                let denied_actions = resp.denied_actions;

                let checked = check_attempt(
                    repo,
                    &wt_dir,
                    branch,
                    &request.title,
                    plan,
                    stage,
                    n,
                    Produced {
                        model,
                        usage: resp.usage,
                        reply,
                        denied_actions,
                    },
                    config,
                    warnings_baseline,
                )?;
                verify_ms += checked.verify_ms;
                prev_committed = checked.committed;
                let passed = checked.attempt.passed;
                let changed = checked.attempt.changed_files;
                if !passed {
                    prev_feedback = checked.feedback;
                }
                attempts.push(checked.attempt);
                emit_attempt_finished(
                    config,
                    &request.id,
                    &stage.id,
                    n,
                    passed,
                    changed,
                    &prev_feedback,
                );
                if passed {
                    stage_passed = true;
                    break;
                }
            }

            if !stage_passed {
                return Ok((
                    attempts,
                    AgentOutcome::Failed {
                        branch: branch.to_string(),
                    },
                    implement_ms,
                    verify_ms,
                ));
            }
        }

        Ok((
            attempts,
            AgentOutcome::Verified {
                branch: branch.to_string(),
            },
            implement_ms,
            verify_ms,
        ))
    })();

    let _ = git_in(repo, &["worktree", "remove", "--force", &wt_str]);
    loop_res
}

/// What an implementer left behind: who produced the change and what they said.
#[derive(Debug, Clone, Default)]
pub struct Produced {
    /// Model (or agent) that made the change.
    pub model: String,
    /// Model usage.
    pub usage: Usage,
    /// The producer's reply, truncated.
    pub reply: String,
    /// Actions denied while producing it.
    pub denied_actions: Vec<String>,
}

/// One checked attempt.
#[derive(Debug, Clone)]
pub struct Checked {
    /// The attempt as recorded in the report.
    pub attempt: Attempt,
    /// Feedback for the next try (empty when the attempt passed).
    pub feedback: String,
    /// Whether the attempt's change stays committed on the branch.
    pub committed: bool,
    /// Time spent verifying, in milliseconds.
    pub verify_ms: u64,
}

/// The rules every producer works under, model or agent.
pub const RULES: &[&str] = &[
    "Never delete or weaken existing tests. Add tests for new behavior.",
    "Do not add dependencies that are not listed in .launchpad/approved-dependencies.",
    "Do not run git commands; Launchpad commits and verifies your changes.",
    "Change files only inside the workdir, and only what the current stage allows.",
];

/// Check the uncommitted change in `wt_dir` (a worktree of `branch`) against one stage: nothing
/// changed, stage scope and budgets (both discard the change), then commit and run the stage's
/// check. The same check serves a model's attempt and an agent's (`work.check`).
#[allow(clippy::too_many_arguments)]
pub fn check_attempt(
    repo: &Path,
    wt_dir: &Path,
    branch: &str,
    title: &str,
    plan: &Plan,
    stage: &lp_workflow::Stage,
    n: usize,
    produced: Produced,
    config: &AgentConfig,
    warnings_baseline: Option<usize>,
) -> Result<Checked, AgentError> {
    let Produced {
        model,
        usage,
        reply,
        denied_actions,
    } = produced;
    let record =
        |changed_files: bool, passed: bool, verification: Option<VerificationReport>| Attempt {
            number: n,
            stage: stage.id.clone(),
            model: model.clone(),
            usage,
            changed_files,
            reply: reply.clone(),
            denied_actions: denied_actions.clone(),
            passed,
            verification,
        };
    let discard = |attempt: Attempt, feedback: String| -> Result<Checked, AgentError> {
        git_in(wt_dir, &["reset", "--hard"])?;
        git_in(wt_dir, &["clean", "-fd"])?;
        Ok(Checked {
            attempt,
            feedback,
            committed: false,
            verify_ms: 0,
        })
    };

    // Stage first: git then compares content, not file metadata, so a file put back exactly
    // (even with different line endings under core.autocrlf) is not a change.
    git_in(wt_dir, &["add", "-A"])?;
    let status = git_in(wt_dir, &["status", "--porcelain", "-uall"])?;
    if status.trim().is_empty() {
        return Ok(Checked {
            attempt: record(false, false, None),
            feedback: "- no files were changed".to_string(),
            committed: false,
            verify_ms: 0,
        });
    }
    let violations = check_stage_scope(&status, stage);
    if !violations.is_empty() {
        return discard(record(true, false, None), violations.join("\n"));
    }
    if stage.max_changed_files.is_some() || stage.max_changed_lines.is_some() {
        let (files, lines) = measure_uncommitted_diff(wt_dir, &status)?;
        let files_exceeded = stage.max_changed_files.is_some_and(|max| files > max);
        let lines_exceeded = stage.max_changed_lines.is_some_and(|max| lines > max);
        if files_exceeded || lines_exceeded {
            let max_files = stage
                .max_changed_files
                .map_or_else(|| "-".to_string(), |m| m.to_string());
            let max_lines = stage
                .max_changed_lines
                .map_or_else(|| "-".to_string(), |m| m.to_string());
            return discard(
                record(true, false, None),
                format!(
                    "- {}: the change is too large: {files} files (budget {max_files}), {lines} lines changed (budget {max_lines}); make a smaller, surgical change",
                    stage.id
                ),
            );
        }
    }

    let msg = format!("lp: {title} [{}] (attempt {n})", stage.id);
    git_in(
        wt_dir,
        &[
            "-c",
            "user.name=Launchpad",
            "-c",
            "user.email=launchpad@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            &msg,
        ],
    )?;

    let verify_start = std::time::Instant::now();
    let (passed, feedback_text, verification, committed) = match stage.check {
        lp_workflow::StageCheck::TestsFail => {
            let test_cmd = config.test.as_ref().ok_or(AgentError::NoTestCommand)?;
            let sandbox = lp_exec::Sandbox::new(wt_dir, config.policy.clone())?;
            let out = sandbox.run(test_cmd)?;
            let passed = !out.success();
            if passed {
                (true, String::new(), None, true)
            } else {
                git_in(wt_dir, &["reset", "--hard", "HEAD~1"])?;
                (
                    false,
                    format!(
                        "- {}: the tests passed, but they must fail before the change",
                        stage.id
                    ),
                    None,
                    false,
                )
            }
        }
        lp_workflow::StageCheck::TestsPass => {
            let verify_plan = lp_verify::VerifyPlan {
                base: config.base.clone(),
                head: branch.to_string(),
                scope: lp_verify::ScopePolicy {
                    allowed: plan.scope.clone(),
                    protected: config.protected.clone(),
                },
                build: config.build.clone(),
                test: config.test.clone(),
                lint: config.lint.clone(),
                warnings_baseline,
                policy: config.policy.clone(),
                producer: Actor::Launchpad {
                    run_id: format!("{}-impl-{n}", config.run_prefix),
                },
                verifier: Actor::Launchpad {
                    run_id: format!("{}-verify", config.run_prefix),
                },
            };
            let report = lp_verify::verify(repo, &verify_plan)?;
            let fb = if report.passed {
                String::new()
            } else {
                feedback(&report)
            };
            (report.passed, fb, Some(report), true)
        }
        lp_workflow::StageCheck::None => (true, String::new(), None, true),
        lp_workflow::StageCheck::Command => {
            let command_str = stage.command.as_deref().ok_or_else(|| {
                AgentError::Workflow(format!("stage {}: missing command", stage.id))
            })?;
            let mut parts = command_str.split_whitespace();
            let program = parts.next().ok_or_else(|| {
                AgentError::Workflow(format!("stage {}: empty command", stage.id))
            })?;
            let args: Vec<&str> = parts.collect();
            let cmd = CommandSpec::new(program, &args);
            let sandbox = lp_exec::Sandbox::new(wt_dir, config.policy.clone())?;
            let out = sandbox.run(&cmd)?;
            if out.success() {
                (true, String::new(), None, true)
            } else {
                let code = out
                    .exit_code
                    .map_or_else(|| "signal".to_string(), |c| c.to_string());
                let mut lines = vec![format!(
                    "- {}: {command_str} failed (exit {code})",
                    stage.id
                )];
                let tail = lp_verify::output_tail(&out.stdout, &out.stderr, 20);
                for tail_line in tail.lines() {
                    lines.push(format!("    {tail_line}"));
                }
                (false, lines.join("\n"), None, true)
            }
        }
        lp_workflow::StageCheck::Approval => {
            return Err(AgentError::Workflow(format!(
                "stage {} is an approval stage: people approve it",
                stage.id
            )));
        }
    };
    Ok(Checked {
        attempt: record(true, passed, verification),
        feedback: feedback_text,
        committed,
        verify_ms: verify_start.elapsed().as_millis() as u64,
    })
}

/// Evidence bundle for a report: run id `{prefix}`, intent = plan goal, claims none,
/// actions `planned`, `attempt {n} with {model}` per attempt, checks = the last verification's
/// layers (name = layer snake_case, passed = status passed, detail = layer detail; skipped
/// layers are listed in `not_checked` as `{layer}: {detail}`), `not_checked` also lists
/// `network not isolated` and `filesystem not isolated`. For `NeedsClarification` there are
/// no checks and `not_checked` = `["no change was made: clarification needed"]`.
/// Cost terms stay zero (prices are not known here); token usage is in the report.
pub fn evidence(report: &AgentReport, config: &AgentConfig) -> EvidenceBundle {
    // EVD-01
    let mut actions = vec!["planned".to_string()];
    let multi_stage = report
        .attempts
        .first()
        .is_some_and(|first| report.attempts.iter().any(|a| a.stage != first.stage));
    let verified = matches!(report.outcome, AgentOutcome::Verified { .. });
    for (idx, a) in report.attempts.iter().enumerate() {
        actions.push(format!("attempt {} with {}", a.number, a.model));
        if multi_stage {
            let next_diff_stage = report
                .attempts
                .get(idx + 1)
                .is_some_and(|next| next.stage != a.stage);
            let is_last_verified = idx + 1 == report.attempts.len() && verified;
            if next_diff_stage || is_last_verified {
                actions.push(format!("stage {} passed", a.stage));
            }
        }
    }

    if let AgentOutcome::AwaitingApproval { stage, role, .. } = &report.outcome {
        actions.push(format!("stage {stage} awaiting approval ({role})"));
    }

    let (checks, not_checked) = match &report.outcome {
        AgentOutcome::NeedsClarification { .. } => (
            Vec::new(),
            Some(vec!["no change was made: clarification needed".to_string()]),
        ),
        AgentOutcome::Verified { .. }
        | AgentOutcome::Failed { .. }
        | AgentOutcome::AwaitingApproval { .. } => {
            let mut checks = Vec::new();
            let mut not_checked = Vec::new();
            if let Some(ver) = report
                .attempts
                .iter()
                .rev()
                .find_map(|a| a.verification.as_ref())
            {
                for layer in &ver.layers {
                    let name = serde_json::to_string(&layer.layer)
                        .map(|s| s.trim_matches('"').to_string())
                        .unwrap_or_default();
                    if layer.status == LayerStatus::Skipped {
                        not_checked.push(format!("{name}: {}", layer.detail));
                    } else {
                        checks.push(lp_ledger::CheckResult {
                            name,
                            passed: layer.status == LayerStatus::Passed,
                            detail: layer.detail.clone(),
                        });
                    }
                }
            }
            not_checked.push("network not isolated".to_string());
            not_checked.push("filesystem not isolated".to_string());
            (checks, Some(not_checked))
        }
    };

    EvidenceBundle {
        run_id: config.run_prefix.clone(),
        work_item: report.work_item.clone(),
        intent: report.plan.intent.goal.clone(),
        instructions_in_force: Vec::new(),
        claims: Vec::new(),
        actions,
        checks,
        not_checked,
        cost: lp_ledger::CostTerms::default(),
    }
}

/// A run that died (killed, quota, power) leaves its temporary worktree holding `branch`, so the
/// next run of the same work item cannot reset the branch. Reclaim such a worktree when the
/// process named in its path (`launchpad-agent-<pid>-...`) is no longer running.
fn reclaim_stale_worktree(repo: &Path, branch: &str) {
    let Ok(list) = git_in(repo, &["worktree", "list", "--porcelain"]) else {
        return;
    };
    let mut path: Option<String> = None;
    for line in list.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(p.to_string());
        } else if line.strip_prefix("branch refs/heads/") == Some(branch) {
            let Some(p) = path.take() else { continue };
            let name = p.rsplit(['/', '\\']).next().unwrap_or("");
            let pid = name
                .strip_prefix("launchpad-agent-")
                .and_then(|rest| rest.split('-').next())
                .and_then(|n| n.parse::<u32>().ok());
            if let Some(pid) = pid
                && pid != std::process::id()
                && !process_alive(pid)
            {
                let _ = git_in(repo, &["worktree", "remove", "--force", &p]);
                let _ = git_in(repo, &["worktree", "prune"]);
            }
        }
    }
}

fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")))
            .unwrap_or(true)
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(true)
    }
}

fn git_in(dir: &Path, args: &[&str]) -> Result<String, AgentError> {
    let abs = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| AgentError::Git(e.to_string()))?
            .join(dir)
    };
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    if let Some(parent) = abs.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd.output().map_err(|e| AgentError::Git(e.to_string()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(AgentError::Git(stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn stage_prompt(
    request: &WorkRequest,
    plan: &Plan,
    stage: &lp_workflow::Stage,
    stage_num: usize,
    total_stages: usize,
    feedback: &str,
) -> String {
    let mut lines = vec![
        implement_prompt(request, plan, ""),
        format!(
            "Stage {} ({} of {}): {}",
            stage.id, stage_num, total_stages, stage.instruction
        ),
    ];
    match stage.scope {
        lp_workflow::StageScope::Tests => {
            lines.push("In this stage change only test files.".to_string());
        }
        lp_workflow::StageScope::Code => {
            lines.push("In this stage do not change test files.".to_string());
        }
        lp_workflow::StageScope::Any => {}
    }
    if !feedback.is_empty() {
        lines.push("Your previous attempt failed verification:".to_string());
        lines.push(feedback.to_string());
    }
    lines.join("\n")
}

fn porcelain_paths(status: &str) -> Vec<String> {
    status
        .lines()
        .filter_map(|line| {
            if line.len() <= 3 {
                return None;
            }
            let rest = &line[3..];
            let path = rest.split_once(" -> ").map_or(rest, |(_, new)| new);
            Some(path.trim_matches('"').to_string())
        })
        .collect()
}

fn measure_uncommitted_diff(wt_dir: &Path, status: &str) -> Result<(usize, usize), AgentError> {
    let files = porcelain_paths(status).len();
    let numstat = git_in(wt_dir, &["diff", "--cached", "--numstat"])?;
    let mut lines: usize = numstat
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let added = parts.next()?.parse::<usize>().ok().unwrap_or(0);
            let deleted = parts.next()?.parse::<usize>().ok().unwrap_or(0);
            Some(added + deleted)
        })
        .sum();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("?? ") {
            let path = rest.trim_matches('"');
            if let Ok(content) = std::fs::read_to_string(wt_dir.join(path)) {
                lines += content.lines().count();
            }
        }
    }
    Ok((files, lines))
}

fn check_stage_scope(status: &str, stage: &lp_workflow::Stage) -> Vec<String> {
    let mut violations = Vec::new();
    for path in porcelain_paths(status) {
        let is_test = lp_repo::is_test_path(&path);
        match stage.scope {
            lp_workflow::StageScope::Tests if !is_test => {
                violations.push(format!(
                    "- stage scope: {path} ({}: only test files may change)",
                    stage.id
                ));
            }
            lp_workflow::StageScope::Code if is_test => {
                violations.push(format!(
                    "- stage scope: {path} ({}: test files may not change)",
                    stage.id
                ));
            }
            _ => {}
        }
    }
    violations
}

fn truncate_reply(text: &str) -> String {
    text.chars().take(500).collect()
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn outcome_label(outcome: &AgentOutcome) -> &'static str {
    match outcome {
        AgentOutcome::NeedsClarification { .. } => "questions",
        AgentOutcome::Verified { .. } => "verified",
        AgentOutcome::Failed { .. } => "failed",
        AgentOutcome::AwaitingApproval { .. } => "awaiting_approval",
    }
}

/// The first meaningful line of an attempt's feedback, for live progress (at most 160 chars).
fn failure_reason(feedback: &str) -> Option<String> {
    let first = feedback
        .lines()
        .map(|l| l.trim().trim_start_matches("- ").trim())
        .find(|l| !l.is_empty())?;
    let mut failing: Vec<&str> = Vec::new();
    for l in feedback.lines().map(str::trim) {
        if let Some(name) = l
            .strip_prefix("---- ")
            .and_then(|r| r.strip_suffix(" stdout ----"))
            && !failing.contains(&name)
        {
            failing.push(name);
        }
    }
    let detail = if failing.is_empty() {
        feedback
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with("error[") || l.starts_with("error:"))
            .filter(|l| {
                !l.starts_with("error: test failed") && !l.starts_with("error: could not compile")
            })
            .map(str::to_string)
    } else {
        let more = if failing.len() > 3 {
            format!(" and {} more", failing.len() - 3)
        } else {
            String::new()
        };
        Some(format!(
            "failing: {}{more}",
            failing
                .iter()
                .take(3)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        ))
    };
    let line = match detail {
        Some(d) => format!("{first}; {d}"),
        None => first.to_string(),
    };
    let mut out: String = line.chars().take(160).collect();
    if line.chars().count() > 160 {
        out.push('…');
    }
    Some(out)
}

fn emit_attempt_finished(
    config: &AgentConfig,
    work_item: &str,
    stage: &str,
    attempt: usize,
    passed: bool,
    changed_files: bool,
    feedback: &str,
) {
    let mut event = serde_json::json!({
        "kind": "attempt_finished",
        "work_item": work_item,
        "at_unix_ms": now_unix_ms(),
        "stage": stage,
        "attempt": attempt,
        "passed": passed,
        "changed_files": changed_files,
    });
    if !passed && let Some(reason) = failure_reason(feedback) {
        event["reason"] = serde_json::Value::String(reason);
    }
    emit_event(config, event);
}

fn emit_event(config: &AgentConfig, event: serde_json::Value) {
    let Some(path) = config.events_path.as_ref() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(line) = serde_json::to_string(&event) else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_reply_keeps_first_500_chars() {
        assert_eq!(truncate_reply("short"), "short");
        let long = "é".repeat(600);
        let truncated = truncate_reply(&long);
        assert_eq!(truncated.chars().count(), 500);
    }

    fn sample_config() -> AgentConfig {
        AgentConfig {
            base: "main".into(),
            router: Router {
                plan: "p".into(),
                implement: vec!["cheap".into(), "strong".into()],
                review: "r".into(),
            },
            max_attempts: 3,
            build: Some(CommandSpec::new("git", &["--version"])),
            test: Some(CommandSpec::new("git", &["--version"])),
            lint: None,
            policy: ExecPolicy::dev_default(),
            protected: vec![],
            repo_summary: String::new(),
            run_prefix: "run".into(),
            warnings_ratchet: false,
            events_path: None,
        }
    }

    fn sample_workflow(harness: lp_workflow::Harness) -> lp_workflow::Workflow {
        lp_workflow::Workflow {
            schema: 1,
            name: "w".into(),
            title: "W".into(),
            version: "1.0.0".into(),
            principle: "p".into(),
            source: None,
            harness,
            stages: vec![],
            extends: None,
        }
    }

    #[test]
    fn effective_settings_reflects_harness() {
        let mut cfg = sample_config();
        cfg.warnings_ratchet = true;
        let light = effective_settings(&cfg, &sample_workflow(lp_workflow::Harness::Light));
        assert!(matches!(
            light,
            Ok(EffectiveSettings {
                max_attempts: 1,
                escalate_models: false,
                warnings_ratchet: false,
            })
        ));

        let standard = effective_settings(&cfg, &sample_workflow(lp_workflow::Harness::Standard));
        assert!(matches!(
            standard,
            Ok(EffectiveSettings {
                max_attempts: 3,
                escalate_models: true,
                warnings_ratchet: true,
            })
        ));

        cfg.warnings_ratchet = false;
        let strict = effective_settings(&cfg, &sample_workflow(lp_workflow::Harness::Strict));
        assert!(matches!(
            strict,
            Ok(EffectiveSettings {
                max_attempts: 3,
                escalate_models: true,
                warnings_ratchet: true,
            })
        ));

        cfg.test = None;
        assert!(matches!(
            effective_settings(&cfg, &sample_workflow(lp_workflow::Harness::Strict)),
            Err(AgentError::NoTestCommand)
        ));

        cfg.max_attempts = 0;
        assert!(matches!(
            effective_settings(&cfg, &sample_workflow(lp_workflow::Harness::Standard)),
            Err(AgentError::NoAttempts)
        ));
    }
}

#[cfg(test)]
mod failure_reason_tests {
    use super::failure_reason;

    #[test]
    fn progress_says_why_an_attempt_failed() {
        let fb = "- test: exit 101\n    failures:\n\n    ---- a_test stdout ----\n    panicked\n    failures:\n        a_test\n";
        assert_eq!(
            failure_reason(fb).as_deref(),
            Some("test: exit 101; failing: a_test")
        );
        let fb = "- build: exit 101\n    error[E0063]: missing field `no_plan` in initializer of `DoRequest`\n    error: could not compile `lp-cli`";
        assert_eq!(
            failure_reason(fb).as_deref(),
            Some(
                "build: exit 101; error[E0063]: missing field `no_plan` in initializer of `DoRequest`"
            )
        );
        assert_eq!(
            failure_reason("- no files were changed").as_deref(),
            Some("no files were changed")
        );
        assert_eq!(failure_reason(""), None);
    }
}
