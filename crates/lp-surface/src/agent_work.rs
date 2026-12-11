//! Agent-driven work (WI-086): an outside agent (Claude Code, Antigravity, OpenCode, …) edits
//! files in a worktree Launchpad prepared, and asks Launchpad to check each workflow stage.
//! The agent is held to exactly the checks a model is held to: stage scope, budgets, the
//! stage's check and, at the end, full verification. Approval stays with people.

use std::path::{Path, PathBuf};

use lp_ledger::FileLedger;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{CallError, RepoConfig, cargo_target_dir, parse_command};

/// What Launchpad remembers about one piece of agent-driven work.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Session {
    id: String,
    title: String,
    description: String,
    workflow: String,
    version: String,
    /// Index of the stage the agent is working on; equal to the stage count once finished.
    stage: usize,
    base: String,
    #[serde(default)]
    warnings_baseline: Option<usize>,
    #[serde(default)]
    baseline_done: bool,
    #[serde(default)]
    client: Option<String>,
    #[serde(default)]
    closed: bool,
}

fn failed(e: impl std::fmt::Display) -> CallError {
    CallError::Failed(e.to_string())
}

fn lp(root: &Path) -> PathBuf {
    root.join(".launchpad")
}

fn session_path(root: &Path, id: &str) -> PathBuf {
    lp(root).join("agent").join(format!("{id}.json"))
}

fn worktree_path(root: &Path, id: &str) -> PathBuf {
    let abs = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    lp(&abs).join("worktrees").join(id)
}

fn run_path(root: &Path, id: &str) -> PathBuf {
    lp(root).join("runs").join(format!("{id}.json"))
}

/// Ids name files and worktrees, so they stay plain: letters, digits, `-` and `_`.
fn checked_id(obj: &Map<String, Value>) -> Result<String, CallError> {
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| CallError::InvalidInput("id must be a string".to_string()))?;
    if !valid_id(id) {
        return Err(CallError::InvalidInput(format!(
            "id {id:?} may contain only letters, digits, '-' and '_'"
        )));
    }
    Ok(id.to_string())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn write_json(path: &Path, v: &impl Serialize) -> Result<(), CallError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    let text = serde_json::to_string_pretty(v).map_err(failed)?;
    std::fs::write(path, text).map_err(|e| failed(format!("cannot write {}: {e}", path.display())))
}

fn load_session(root: &Path, id: &str) -> Result<Session, CallError> {
    let path = session_path(root, id);
    let text = std::fs::read_to_string(&path)
        .map_err(|_| failed(format!("no agent work {id}: start it with work.begin")))?;
    serde_json::from_str(&text).map_err(|e| failed(format!("{}: {e}", path.display())))
}

fn git(dir: &Path, args: &[&str]) -> Result<String, CallError> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| failed(format!("git: {e}")))?;
    if !out.status.success() {
        return Err(failed(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn emit(root: &Path, event: Value) {
    use std::io::Write as _;
    let path = lp(root).join("events.jsonl");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{event}");
    }
}

/// The next free `WI-NNNN` id in this repository.
fn next_id(root: &Path) -> String {
    let mut max = 0u32;
    for dir in ["requests", "runs", "agent", "worktrees"] {
        let Ok(entries) = std::fs::read_dir(lp(root).join(dir)) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let stem = name.trim_end_matches(".json");
            if let Some(n) = stem
                .strip_prefix("WI-")
                .filter(|d| d.len() == 4)
                .and_then(|d| d.parse::<u32>().ok())
            {
                max = max.max(n);
            }
        }
    }
    format!("WI-{:04}", max + 1)
}

fn agent_config(root: &Path, id: &str, base: &str) -> Result<lp_agent::AgentConfig, CallError> {
    let cfg = RepoConfig::load(root).map_err(failed)?;
    let target = cargo_target_dir(root).map_err(failed)?;
    let scan = lp_repo::scan(root).map_err(failed)?;
    let t = target.as_deref();
    let build = cfg
        .build
        .as_deref()
        .or_else(|| scan.commands.build.first().map(String::as_str))
        .and_then(|s| parse_command(s, t));
    let test = cfg
        .test
        .as_deref()
        .or_else(|| scan.commands.test.first().map(String::as_str))
        .and_then(|s| parse_command(s, t));
    let lint = cfg.lint.as_deref().and_then(|s| parse_command(s, t));
    Ok(lp_agent::AgentConfig {
        base: base.to_string(),
        router: lp_model::Router {
            plan: "agent".to_string(),
            implement: vec!["agent".to_string()],
            review: "agent".to_string(),
        },
        max_attempts: 3,
        build,
        test,
        lint,
        policy: lp_exec::ExecPolicy::dev_default(),
        protected: vec![
            ".git/".to_string(),
            ".github/".to_string(),
            ".launchpad/".to_string(),
        ],
        repo_summary: String::new(),
        run_prefix: format!("run-{id}"),
        warnings_ratchet: true,
        events_path: Some(lp(root).join("events.jsonl")),
    })
}

fn stage_view(st: &lp_workflow::Stage) -> Value {
    json!({
        "id": st.id,
        "promise": lp_workflow::stage_promise(st),
        "instruction": st.instruction,
        "check": st.check,
    })
}

fn approved(root: &Path, id: &str, stage: &str) -> bool {
    std::fs::read_to_string(lp(root).join("approvals.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .any(|v| {
            v.get("work_item").and_then(Value::as_str) == Some(id)
                && v.get("stage").and_then(Value::as_str) == Some(stage)
        })
}

/// `work.begin`: prepare a worktree on `lp/<id>` and hand the agent its brief.
pub fn begin(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| CallError::InvalidInput("title must be a string".to_string()))?
        .to_string();
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let id = if obj.contains_key("id") {
        checked_id(obj)?
    } else {
        next_id(root)
    };
    let workflow_name = match obj.get("workflow").and_then(Value::as_str) {
        Some(w) if w != "auto" => w.to_string(),
        _ if lp_workflow::Vocabulary::load(root)
            .unwrap_or_default()
            .classify(&title)
            .is_some_and(|c| c.workflow.is_some()) =>
        {
            lp_workflow::Vocabulary::load(root)
                .unwrap_or_default()
                .classify(&title)
                .and_then(|c| c.workflow.clone())
                .unwrap_or_default()
        }
        _ => {
            lp_learn::recommend(root, lp_learn::classify_title(&title))
                .map_err(failed)?
                .workflow
        }
    };
    let wf = lp_workflow::find(root, &workflow_name)
        .map_err(|e| failed(format!("workflow {workflow_name}: {e}")))?;

    let wt = worktree_path(root, &id);
    if session_path(root, &id).exists()
        || run_path(root, &id).exists()
        || lp(root)
            .join("requests")
            .join(format!("{id}.json"))
            .exists()
        || wt.exists()
    {
        return Err(failed(format!(
            "{id} already exists; choose another id, or continue it with work.check"
        )));
    }

    let repo_cfg = RepoConfig::load(root).map_err(failed)?;
    let base = obj
        .get("base")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or(repo_cfg.base)
        .or_else(|| {
            // No base configured: the branch the repository has checked out.
            git(root, &["symbolic-ref", "--short", "HEAD"])
                .ok()
                .map(|b| b.trim().to_string())
                .filter(|b| !b.is_empty())
        })
        .unwrap_or_else(|| "main".to_string());
    let cfg = agent_config(root, &id, &base)?;
    if wf.harness == lp_workflow::Harness::Strict && cfg.test.is_none() {
        return Err(failed(format!(
            "{} is a strict workflow and this repository has no test command",
            wf.name
        )));
    }

    let branch = format!("lp/{id}");
    git(root, &["branch", "-f", &branch, &base])?;
    std::fs::create_dir_all(wt.parent().unwrap_or(root)).map_err(failed)?;
    let wt_str = wt.to_string_lossy().into_owned();
    git(root, &["worktree", "add", &wt_str, &branch])?;

    let plan = lp_plan::plan_from_description(&lp_plan::WorkRequest {
        id: id.clone(),
        title: title.clone(),
        description: description.clone(),
    });
    let tag = format!("{}@{}", wf.name, wf.version);
    write_json(
        &lp(root).join("requests").join(format!("{id}.json")),
        &json!({
            "id": id,
            "title": title,
            "description": description,
            "workflow": wf.name,
            "base": base,
            "plan": plan,
            "driven_by": "agent",
        }),
    )?;
    let report = lp_agent::AgentReport {
        work_item: id.clone(),
        plan,
        plan_usage: Vec::new(),
        attempts: Vec::new(),
        warnings_baseline: None,
        workflow: Some(tag.clone()),
        plan_ms: 0,
        implement_ms: 0,
        verify_ms: 0,
        total_ms: 0,
        outcome: lp_agent::AgentOutcome::Failed {
            branch: branch.clone(),
        },
    };
    save_report(root, &id, &report, Some("running"))?;
    let session = Session {
        id: id.clone(),
        title: title.clone(),
        description,
        workflow: wf.name.clone(),
        version: wf.version.clone(),
        stage: 0,
        base,
        warnings_baseline: None,
        baseline_done: false,
        client: obj.get("agent").and_then(Value::as_str).map(str::to_string),
        closed: false,
    };
    write_json(&session_path(root, &id), &session)?;
    emit(
        root,
        json!({"kind": "planned", "work_item": id, "at_unix_ms": now_ms(), "questions": 0, "source": "agent"}),
    );

    let first = wf.stages.first();
    Ok(json!({
        "id": id,
        "title": title,
        "workdir": wt_str,
        "branch": branch,
        "workflow": lp_workflow::sentence(&wf),
        "workflow_name": tag,
        "stages": wf.stages.iter().map(stage_view).collect::<Vec<_>>(),
        "current_stage": first.map(|s| s.id.as_str()),
        "instruction": first.map(|s| s.instruction.as_str()),
        "rules": lp_agent::RULES,
        "next": format!("Edit files in {wt_str} for stage {}, then call work.check with id {id}.", first.map_or("-", |s| s.id.as_str())),
    }))
}

fn save_report(
    root: &Path,
    id: &str,
    report: &lp_agent::AgentReport,
    state: Option<&str>,
) -> Result<(), CallError> {
    let mut v = serde_json::to_value(report).map_err(failed)?;
    if let (Some(state), Some(o)) = (state, v.as_object_mut()) {
        o.insert("state".to_string(), json!(state));
    }
    write_json(&run_path(root, id), &v)
}

fn load_report(root: &Path, id: &str) -> Result<lp_agent::AgentReport, CallError> {
    let path = run_path(root, id);
    let text = std::fs::read_to_string(&path).map_err(|_| failed(format!("no run for {id}")))?;
    serde_json::from_str(&text).map_err(|e| failed(format!("{}: {e}", path.display())))
}

fn proof_of(attempt: &lp_agent::Attempt, check: lp_workflow::StageCheck, feedback: &str) -> Value {
    if let Some(report) = &attempt.verification {
        return Value::Array(
            report
                .layers
                .iter()
                .map(|l| {
                    json!({
                        "name": l.layer,
                        "status": match l.status {
                            lp_verify::LayerStatus::Passed => "proven",
                            lp_verify::LayerStatus::Failed => "failed",
                            lp_verify::LayerStatus::Skipped => "not_checked",
                        },
                        "detail": l.detail,
                    })
                })
                .collect(),
        );
    }
    if !attempt.changed_files || check == lp_workflow::StageCheck::None {
        return json!([]);
    }
    if !attempt.passed && feedback.contains("- stage scope:") {
        return json!([{"name": "scope", "status": "failed"}]);
    }
    if !attempt.passed && feedback.contains("the change is too large") {
        return json!([{"name": "budget", "status": "failed"}]);
    }
    json!([{
        "name": check,
        "status": if attempt.passed { "proven" } else { "failed" },
    }])
}

/// `work.check`: check the agent's change against the current stage.
pub fn check(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let id = checked_id(obj)?;
    let mut session = load_session(root, &id)?;
    if session.closed {
        return Err(failed(format!("{id} was abandoned")));
    }
    let wf = lp_workflow::find(root, &session.workflow).map_err(failed)?;
    if wf.version != session.version {
        return Err(failed(format!(
            "workflow {} changed from {} to {} since {id} began",
            wf.name, session.version, wf.version
        )));
    }
    if session.stage >= wf.stages.len() {
        return Err(failed(format!(
            "{id} is finished; see work.status (nothing more to check)"
        )));
    }
    let mut report = load_report(root, &id)?;
    let branch = format!("lp/{id}");

    // A stage people have approved is passed; one they have not is a gate the agent cannot pass.
    while session.stage < wf.stages.len()
        && wf.stages[session.stage].check == lp_workflow::StageCheck::Approval
    {
        let gate = &wf.stages[session.stage];
        if !approved(root, &id, &gate.id) {
            return Ok(json!({
                "id": id,
                "passed": false,
                "stage": gate.id,
                "approval_needed": true,
                "done": false,
                "feedback": format!("{} needs a person's approval: launchpad approve --id {id} --stage {} --as <you>", gate.id, gate.id),
                "proof": [],
            }));
        }
        session.stage += 1;
    }
    if session.stage >= wf.stages.len() {
        return finish(root, &mut session, report, &wf, &branch);
    }

    let stage = &wf.stages[session.stage];
    let cfg = agent_config(root, &id, &session.base)?;
    let wt = worktree_path(root, &id);
    if !wt.is_dir() {
        return Err(failed(format!("the worktree of {id} is missing")));
    }
    if stage.check == lp_workflow::StageCheck::TestsPass
        && !session.baseline_done
        && wf.harness != lp_workflow::Harness::Light
    {
        if let Some(build) = &cfg.build {
            session.warnings_baseline = Some(
                lp_verify::baseline_warnings(root, &cfg.base, build, &cfg.policy)
                    .map_err(failed)?,
            );
        }
        session.baseline_done = true;
    }
    let n = report
        .attempts
        .iter()
        .filter(|a| a.stage == stage.id)
        .count();
    let agent = obj
        .get("agent")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| session.client.clone());
    let model = agent.map_or_else(|| "agent".to_string(), |a| format!("agent:{a}"));
    let checked = lp_agent::check_attempt(
        root,
        &wt,
        &branch,
        &session.title,
        &report.plan,
        stage,
        n,
        lp_agent::Produced {
            model: model.clone(),
            ..Default::default()
        },
        &cfg,
        session.warnings_baseline,
    )
    .map_err(failed)?;
    let passed = checked.attempt.passed;
    let proof = proof_of(&checked.attempt, stage.check, &checked.feedback);
    report.verify_ms += checked.verify_ms;
    report.warnings_baseline = session.warnings_baseline;
    report.attempts.push(checked.attempt);
    emit(
        root,
        json!({
            "kind": "attempt_finished", "work_item": id, "at_unix_ms": now_ms(),
            "stage": stage.id, "attempt": n, "model": model, "passed": passed,
        }),
    );
    let stage_id = stage.id.clone();

    if !passed {
        save_report(root, &id, &report, Some("running"))?;
        write_json(&session_path(root, &id), &session)?;
        return Ok(json!({
            "id": id,
            "passed": false,
            "stage": stage_id,
            "done": false,
            "approval_needed": false,
            "feedback": checked.feedback,
            "proof": proof,
            "next": format!("Fix the problems above in {}, then call work.check again.", wt.display()),
        }));
    }

    session.stage += 1;
    let next = wf.stages.get(session.stage);
    match next {
        None => {
            let mut out = finish(root, &mut session, report, &wf, &branch)?;
            if let Some(o) = out.as_object_mut() {
                o.insert("stage".to_string(), json!(stage_id));
                o.insert("proof".to_string(), proof);
            }
            Ok(out)
        }
        Some(next)
            if next.check == lp_workflow::StageCheck::Approval
                && !approved(root, &id, &next.id) =>
        {
            let role = next.role.clone().unwrap_or_else(|| "approver".to_string());
            report.outcome = lp_agent::AgentOutcome::AwaitingApproval {
                branch: branch.clone(),
                stage: next.id.clone(),
                role: role.clone(),
            };
            save_report(root, &id, &report, None)?;
            write_json(&session_path(root, &id), &session)?;
            emit(
                root,
                json!({"kind": "awaiting_approval", "work_item": id, "at_unix_ms": now_ms(), "stage": next.id, "role": role}),
            );
            Ok(json!({
                "id": id,
                "passed": true,
                "stage": stage_id,
                "next_stage": next.id,
                "done": false,
                "approval_needed": true,
                "feedback": "",
                "proof": proof,
                "next": format!("Stop here: {} needs a person ({role}) to run: launchpad approve --id {id} --stage {} --as <you>. Then call work.check again.", next.id, next.id),
            }))
        }
        Some(next) => {
            save_report(root, &id, &report, Some("running"))?;
            write_json(&session_path(root, &id), &session)?;
            Ok(json!({
                "id": id,
                "passed": true,
                "stage": stage_id,
                "next_stage": next.id,
                "done": false,
                "approval_needed": false,
                "feedback": "",
                "proof": proof,
                "instruction": next.instruction,
                "next": format!("Stage {stage_id} passed. Now stage {}: {}", next.id, lp_workflow::stage_promise(next)),
            }))
        }
    }
}

/// Record a finished run exactly as `do` records one: report, evidence, ledger.
fn record(
    root: &Path,
    id: &str,
    report: &lp_agent::AgentReport,
    workflow: &str,
    cfg: &lp_agent::AgentConfig,
) -> Result<String, CallError> {
    let at = now_ms();
    let run_id = format!("run-{id}-{at}");
    save_report(root, id, report, None)?;
    let evidence_path = lp(root).join("evidence").join(format!("{run_id}.json"));
    write_json(&evidence_path, &lp_agent::evidence(report, cfg))?;
    let models = report
        .attempts
        .iter()
        .map(|a| lp_ledger::ModelUsage {
            provider: "agent".to_string(),
            model: a.model.clone(),
            input_tokens: 0,
            output_tokens: 0,
        })
        .collect();
    let outcome = match report.outcome {
        lp_agent::AgentOutcome::Verified { .. } => lp_ledger::Outcome::Accepted,
        lp_agent::AgentOutcome::Failed { .. } => lp_ledger::Outcome::Failed,
        _ => lp_ledger::Outcome::Escalated,
    };
    FileLedger::open(lp(root).join("ledger.jsonl"))
        .append_with_evidence(
            lp_ledger::NewEntry {
                run_id: run_id.clone(),
                work_item: id.to_string(),
                work_class: Some(workflow.to_string()),
                actor: lp_core::Actor::Launchpad {
                    run_id: run_id.clone(),
                },
                at_unix_ms: at,
                models,
                costs: lp_ledger::CostTerms::default(),
                outcome,
            },
            &evidence_path,
        )
        .map_err(|e| failed(format!("cannot append to ledger: {e}")))?;
    Ok(run_id)
}

fn remove_worktree(root: &Path, id: &str) {
    let wt = worktree_path(root, id);
    let _ = git(
        root,
        &["worktree", "remove", "--force", &wt.to_string_lossy()],
    );
    let _ = git(root, &["worktree", "prune"]);
}

fn finish(
    root: &Path,
    session: &mut Session,
    mut report: lp_agent::AgentReport,
    wf: &lp_workflow::Workflow,
    branch: &str,
) -> Result<Value, CallError> {
    let id = session.id.clone();
    report.outcome = lp_agent::AgentOutcome::Verified {
        branch: branch.to_string(),
    };
    let cfg = agent_config(root, &id, &session.base)?;
    let run_id = record(root, &id, &report, &wf.name, &cfg)?;
    session.stage = wf.stages.len();
    write_json(&session_path(root, &id), session)?;
    remove_worktree(root, &id);
    emit(
        root,
        json!({"kind": "finished", "work_item": id, "at_unix_ms": now_ms(), "outcome": "verified"}),
    );
    Ok(json!({
        "id": id,
        "passed": true,
        "done": true,
        "approval_needed": false,
        "next_stage": null,
        "feedback": "",
        "run_id": run_id,
        "branch": branch,
        "next": format!("Verified. The change is on {branch}; a person reviews it with: launchpad review --id {id}"),
    }))
}

/// `work.abandon`: stop the work, remove its worktree and record it as failed.
pub fn abandon(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let id = checked_id(obj)?;
    let mut session = load_session(root, &id)?;
    if session.closed {
        return Err(failed(format!("{id} was already abandoned")));
    }
    let wf = lp_workflow::find(root, &session.workflow).map_err(failed)?;
    if session.stage >= wf.stages.len() {
        return Err(failed(format!("{id} is already finished")));
    }
    let mut report = load_report(root, &id)?;
    let branch = format!("lp/{id}");
    report.outcome = lp_agent::AgentOutcome::Failed {
        branch: branch.clone(),
    };
    let cfg = agent_config(root, &id, &session.base)?;
    let run_id = record(root, &id, &report, &wf.name, &cfg)?;
    remove_worktree(root, &id);
    session.closed = true;
    write_json(&session_path(root, &id), &session)?;
    emit(
        root,
        json!({"kind": "finished", "work_item": id, "at_unix_ms": now_ms(), "outcome": "failed"}),
    );
    Ok(json!({"id": id, "abandoned": true, "run_id": run_id, "branch": branch}))
}
