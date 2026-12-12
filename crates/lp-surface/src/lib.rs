//! Unified governed operation dispatch layer behind every Launchpad surface (INT-10, INT-06, INT-14).

pub mod agent_work;
pub mod http;
pub mod review;
pub mod runs;
pub mod studio;

pub use http::serve_http;
pub use runs::{CheckStatus, RunState, next_action};

use std::path::{Path, PathBuf};

use lp_core::{ActionReach, Actor, DeploymentProfile};
use lp_gov::Verdict;
use lp_ledger::{FileLedger, LedgerError};
use lp_ops::{Effect, Registry};
use lp_workflow::Origin;
use serde_json::{Value, json};
use thiserror::Error;

/// Errors returned by [`Surface::call`].
#[derive(Debug, PartialEq, Error)]
pub enum CallError {
    /// The requested operation is not registered.
    #[error("unknown operation: {0}")]
    UnknownOperation(String),
    /// The input is not a valid JSON object, is missing a required field, or escapes the root.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// The operation has side effects and this surface was started without side effects allowed.
    #[error("operation not allowed: {0}")]
    NotAllowed(String),
    /// The operation requires human approval under the active deployment profile.
    #[error("approval required: {0}")]
    NeedsApproval(String),
    /// The operation is registered but not yet implemented on this surface.
    #[error("operation not implemented: {0}")]
    NotImplemented(String),
    /// The operation failed during execution.
    #[error("operation failed: {0}")]
    Failed(String),
}

/// Unified dispatch layer for all Launchpad operations.
#[derive(Debug, Clone)]
pub struct Surface {
    root: PathBuf,
    allow_side_effects: bool,
    profile: Option<DeploymentProfile>,
    registry: Registry,
    scripted_replies: Option<Vec<lp_model::ScriptedReply>>,
    side_effects_only: Vec<String>,
}

impl Surface {
    /// Create a new [`Surface`] rooted at `root`.
    pub fn new(root: impl Into<PathBuf>, allow_side_effects: bool) -> Self {
        Self {
            root: root.into(),
            allow_side_effects,
            profile: None,
            registry: Registry::builtin(),
            scripted_replies: None,
            side_effects_only: Vec::new(),
        }
    }

    /// Allow these side-effecting operations (and no others) on a surface started without
    /// side effects: the studio may save, import and accept workflows, nothing more.
    pub fn allowing(mut self, ops: &[&str]) -> Self {
        self.side_effects_only = ops.iter().map(|s| s.to_string()).collect();
        self
    }

    /// Attach a [`DeploymentProfile`] to govern side-effecting operations (GOV-01..03, INT-11).
    pub fn with_profile(mut self, profile: DeploymentProfile) -> Self {
        self.profile = Some(profile);
        self
    }

    /// Set scripted model replies for `work.do` (test seam).
    pub fn with_scripted_replies(mut self, replies: Vec<lp_model::ScriptedReply>) -> Self {
        self.scripted_replies = Some(replies);
        self
    }

    /// Return the root directory path for this surface.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Return the builtin operation registry.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Validate and dispatch an operation by name with the given JSON input.
    pub fn call(&self, op: &str, input: &Value) -> Result<Value, CallError> {
        let spec = self
            .registry
            .get(op)
            .ok_or_else(|| CallError::UnknownOperation(op.to_string()))?;

        let obj = input
            .as_object()
            .ok_or_else(|| CallError::InvalidInput("input must be a JSON object".to_string()))?;

        if let Some(required) = spec.input_schema.get("required").and_then(Value::as_array) {
            for field in required {
                if let Some(name) = field.as_str()
                    && !obj.contains_key(name)
                {
                    return Err(CallError::InvalidInput(format!("missing field: {name}")));
                }
            }
        }

        if spec.effect == Effect::SideEffect {
            if let Some(profile) = &self.profile {
                let required = ActionReach::Propose;
                if !lp_gov::reach_allows(profile, required) {
                    let granted = if profile.is_observation_mode() {
                        "observe_only".to_string()
                    } else {
                        serde_json::to_value(profile.reach)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_string))
                            .unwrap_or_else(|| format!("{:?}", profile.reach).to_lowercase())
                    };
                    return Err(CallError::NotAllowed(format!(
                        "{op} needs reach propose; the profile grants {granted}"
                    )));
                }
                let class = spec.decision_class.as_deref().unwrap_or("");
                let actor = Actor::Launchpad {
                    run_id: "surface".to_string(),
                };
                match lp_gov::decide(profile, class, &actor) {
                    Verdict::Allow | Verdict::AllowWithVetoWindow => {}
                    Verdict::RequireApproval => {
                        return Err(CallError::NeedsApproval(format!(
                            "{op} needs approval under decision class {class}"
                        )));
                    }
                    Verdict::Deny => {
                        return Err(CallError::NotAllowed(format!(
                            "{op} is denied under decision class {class}"
                        )));
                    }
                }
            } else if !self.allow_side_effects && !self.side_effects_only.iter().any(|o| o == op) {
                return Err(CallError::NotAllowed(format!(
                    "{op} has side effects; this surface was started without side effects allowed"
                )));
            }
        }

        let resolved_path = if let Some(path_val) = obj.get("path") {
            let path_str = path_val
                .as_str()
                .ok_or_else(|| CallError::InvalidInput("path must be a string".to_string()))?;
            Some((path_str, self.resolve_path(path_str)?))
        } else {
            None
        };

        match op {
            "ops.list" => Ok(self.op_ops_list()),
            "workflows.list" => self.op_workflows_list(),
            "workflows.show" => {
                let name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CallError::InvalidInput("name must be a string".to_string()))?;
                self.op_workflows_show(name)
            }
            "profile.validate" => {
                let (rel, full) = resolved_path
                    .ok_or_else(|| CallError::InvalidInput("missing field: path".to_string()))?;
                op_profile_validate(rel, &full)
            }
            "profile.show" => {
                let (rel, full) = resolved_path
                    .ok_or_else(|| CallError::InvalidInput("missing field: path".to_string()))?;
                op_profile_show(rel, &full)
            }
            "ledger.runs" => {
                let full = resolved_path
                    .map(|(_, full)| full)
                    .unwrap_or_else(|| self.root.join(".launchpad").join("ledger.jsonl"));
                op_ledger_runs(&full)
            }
            "ledger.verify" => {
                let (rel, full) = resolved_path
                    .ok_or_else(|| CallError::InvalidInput("missing field: path".to_string()))?;
                op_ledger_verify(rel, &full)
            }
            "repo.observe" => {
                let target = resolved_path
                    .map(|(_, full)| full)
                    .unwrap_or_else(|| self.root.clone());
                let max_commits = match obj.get("max_commits") {
                    Some(v) => {
                        let n = v.as_u64().ok_or_else(|| {
                            CallError::InvalidInput(
                                "max_commits must be a non-negative integer".to_string(),
                            )
                        })?;
                        let n = usize::try_from(n).map_err(|_| {
                            CallError::InvalidInput("max_commits is out of range".to_string())
                        })?;
                        Some(n)
                    }
                    None => None,
                };
                op_repo_observe(&target, max_commits)
            }
            "work.do" => self.op_work_do(obj),
            "work.begin" => agent_work::begin(&self.root, obj),
            "workflows.describe" => studio::describe(&self.root, obj),
            "workflows.diff" => studio::diff(&self.root, obj),
            "workflows.lint" => studio::lint(obj),
            "workflows.save" => studio::save(&self.root, obj),
            "workflows.export" => studio::export(&self.root, obj),
            "workflows.proposed" => studio::proposed(&self.root),
            "workflows.accept" => studio::accept(&self.root, obj),
            "workflows.import" => studio::import(&self.root, obj),
            "work.check" => agent_work::check(&self.root, obj),
            "work.abandon" => agent_work::abandon(&self.root, obj),
            "learn.scorecard" => {
                let rows = lp_learn::scorecard(&self.root)
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                let markdown = lp_learn::scorecard_markdown(&rows);
                Ok(json!({ "rows": rows, "markdown": markdown }))
            }
            "learn.postmortem" => {
                let run_id = obj.get("run_id").and_then(Value::as_str).ok_or_else(|| {
                    CallError::InvalidInput("run_id must be a string".to_string())
                })?;
                let markdown = lp_learn::postmortem(&self.root, run_id)
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                Ok(json!({ "markdown": markdown }))
            }
            "learn.lessons" => {
                let lessons =
                    lp_learn::lessons(&self.root).map_err(|e| CallError::Failed(e.to_string()))?;
                let runs = FileLedger::open(self.root.join(".launchpad").join("ledger.jsonl"))
                    .entries()
                    .map(|e| e.len())
                    .unwrap_or(0);
                let markdown = lp_learn::lessons_markdown(&lessons, runs);
                Ok(json!({ "lessons": lessons, "markdown": markdown }))
            }
            "learn.classes" => {
                let history: Vec<Value> = lp_learn::classes_from_history(&self.root, 500)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(class, count)| json!({ "class": class, "count": count }))
                    .collect();
                let stats =
                    lp_learn::mine(&self.root).map_err(|e| CallError::Failed(e.to_string()))?;
                let mut recommendations = Vec::with_capacity(lp_learn::WorkClass::ALL.len());
                for class in lp_learn::WorkClass::ALL {
                    let rec = lp_learn::recommend(&self.root, class)
                        .map_err(|e| CallError::Failed(e.to_string()))?;
                    recommendations.push(json!({
                        "class": class,
                        "workflow": rec.workflow,
                        "reason": rec.reason,
                        "runs": rec.runs,
                    }));
                }
                Ok(json!({
                    "history": history,
                    "stats": stats,
                    "recommendations": recommendations,
                }))
            }
            "release.plan" => {
                let plan = lp_deliver::plan_release(&self.root)
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                Ok(json!({
                    "current": plan.current,
                    "next": plan.next,
                    "bump": plan.bump,
                    "notes": plan.notes,
                }))
            }
            "runs.list" => runs::list_runs(&self.root),
            "insights.run" => {
                let ins = self.history(obj)?;
                let markdown = lp_insights::insights_markdown(&ins);
                let proposed = lp_insights::propose_workflows(&ins);
                let stems: Vec<String> = proposed.iter().map(|(f, _)| f.clone()).collect();
                let findings = lp_insights::findings(&ins, &stems);
                let workflows: Vec<Value> = proposed
                    .into_iter()
                    .map(|(file, toml)| json!({ "file": file, "toml": toml }))
                    .collect();
                Ok(json!({
                    "insights": ins,
                    "markdown": markdown,
                    "workflows": workflows,
                    "findings": findings,
                }))
            }
            "style.check" => {
                let conv = lp_style::confirmed::Conventions::load(&self.root)
                    .map_err(|e| CallError::Failed(e.to_string()))?
                    .ok_or_else(|| {
                        CallError::Failed(
                            "no confirmed conventions: run launchpad conventions --confirm-settled"
                                .to_string(),
                        )
                    })?;
                let all = obj
                    .get("all_files")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let base = obj.get("base").and_then(Value::as_str).unwrap_or("HEAD");
                if base.starts_with('-') {
                    return Err(CallError::InvalidInput(format!(
                        "base is not a revision: {base}"
                    )));
                }
                let report = lp_style::check::check(&self.root, &conv, (!all).then_some(base))
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                serde_json::to_value(report).map_err(|e| CallError::Failed(e.to_string()))
            }
            "orchestration.show" => {
                let (o, written) = lp_orch::Orchestration::load_or_default(&self.root)
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                let teams = lp_orch::declared_teams(&self.root);
                let resolved = obj
                    .get("path")
                    .and_then(Value::as_str)
                    .map(|p| o.resolve(p, &teams));
                Ok(
                    serde_json::json!({"orchestration": o, "written": written, "resolved": resolved}),
                )
            }
            "decisions.verify" => {
                let list = lp_orch::record::entries(&self.root)
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                let verified = lp_orch::record::verify_entries(&list);
                Ok(serde_json::json!({
                    "decisions": list,
                    "intact": verified.is_ok(),
                    "error": verified.err().map(|e| e.to_string())
                }))
            }
            "intents.check" => {
                let intents = lp_orch::intent::list(&self.root)
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                let issues = lp_orch::intent::check(&self.root)
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                Ok(serde_json::json!({"intents": intents, "issues": issues}))
            }
            "team.measures" => {
                let days = obj
                    .get("days")
                    .and_then(Value::as_u64)
                    .map_or(90, |d| u32::try_from(d).unwrap_or(u32::MAX));
                serde_json::to_value(lp_orch::measures::measure(&self.root, days, None))
                    .map_err(|e| CallError::Failed(e.to_string()))
            }
            "style.learn" => {
                let style = lp_style::learn(&self.root, &lp_style::Options::default())
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                serde_json::to_value(style).map_err(|e| CallError::Failed(e.to_string()))
            }
            "org.model" => {
                let ins = self.history(obj)?;
                let goal = match obj.get("goal").and_then(Value::as_str) {
                    Some(g) => lp_insights::Goal::parse(g).ok_or_else(|| {
                        CallError::InvalidInput(format!(
                            "goal must be solo, team or organisation: {g}"
                        ))
                    })?,
                    None => lp_insights::Goal::from_mode(&ins.org.mode),
                };
                let plan =
                    lp_insights::intelligence_plan(&ins, goal, &lp_insights::Prices::default());
                let stems: Vec<String> = lp_insights::propose_workflows(&ins)
                    .into_iter()
                    .map(|(f, _)| f)
                    .collect();
                let findings = lp_insights::findings(&ins, &stems);
                Ok(json!({ "org": ins.org, "plan": plan, "findings": findings }))
            }
            "runs.show" | "work.status" => {
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CallError::InvalidInput("id must be a string".to_string()))?;
                runs::show_run(&self.root, id)
            }
            _ => Err(CallError::NotImplemented(op.to_string())),
        }
    }

    /// The repository's history through the shared engine: declared teams from people.toml,
    /// and, unless `days` is given, a window widened (180, 365, 730 days) until there are at
    /// least 400 changes by people.
    fn history(
        &self,
        obj: &serde_json::Map<String, Value>,
    ) -> Result<lp_insights::Insights, CallError> {
        let names = obj.get("names").and_then(Value::as_bool).unwrap_or(false);
        let asked = obj
            .get("days")
            .and_then(Value::as_u64)
            .map(|d| d.clamp(1, 3650) as u32);
        let declared: Vec<(String, Vec<String>)> = lp_org::people::People::load(&self.root)
            .map(|p| {
                p.teams
                    .into_iter()
                    .filter(|t| !t.owns.is_empty())
                    .map(|t| (t.name, t.owns))
                    .collect()
            })
            .unwrap_or_default();
        let windows: Vec<u32> = asked.map_or_else(|| vec![180, 365, 730], |d| vec![d]);
        let mut last = None;
        for (k, days) in windows.iter().enumerate() {
            let opts = lp_insights::Options {
                days: *days,
                names,
                declared_teams: declared.clone(),
                ..lp_insights::Options::default()
            };
            let got = lp_insights::analyze_cached(&self.root, &opts)
                .map_err(|e| CallError::Failed(e.to_string()))?;
            let enough = got.summary.human_commits >= 400 || k + 1 == windows.len();
            last = Some(got);
            if enough {
                break;
            }
        }
        last.ok_or_else(|| CallError::Failed("no history".into()))
    }

    fn resolve_path(&self, path: &str) -> Result<PathBuf, CallError> {
        if path.starts_with('/')
            || path.starts_with('\\')
            || path.contains(':')
            || path.split(['/', '\\']).any(|seg| seg == "..")
        {
            return Err(CallError::InvalidInput(format!(
                "path escapes the root: {path}"
            )));
        }
        Ok(self.root.join(path))
    }

    fn op_ops_list(&self) -> Value {
        let operations: Vec<Value> = self
            .registry
            .list()
            .iter()
            .map(|spec| {
                json!({
                    "name": spec.name,
                    "summary": spec.summary,
                    "effect": spec.effect,
                })
            })
            .collect();
        json!({ "operations": operations })
    }

    fn op_workflows_list(&self) -> Result<Value, CallError> {
        let list = lp_workflow::list(&self.root).map_err(|e| CallError::Failed(e.to_string()))?;
        let workflows: Vec<Value> = list
            .into_iter()
            .map(|(w, origin)| {
                json!({
                    "name": w.name,
                    "version": w.version,
                    "harness": w.harness,
                    "origin": origin_str(origin),
                    "title": w.title,
                })
            })
            .collect();
        Ok(json!({ "workflows": workflows }))
    }

    fn op_workflows_show(&self, name: &str) -> Result<Value, CallError> {
        let workflow =
            lp_workflow::find(&self.root, name).map_err(|e| CallError::Failed(e.to_string()))?;
        let repo_path = self
            .root
            .join(".launchpad")
            .join("workflows")
            .join(format!("{name}.toml"));
        let origin = if repo_path.is_file() {
            Origin::Repo
        } else {
            Origin::Builtin
        };
        Ok(json!({
            "workflow": workflow,
            "origin": origin_str(origin),
        }))
    }

    fn op_work_do(&self, obj: &serde_json::Map<String, Value>) -> Result<Value, CallError> {
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| CallError::InvalidInput("title must be a string".to_string()))?
            .to_string();
        let description = optional_string(obj, "description")?.unwrap_or_default();
        let id = optional_string(obj, "id")?.unwrap_or_else(|| "WI-0000".to_string());
        let workflow = optional_string(obj, "workflow")?.unwrap_or_else(|| "change".to_string());
        let build = optional_string(obj, "build")?;
        let test = optional_string(obj, "test")?;
        let base = optional_string(obj, "base")?;
        let worker = optional_string(obj, "worker")?;
        let plan_only = match obj.get("plan_only") {
            Some(v) => v.as_bool().ok_or_else(|| {
                CallError::InvalidInput("plan_only must be a boolean".to_string())
            })?,
            None => false,
        };
        let no_plan = match obj.get("no_plan") {
            Some(v) => v
                .as_bool()
                .ok_or_else(|| CallError::InvalidInput("no_plan must be a boolean".to_string()))?,
            None => false,
        };
        let max_attempts = match obj.get("max_attempts") {
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| {
                    CallError::InvalidInput(
                        "max_attempts must be a non-negative integer".to_string(),
                    )
                })?;
                usize::try_from(n).map_err(|_| {
                    CallError::InvalidInput("max_attempts is out of range".to_string())
                })?
            }
            None => 3,
        };

        let req = DoRequest {
            repo: self.root.clone(),
            workflow: workflow.clone(),
            id,
            title,
            description,
            base,
            worker,
            max_attempts,
            plan_model: None,
            impl_models: Vec::new(),
            build,
            test,
            plan_only,
            no_plan,
            allow_new_warnings: false,
            resume: false,
            scripted_replies: self.scripted_replies.clone(),
            workflow_override: None,
        };

        match do_work(&req).map_err(CallError::Failed)? {
            DoOutcome::Planned { plan, workflow, .. } => {
                let wf = lp_workflow::find(&self.root, &workflow)
                    .map_err(|e| CallError::Failed(e.to_string()))?;
                let wf_label = format!("{}@{}", wf.name, wf.version);
                if plan.questions.is_empty() {
                    Ok(json!({
                        "outcome": "planned",
                        "workflow": wf_label,
                        "plan": plan,
                    }))
                } else {
                    Ok(json!({
                        "outcome": "questions",
                        "questions": plan.questions,
                        "workflow": wf_label,
                        "plan": plan,
                    }))
                }
            }
            DoOutcome::Ran { report, run_id, .. } => {
                let wf_label = report.workflow.clone();
                match &report.outcome {
                    lp_agent::AgentOutcome::Verified { branch } => Ok(json!({
                        "outcome": "verified",
                        "branch": branch,
                        "workflow": wf_label,
                        "run_id": run_id,
                        "report": report,
                    })),
                    lp_agent::AgentOutcome::Failed { branch } => Ok(json!({
                        "outcome": "failed",
                        "branch": branch,
                        "workflow": wf_label,
                        "run_id": run_id,
                        "report": report,
                    })),
                    lp_agent::AgentOutcome::NeedsClarification { questions } => Ok(json!({
                        "outcome": "questions",
                        "questions": questions,
                        "workflow": wf_label,
                        "run_id": run_id,
                        "report": report,
                    })),
                    lp_agent::AgentOutcome::AwaitingApproval {
                        branch,
                        stage,
                        role,
                    } => Ok(json!({
                        "outcome": "awaiting_approval",
                        "branch": branch,
                        "stage": stage,
                        "role": role,
                        "workflow": wf_label,
                        "run_id": run_id,
                        "report": report,
                    })),
                }
            }
        }
    }
}

fn optional_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, CallError> {
    match obj.get(key) {
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_string()))
            .ok_or_else(|| CallError::InvalidInput(format!("{key} must be a string"))),
        None => Ok(None),
    }
}

fn op_profile_validate(rel: &str, full: &Path) -> Result<Value, CallError> {
    let profile = read_profile(rel, full)?;
    match profile.validate() {
        Ok(()) => Ok(json!({ "ok": true, "errors": [] })),
        Err(errors) => {
            let msgs: Vec<String> = errors.into_iter().map(|e| e.to_string()).collect();
            Ok(json!({ "ok": false, "errors": msgs }))
        }
    }
}

fn op_profile_show(rel: &str, full: &Path) -> Result<Value, CallError> {
    let profile = read_profile(rel, full)?;
    Ok(json!({ "profile": profile }))
}

fn op_ledger_runs(full: &Path) -> Result<Value, CallError> {
    let entries = FileLedger::open(full)
        .entries()
        .map_err(|e| CallError::Failed(e.to_string()))?;
    let runs: Vec<Value> = entries
        .into_iter()
        .map(|e| {
            let tokens: u64 = e
                .entry
                .models
                .iter()
                .map(|m| m.input_tokens + m.output_tokens)
                .sum();
            json!({
                "seq": e.seq,
                "run_id": e.entry.run_id,
                "work_item": e.entry.work_item,
                "workflow": e.entry.work_class,
                "outcome": e.entry.outcome,
                "at_unix_ms": e.entry.at_unix_ms,
                "tokens": tokens,
            })
        })
        .collect();
    Ok(json!({ "runs": runs }))
}

fn op_ledger_verify(rel: &str, full: &Path) -> Result<Value, CallError> {
    std::fs::read_to_string(full)
        .map_err(|e| CallError::Failed(format!("cannot read {rel}: {e}")))?;
    match FileLedger::open(full).verify() {
        Ok(entries) => Ok(json!({
            "ok": true,
            "entries": entries,
            "error": Value::Null,
        })),
        Err(LedgerError::Io(e)) => Err(CallError::Failed(format!("cannot read {rel}: {e}"))),
        Err(e) => Ok(json!({
            "ok": false,
            "entries": Value::Null,
            "error": e.to_string(),
        })),
    }
}

fn op_repo_observe(target: &Path, max_commits: Option<usize>) -> Result<Value, CallError> {
    let mut options = lp_observe::Options::default();
    if let Some(n) = max_commits {
        options.max_commits = n;
    }
    let assessment =
        lp_observe::assess(target, options).map_err(|e| CallError::Failed(e.to_string()))?;
    let markdown = lp_observe::to_markdown(&assessment);
    Ok(json!({
        "assessment": assessment,
        "markdown": markdown,
    }))
}

fn origin_str(origin: Origin) -> &'static str {
    match origin {
        Origin::Builtin => "builtin",
        Origin::Repo => "repo",
        Origin::Team => "team",
        Origin::Org => "org",
    }
}

fn read_profile(rel: &str, full: &Path) -> Result<DeploymentProfile, CallError> {
    let text = std::fs::read_to_string(full)
        .map_err(|e| CallError::Failed(format!("cannot read {rel}: {e}")))?;
    DeploymentProfile::from_toml(&text).map_err(|e| CallError::Failed(e.to_string()))
}

const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

/// Serve Launchpad operations over newline-delimited JSON-RPC 2.0 (MCP stdio transport) (INT-04, INT-14).
pub fn serve_mcp(
    surface: &Surface,
    input: impl std::io::BufRead,
    mut output: impl std::io::Write,
) -> std::io::Result<()> {
    let mut client: Option<String> = None;
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => match handle_mcp_message(surface, &msg, &mut client) {
                Some(resp) => resp,
                None => continue,
            },
            Err(_) => json_rpc_error(Value::Null, -32700, "parse error"),
        };

        let serialized = serde_json::to_string(&response)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        output.write_all(serialized.as_bytes())?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

fn handle_mcp_message(
    surface: &Surface,
    msg: &Value,
    client: &mut Option<String>,
) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params");

    match method {
        "initialize" => {
            let requested = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str);
            *client = params
                .and_then(|p| p.get("clientInfo"))
                .and_then(|c| c.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let protocol_version = requested
                .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);

            Some(json_rpc_result(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "launchpad",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "Launchpad is a governed software engineering platform; side-effecting tools require the server to be started with side effects allowed."
                }),
            ))
        }
        "ping" => Some(json_rpc_result(id, json!({}))),
        "tools/list" => Some(json_rpc_result(
            id,
            json!({
                "tools": surface.registry().to_mcp_tools()
            }),
        )),
        "tools/call" => {
            let name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let default_args = json!({});
            let arguments = params
                .and_then(|p| p.get("arguments"))
                .filter(|v| !v.is_null())
                .unwrap_or(&default_args);

            let op_name = surface
                .registry()
                .list()
                .iter()
                .find(|spec| spec.name.replace('.', "_") == name)
                .map(|spec| spec.name.clone());

            let Some(op) = op_name else {
                return Some(json_rpc_error(id, -32602, &format!("unknown tool: {name}")));
            };

            // An agent's work is recorded under the agent's own name (WI-086).
            let mut arguments = arguments.clone();
            if op.starts_with("work.")
                && let (Some(name), Some(obj)) = (client.as_ref(), arguments.as_object_mut())
                && !obj.contains_key("agent")
            {
                obj.insert("agent".to_string(), json!(name));
            }
            let result = match surface.call(&op, &arguments) {
                Ok(v) => {
                    let text = serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string());
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "structuredContent": v,
                        "isError": false
                    })
                }
                Err(e) => json!({
                    "content": [{ "type": "text", "text": e.to_string() }],
                    "isError": true
                }),
            };
            Some(json_rpc_result(id, result))
        }
        _ => Some(json_rpc_error(
            id,
            -32601,
            &format!("method not found: {method}"),
        )),
    }
}

fn json_rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn json_rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

/// Per-repository configuration loaded from `<repo>/.launchpad/config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct RepoConfig {
    /// Default base git revision.
    pub base: Option<String>,
    /// Default build command line.
    pub build: Option<String>,
    /// Default test command line.
    pub test: Option<String>,
    /// Default lint command line.
    pub lint: Option<String>,
    /// Default worker (`agy` or `claude`).
    pub worker: Option<String>,
    /// Verification cache policy (`keep`, `clean`, or max size in MB; default `1024`).
    pub verify_cache: Option<String>,
    /// Whether to inject lessons into prompts (`on` or `off`; default `on`).
    pub lessons: Option<String>,
    /// Default workflow name (default `auto`).
    pub workflow: Option<String>,
    /// Implementation models, cheapest first, when `--impl-model` is not given.
    pub models: Option<Vec<String>>,
    /// Planning model, when `--plan-model` is not given.
    pub plan_model: Option<String>,
    /// `ask` (default): the planner may stop with questions. `assume`: delegated or unattended
    /// work; the planner states assumptions instead of asking.
    pub questions: Option<String>,
    /// Command line run when a `do`/`incident` run finishes. Placeholders `{id}`, `{outcome}`,
    /// `{title}` and `{branch}` are substituted per argument; the same values are set as
    /// `LP_RUN_ID`, `LP_OUTCOME`, `LP_TITLE` and `LP_BRANCH`.
    pub notify: Option<String>,
    /// Refuse a run whose estimate exceeds this many tokens.
    pub max_tokens_per_run: Option<u64>,
    /// Refuse a run when the last 24 hours' recorded tokens plus its estimate exceed this.
    pub max_tokens_per_day: Option<u64>,
}

/// Policy for cleaning `target/verify` after a `do_work` run (NFR-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VerifyCachePolicy {
    Keep,
    Clean,
    MaxMb(u64),
}

impl RepoConfig {
    /// Load `<repo>/.launchpad/config.toml`. Missing file returns all `None`.
    pub fn load(repo: &Path) -> Result<Self, String> {
        let path = repo.join(".launchpad").join("config.toml");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let cfg: Self =
            toml::from_str(&text).map_err(|e| format!("invalid {}: {e}", path.display()))?;
        cfg.verify_cache_policy()?;
        if let Some(q) = cfg.questions.as_deref()
            && q != "ask"
            && q != "assume"
        {
            return Err(format!(
                "invalid {}: questions '{q}' must be 'ask' or 'assume'",
                path.display()
            ));
        }
        if let Some(lessons) = cfg.lessons.as_deref()
            && lessons != "on"
            && lessons != "off"
        {
            return Err(format!(
                "invalid {}: lessons '{lessons}' must be 'on' or 'off'",
                path.display()
            ));
        }
        Ok(cfg)
    }

    fn verify_cache_policy(&self) -> Result<VerifyCachePolicy, String> {
        match self.verify_cache.as_deref() {
            None => Ok(VerifyCachePolicy::MaxMb(1024)),
            Some("keep") => Ok(VerifyCachePolicy::Keep),
            Some("clean") => Ok(VerifyCachePolicy::Clean),
            Some(s) => match s.parse::<u64>() {
                Ok(n) => Ok(VerifyCachePolicy::MaxMb(n)),
                Err(_) => Err(format!(
                    "invalid verify_cache '{s}': expected 'keep', 'clean', or a whole number of megabytes"
                )),
            },
        }
    }
}

/// Inputs for running work through [`do_work`].
#[derive(Debug, Clone)]
pub struct DoRequest {
    /// Path to the target git repository.
    pub repo: PathBuf,
    /// Name of the workflow to run.
    pub workflow: String,
    /// Work item identifier.
    pub id: String,
    /// Short title of the work item.
    pub title: String,
    /// Detailed description of the work to perform.
    pub description: String,
    /// Base git revision to branch from and verify against.
    pub base: Option<String>,
    /// Worker CLI to use (`agy` or `claude`).
    pub worker: Option<String>,
    /// Maximum number of implementation attempts.
    pub max_attempts: usize,
    /// Model name used for planning and review.
    pub plan_model: Option<String>,
    /// Ordered list of model names used for implementation attempts.
    pub impl_models: Vec<String>,
    /// Optional build command override.
    pub build: Option<String>,
    /// Optional test command override.
    pub test: Option<String>,
    /// When true, only generate and return the plan without executing it.
    pub plan_only: bool,
    /// When true, skip the planning model call and derive the plan from the description.
    pub no_plan: bool,
    /// When true, disable the warnings ratchet.
    pub allow_new_warnings: bool,
    /// When true, resume a paused run awaiting approval instead of starting a new run.
    pub resume: bool,
    /// Optional scripted model replies; when `Some`, `do_work` uses [`lp_model::ScriptedGateway`].
    pub scripted_replies: Option<Vec<lp_model::ScriptedReply>>,
    /// Optional pre-loaded workflow to run instead of looking up `workflow` by name.
    pub workflow_override: Option<lp_workflow::Workflow>,
}

/// Outcome returned by [`do_work`].
#[derive(Debug)]
// One value per run, moved once to the caller: boxing the report would only add noise.
#[allow(clippy::large_enum_variant)]
pub enum DoOutcome {
    /// Returned when `plan_only` is true.
    Planned {
        /// The generated plan.
        plan: lp_plan::Plan,
        /// The resolved workflow name.
        workflow: String,
        /// Recommendation reason when `--workflow auto` was used.
        auto: Option<String>,
    },
    /// Returned when the workflow ran to completion.
    Ran {
        /// The agent execution report.
        report: lp_agent::AgentReport,
        /// Whether the executed workflow had more than one stage.
        multi_stage: bool,
        /// The recorded run identifier.
        run_id: String,
        /// Recommendation reason when `--workflow auto` was used.
        auto: Option<String>,
        /// Result of post-run verification cache cleanup (`Ok(mb)` if removed, `Err(msg)` on failure).
        cache_cleanup: Option<Result<u64, String>>,
    },
}

/// Parse a whitespace-separated command line into a [`lp_exec::CommandSpec`],
/// optionally setting `CARGO_TARGET_DIR`.
pub fn parse_command(line: &str, cargo_target_dir: Option<&str>) -> Option<lp_exec::CommandSpec> {
    let mut parts = line.split_whitespace();
    let program = parts.next()?;
    let args: Vec<&str> = parts.collect();
    let mut spec = lp_exec::CommandSpec::new(program, &args);
    if let Some(dir) = cargo_target_dir {
        spec.env.push(("CARGO_TARGET_DIR".into(), dir.into()));
    }
    Some(spec)
}

/// Return `<absolute repo>/target/verify` when `repo/Cargo.toml` exists.
pub fn cargo_target_dir(repo: &Path) -> Result<Option<String>, String> {
    if repo.join("Cargo.toml").is_file() {
        // absolute, not canonicalize: Windows verbatim (\\?\) paths break some build scripts.
        let abs = std::path::absolute(repo)
            .map_err(|e| format!("cannot resolve {}: {e}", repo.display()))?;
        // A separate dir: on Windows the running launchpad.exe in target/debug is locked.
        Ok(Some(
            abs.join("target")
                .join("verify")
                .to_string_lossy()
                .into_owned(),
        ))
    } else {
        Ok(None)
    }
}

/// Result of importing a skill file into a Launchpad workflow.
#[derive(Debug, Clone)]
pub struct ImportedSkill {
    /// Parsed and validated workflow.
    pub workflow: lp_workflow::Workflow,
    /// Workflow TOML text (with `source` set if it was missing).
    pub toml: String,
    /// Principles from the skill enforced by stages, checks, scopes, or budgets.
    pub enforced: Vec<String>,
    /// Principles from the skill kept as advisory instructions.
    pub advisory: Vec<String>,
}

/// Import a skill file using the repository's resolved gateway and planning model,
/// returning any remaining scripted replies when `LAUNCHPAD_SCRIPTED_REPLIES` is set.
pub fn import_skill_for_repo(
    skill_text: &str,
    source: &str,
    repo: &Path,
    worker: Option<&str>,
    plan_model: Option<&str>,
) -> Result<(ImportedSkill, Option<Vec<lp_model::ScriptedReply>>), String> {
    let repo_cfg = RepoConfig::load(repo)?;
    let worker = worker.or(repo_cfg.worker.as_deref()).unwrap_or("agy");
    let default_plan = match worker {
        "claude" => "haiku",
        _ => "gemini-4-hydrogen-medium",
    };
    let model = plan_model
        .or(repo_cfg.plan_model.as_deref())
        .unwrap_or(default_plan);
    if let Ok(path) = std::env::var("LAUNCHPAD_SCRIPTED_REPLIES") {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
        let replies = parse_scripted_replies(&text)?;
        let gateway = lp_model::ScriptedGateway::new(replies.clone());
        let imported = import_skill(skill_text, source, &gateway, model)?;
        let used = gateway.calls().len();
        let remaining = replies.into_iter().skip(used).collect();
        Ok((imported, Some(remaining)))
    } else {
        let gateway = lp_model::gateway_for(worker).map_err(|e| e.to_string())?;
        let imported = import_skill(skill_text, source, gateway.as_ref(), model)?;
        Ok((imported, None))
    }
}

fn build_import_skill_prompt(skill_text: &str) -> String {
    format!(
        r#"Convert the following skill/rules document into a Launchpad workflow TOML. Do not run commands or read files (they are blocked); answer only from the document below.

Target workflow TOML format:
- `schema = 1` (integer, required)
- `name` (string, required, must match `^[a-z][a-z0-9-]*$`)
- `title` (string, required, human-readable title)
- `version` (string, required, semver `x.y.z`)
- `principle` (string, required, engineering principle summary)
- `source` (optional string, attribution)
- `harness` (string, required: `light` | `standard` | `strict`)
- `[[stages]]` (array of stage tables, at least one; the last stage MUST have `check = "tests_pass"`):
  - `id` (string, required)
  - `instruction` (string, required)
  - `scope` (string, required: `tests` | `code` | `any`)
  - `check` (string, required: `tests_fail` | `tests_pass` | `command` | `approval` | `none`)
  - `command` (string, required when `check = "command"`)
  - `models` (optional array of model name strings)
  - `max_attempts` (optional positive integer)
  - `role` (optional string)
  - `max_changed_lines` (optional positive integer)
  - `max_changed_files` (optional positive integer)

How to map principles from the skill:
- write tests first -> a `tests`-scoped stage with `check = "tests_fail"` before a `code` stage
- root cause before fix -> a reproduce stage
- small or surgical changes -> diff budgets (`max_changed_lines`, `max_changed_files`)
- human review -> an `approval` stage (`check = "approval"`)
- lint or style rules -> a `command` check (`check = "command"`, `command = "..."`)
- verify before done -> the final `tests_pass` stage
- anything not checkable stays in `instruction`

Answer with exactly one JSON object:
{{"workflow_toml": string, "enforced": [string], "advisory": [string]}}
where `enforced` and `advisory` each name the skill's principles in its own words.

Skill document:
{skill_text}"#
    )
}

fn parse_import_skill_answer(
    text: &str,
) -> Result<(lp_workflow::Workflow, String, Vec<String>, Vec<String>), String> {
    let val = lp_model::extract_json(text)
        .ok_or_else(|| "no valid JSON object found in answer".to_string())?;
    let obj = val
        .as_object()
        .ok_or_else(|| "expected a JSON object".to_string())?;
    let workflow_toml = obj
        .get("workflow_toml")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing string field `workflow_toml`".to_string())?
        .to_string();
    let parse_str_list = |key: &str| -> Result<Vec<String>, String> {
        let arr = obj
            .get(key)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("missing array field `{key}`"))?;
        arr.iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("`{key}` entries must be strings"))
            })
            .collect()
    };
    let enforced = parse_str_list("enforced")?;
    let advisory = parse_str_list("advisory")?;
    let workflow = lp_workflow::parse_workflow(&workflow_toml).map_err(|e| e.to_string())?;
    Ok((workflow, workflow_toml, enforced, advisory))
}

/// Import a skill file (SKILL.md, CLAUDE.md, AGENTS.md, or rules file) into a Launchpad workflow
/// by understanding it via a ReadOnly model call.
pub fn import_skill(
    skill_text: &str,
    source: &str,
    gateway: &dyn lp_model::ModelGateway,
    model: &str,
) -> Result<ImportedSkill, String> {
    let prompt = build_import_skill_prompt(skill_text);
    let req = lp_model::ModelRequest {
        stage: lp_model::Stage::Plan,
        model: model.to_string(),
        prompt,
        mode: lp_model::Mode::ReadOnly,
        workdir: None,
        timeout_s: 300,
    };
    let resp = gateway.complete(&req).map_err(|e| e.to_string())?;
    let (mut workflow, mut toml, enforced, advisory) = match parse_import_skill_answer(&resp.text) {
        Ok(parsed) => parsed,
        Err(err) => {
            let repair_prompt = format!(
                "Your previous answer was invalid: {err}. Answer again with only the JSON object."
            );
            let repair_req = lp_model::ModelRequest {
                stage: lp_model::Stage::Plan,
                model: model.to_string(),
                prompt: repair_prompt,
                mode: lp_model::Mode::ReadOnly,
                workdir: None,
                timeout_s: 300,
            };
            let repair_resp = gateway.complete(&repair_req).map_err(|e| e.to_string())?;
            parse_import_skill_answer(&repair_resp.text)?
        }
    };

    if workflow.source.is_none() {
        let source_label = format!("Imported from {source}");
        workflow.source = Some(source_label.clone());
        let escaped = serde_json::to_string(&source_label)
            .map_err(|e| format!("cannot encode source: {e}"))?;
        toml = format!("source = {escaped}\n{toml}");
    }

    Ok(ImportedSkill {
        workflow,
        toml,
        enforced,
        advisory,
    })
}

/// Collect prompt lessons from `.launchpad/lessons.md` and `lp_learn::lessons(repo)`.
pub fn prompt_lessons(repo: &Path, config: &RepoConfig) -> Vec<String> {
    // LRN-05
    if config.lessons.as_deref() == Some("off") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let lessons_path = repo.join(".launchpad").join("lessons.md");
    if let Ok(content) = std::fs::read_to_string(&lessons_path) {
        for line in content.lines() {
            if let Some(text) = line.strip_prefix("- ")
                && !text.is_empty()
            {
                out.push(text.to_string());
            }
        }
    }
    // ORG-11: lessons an admin promoted to the team or organisation library.
    for lesson in lp_org::improve::library_lessons(repo) {
        if !out.contains(&lesson) {
            out.push(lesson);
        }
    }
    if let Ok(derived) = lp_learn::lessons(repo) {
        for lesson in derived {
            if !out.contains(&lesson.guidance) {
                out.push(lesson.guidance);
            }
        }
    }
    out
}

const DEFECT_HOLD: &str = "defect-hold";

/// Put a person's approval before the final stage (ORG-09).
fn add_defect_hold(workflow: &mut lp_workflow::Workflow) {
    let Some(at) = workflow.stages.len().checked_sub(1) else {
        return;
    };
    let mut hold = workflow.stages[at].clone();
    hold.id = DEFECT_HOLD.into();
    hold.instruction = "A person approves this change: this class had an escaped defect.".into();
    hold.check = lp_workflow::StageCheck::Approval;
    hold.role = Some("approver".into());
    hold.command = None;
    hold.after = None;
    hold.before = None;
    workflow.stages.insert(at, hold);
}

/// Plan or execute a work item against a repository.
pub fn do_work(req: &DoRequest) -> Result<DoOutcome, String> {
    // GEN-01, INT-01, MOD-01
    let repo_cfg = RepoConfig::load(&req.repo)?;
    let cache_policy = repo_cfg.verify_cache_policy()?;
    let cargo_target_dir = cargo_target_dir(&req.repo)?;
    let scan = lp_repo::scan(&req.repo).map_err(|e| e.to_string())?;
    let target_ref = cargo_target_dir.as_deref();
    let build = req
        .build
        .as_deref()
        .or(repo_cfg.build.as_deref())
        .or_else(|| scan.commands.build.first().map(String::as_str))
        .and_then(|s| parse_command(s, target_ref));
    let test = req
        .test
        .as_deref()
        .or(repo_cfg.test.as_deref())
        .or_else(|| scan.commands.test.first().map(String::as_str))
        .and_then(|s| parse_command(s, target_ref));
    let lint = repo_cfg
        .lint
        .as_deref()
        .and_then(|s| parse_command(s, target_ref));
    let base = req
        .base
        .clone()
        .or_else(|| repo_cfg.base.clone())
        .unwrap_or_else(|| "main".to_string());

    let languages: Vec<&str> = scan
        .languages
        .iter()
        .take(3)
        .map(|l| l.language.as_str())
        .collect();
    let repo_summary = format!(
        "{} files; languages: {}; build: {}; test: {}",
        scan.files.len(),
        if languages.is_empty() {
            "none".to_string()
        } else {
            languages.join(", ")
        },
        scan.commands.build.first().map_or("none", String::as_str),
        scan.commands.test.first().map_or("none", String::as_str),
    );

    let worker = req
        .worker
        .as_deref()
        .or(repo_cfg.worker.as_deref())
        .unwrap_or("agy");
    let (default_plan, default_impl): (&str, Vec<String>) = match worker {
        "claude" => (
            "haiku",
            vec![
                "haiku".to_string(),
                "sonnet".to_string(),
                "opus".to_string(),
            ],
        ),
        _ => (
            "gemini-4-hydrogen-medium",
            vec![
                "gemini-4-hydrogen-low".to_string(),
                "gemini-4-neon-medium".to_string(),
                "gemini-4-neon-high".to_string(),
            ],
        ),
    };
    let plan_model = req
        .plan_model
        .clone()
        .or_else(|| repo_cfg.plan_model.clone())
        .unwrap_or_else(|| default_plan.to_string());
    let router = lp_model::Router {
        plan: plan_model.clone(),
        implement: if !req.impl_models.is_empty() {
            req.impl_models.clone()
        } else if let Some(models) = repo_cfg.models.clone().filter(|m| !m.is_empty()) {
            models
        } else {
            default_impl
        },
        review: plan_model,
    };

    let mut description = req.description.clone();
    if repo_cfg.questions.as_deref() == Some("assume") {
        description.push_str(
            "\n\nThis work is delegated: do not ask questions. Where something is unclear, choose \
             the most reasonable option and state it as an assumption in intent.uncertainty.",
        );
    }
    let lessons = prompt_lessons(&req.repo, &repo_cfg);
    if !lessons.is_empty() {
        let bullets: Vec<String> = lessons.into_iter().map(|l| format!("- {l}")).collect();
        description.push_str("\n\nLessons from earlier runs in this repository:\n");
        description.push_str(&bullets.join("\n"));
    }

    let raw_request = lp_plan::WorkRequest {
        id: req.id.clone(),
        title: req.title.clone(),
        description: req.description.clone(),
    };

    let request = lp_plan::WorkRequest {
        id: req.id.clone(),
        title: req.title.clone(),
        description,
    };

    let gateway: Box<dyn lp_model::ModelGateway> = if let Some(replies) = &req.scripted_replies {
        Box::new(lp_model::ScriptedGateway::new(replies.clone()))
    } else if let Ok(path) = std::env::var("LAUNCHPAD_SCRIPTED_REPLIES") {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
        let replies = parse_scripted_replies(&text)?;
        Box::new(lp_model::ScriptedGateway::new(replies))
    } else {
        lp_model::gateway_for(worker).map_err(|e| e.to_string())?
    };
    let provider = gateway.name();

    let (resolved_workflow, auto_reason) = if let Some(wf) = &req.workflow_override {
        (wf.name.clone(), None)
    } else if !req.resume
        && req.workflow == "auto"
        && let Some(c) = lp_workflow::Vocabulary::load(&req.repo)
            .unwrap_or_default()
            .classify(&req.title)
            .filter(|c| c.workflow.is_some())
            .cloned()
    {
        // LANG-03: the organisation's own work class decides.
        let wf = c.workflow.unwrap_or_default();
        let reason = format!("{} work uses {wf} (vocabulary)", c.name);
        (wf, Some(reason))
    } else if !req.resume && req.workflow == "auto" {
        // WF-07
        let rec = lp_learn::recommend(&req.repo, lp_learn::classify_title(&req.title))
            .map_err(|e| e.to_string())?;
        (rec.workflow, Some(rec.reason))
    } else {
        (req.workflow.clone(), None)
    };

    let class = lp_learn::classify_title(&req.title);
    let est =
        lp_learn::estimate(&req.repo, class, &resolved_workflow).map_err(|e| e.to_string())?;
    if !req.plan_only {
        check_budget(&req.repo, &repo_cfg, est.map(|e| e.tokens))?;
    }
    let events_path = req.repo.join(".launchpad").join("events.jsonl");
    if let Some(parent) = events_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let event = json!({
        "kind": "estimate",
        "work_item": req.id,
        "class": class,
        "workflow": resolved_workflow,
        "tokens": est.map(|e| e.tokens),
        "runs": est.map(|e| e.runs),
    });
    let mut line = serde_json::to_string(&event).map_err(|e| e.to_string())?;
    line.push('\n');
    {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&events_path)
            .map_err(|e| e.to_string())?;
        file.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    }

    let use_description_plan = req.no_plan
        || (resolved_workflow == "contract-first" && !req.description.trim().is_empty());

    if req.plan_only {
        let plan = if use_description_plan {
            lp_plan::plan_from_description(&raw_request)
        } else {
            lp_plan::make_plan(gateway.as_ref(), &router, &request, &repo_summary)
                .map_err(|e| e.to_string())?
                .plan
        };
        return Ok(DoOutcome::Planned {
            plan,
            workflow: resolved_workflow,
            auto: auto_reason,
        });
    }

    let config = lp_agent::AgentConfig {
        base,
        router,
        max_attempts: req.max_attempts,
        build,
        test,
        lint,
        policy: lp_exec::ExecPolicy::dev_default(),
        protected: vec![
            ".git/".to_string(),
            ".github/".to_string(),
            ".launchpad/".to_string(),
        ],
        repo_summary,
        run_prefix: format!("run-{}", req.id),
        warnings_ratchet: !req.allow_new_warnings,
        events_path: Some(req.repo.join(".launchpad").join("events.jsonl")),
    };

    let (workflow, report) = if req.resume {
        let run_path = req
            .repo
            .join(".launchpad")
            .join("runs")
            .join(format!("{}.json", req.id));
        if !run_path.exists() {
            return Err(format!("no recorded run for {}", req.id));
        }
        let run_text = std::fs::read_to_string(&run_path)
            .map_err(|e| format!("cannot read {}: {e}", run_path.display()))?;
        let previous: lp_agent::AgentReport = serde_json::from_str(&run_text)
            .map_err(|e| format!("invalid run report {}: {e}", run_path.display()))?;
        let stage = match &previous.outcome {
            lp_agent::AgentOutcome::AwaitingApproval { stage, .. } => stage.clone(),
            _ => return Err(format!("{} is not awaiting approval", req.id)),
        };
        let approvals_path = req.repo.join(".launchpad").join("approvals.jsonl");
        let approved = if approvals_path.exists() {
            let text = std::fs::read_to_string(&approvals_path)
                .map_err(|e| format!("cannot read {}: {e}", approvals_path.display()))?;
            text.lines().any(|line| {
                let line = line.trim();
                if line.is_empty() {
                    return false;
                }
                serde_json::from_str::<Value>(line).is_ok_and(|v| {
                    v.get("work_item").and_then(Value::as_str) == Some(req.id.as_str())
                        && v.get("stage").and_then(Value::as_str) == Some(stage.as_str())
                })
            })
        } else {
            false
        };
        if !approved {
            return Err(format!(
                "{stage} of {} is not approved yet (run: launchpad approve --id {} --stage {stage} --as <you>)",
                req.id, req.id
            ));
        }
        let wf_tag = previous
            .workflow
            .as_deref()
            .ok_or_else(|| format!("recorded run for {} has no workflow", req.id))?;
        let (wf_name, old_version) = wf_tag
            .split_once('@')
            .ok_or_else(|| format!("invalid workflow tag in recorded run: {wf_tag}"))?;
        let mut workflow = lp_workflow::find(&req.repo, wf_name).map_err(|e| e.to_string())?;
        if stage == DEFECT_HOLD {
            add_defect_hold(&mut workflow);
        }
        if workflow.version != old_version {
            return Err(format!(
                "workflow {wf_name} changed from {old_version} to {} since the run started",
                workflow.version
            ));
        }
        let report = lp_agent::resume_workflow(
            &req.repo,
            &previous,
            &stage,
            gateway.as_ref(),
            &config,
            &workflow,
        )
        .map_err(|e| e.to_string())?;
        (workflow, report)
    } else {
        let mut workflow = match &req.workflow_override {
            Some(wf) => wf.clone(),
            None => lp_workflow::find(&req.repo, &resolved_workflow).map_err(|e| e.to_string())?,
        };
        // ORG-09: after an escaped defect traced to this class, a person approves its changes
        // before they are verified, until an admin decides (launchpad autonomy decide).
        if lp_org::autonomy::requires_approval(&req.repo, &workflow.name) {
            add_defect_hold(&mut workflow);
        }
        let report = if use_description_plan {
            let plan = lp_plan::plan_from_description(&raw_request);
            lp_agent::run_workflow_with_plan(
                &req.repo,
                &request,
                plan,
                gateway.as_ref(),
                &config,
                &workflow,
            )
            .map_err(|e| e.to_string())?
        } else {
            lp_agent::run_workflow(&req.repo, &request, gateway.as_ref(), &config, &workflow)
                .map_err(|e| e.to_string())?
        };
        (workflow, report)
    };
    let multi_stage = workflow.stages.len() > 1;

    let at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("system clock error: {e}"))?
        .as_millis() as u64;
    let run_id = format!("run-{}-{at_unix_ms}", req.id);

    let runs_dir = req.repo.join(".launchpad").join("runs");
    std::fs::create_dir_all(&runs_dir)
        .map_err(|e| format!("cannot create {}: {e}", runs_dir.display()))?;
    let run_path = runs_dir.join(format!("{}.json", req.id));
    let run_json = serde_json::to_string_pretty(&report)
        .map_err(|e| format!("cannot serialize run report: {e}"))?;
    std::fs::write(&run_path, run_json)
        .map_err(|e| format!("cannot write {}: {e}", run_path.display()))?;

    // LRN
    if !req.resume {
        let requests_dir = req.repo.join(".launchpad").join("requests");
        std::fs::create_dir_all(&requests_dir)
            .map_err(|e| format!("cannot create {}: {e}", requests_dir.display()))?;
        let request_path = requests_dir.join(format!("{}.json", req.id));
        let request_json = serde_json::to_string_pretty(&json!({
            "id": req.id,
            "title": req.title,
            "description": req.description,
            "workflow": workflow.name,
            "build": req.build,
            "test": req.test,
            "base": req.base,
        }))
        .map_err(|e| format!("cannot serialize request: {e}"))?;
        std::fs::write(&request_path, request_json)
            .map_err(|e| format!("cannot write {}: {e}", request_path.display()))?;
    }

    let evidence = lp_agent::evidence(&report, &config);
    let evidence_dir = req.repo.join(".launchpad").join("evidence");
    std::fs::create_dir_all(&evidence_dir)
        .map_err(|e| format!("cannot create {}: {e}", evidence_dir.display()))?;
    let evidence_path = evidence_dir.join(format!("{run_id}.json"));
    let evidence_json = serde_json::to_string_pretty(&evidence)
        .map_err(|e| format!("cannot serialize evidence: {e}"))?;
    std::fs::write(&evidence_path, evidence_json)
        .map_err(|e| format!("cannot write {}: {e}", evidence_path.display()))?;

    let mut models = Vec::with_capacity(report.plan_usage.len() + report.attempts.len());
    for u in &report.plan_usage {
        models.push(lp_ledger::ModelUsage {
            provider: provider.to_string(),
            model: config.router.plan.clone(),
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
        });
    }
    for a in &report.attempts {
        models.push(lp_ledger::ModelUsage {
            provider: provider.to_string(),
            model: a.model.clone(),
            input_tokens: a.usage.input_tokens,
            output_tokens: a.usage.output_tokens,
        });
    }

    let specification = report
        .plan_usage
        .iter()
        .map(|u| u.input_tokens + u.output_tokens)
        .sum::<u64>() as f64;
    let generation = report
        .attempts
        .iter()
        .map(|a| a.usage.input_tokens + a.usage.output_tokens)
        .sum::<u64>() as f64;

    let outcome = match &report.outcome {
        lp_agent::AgentOutcome::Verified { .. } => lp_ledger::Outcome::Accepted,
        lp_agent::AgentOutcome::Failed { .. } => lp_ledger::Outcome::Failed,
        lp_agent::AgentOutcome::NeedsClarification { .. }
        | lp_agent::AgentOutcome::AwaitingApproval { .. } => lp_ledger::Outcome::Escalated,
    };

    let entry = lp_ledger::NewEntry {
        run_id: run_id.clone(),
        work_item: req.id.clone(),
        work_class: Some(workflow.name.clone()),
        actor: Actor::Launchpad {
            run_id: run_id.clone(),
        },
        at_unix_ms,
        models,
        costs: lp_ledger::CostTerms {
            specification,
            generation,
            ..lp_ledger::CostTerms::default()
        },
        outcome,
    };
    FileLedger::open(req.repo.join(".launchpad").join("ledger.jsonl"))
        .append_with_evidence(entry, &evidence_path)
        .map_err(|e| format!("cannot append to ledger: {e}"))?;

    // NFR-04: bound the verification build cache after every run.
    let cache_cleanup = cargo_target_dir
        .as_deref()
        .and_then(|dir| clean_verify_cache(&req.repo, Path::new(dir), cache_policy));

    Ok(DoOutcome::Ran {
        report,
        multi_stage,
        run_id,
        auto: auto_reason,
        cache_cleanup,
    })
}

fn dir_size_bytes(path: &Path) -> std::io::Result<u64> {
    let mut total = 0u64;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_dir() {
            total = total.saturating_add(dir_size_bytes(&entry.path())?);
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    Ok(total)
}

/// Tokens recorded in the ledger over the last 24 hours.
pub fn tokens_last_day(repo: &Path) -> u64 {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    std::fs::read_to_string(repo.join(".launchpad").join("ledger.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| {
            v.get("at_unix_ms")
                .and_then(Value::as_i64)
                .is_some_and(|ms| now_ms - ms <= 86_400_000)
        })
        .map(|v| {
            v.get("models")
                .and_then(Value::as_array)
                .map(|ms| {
                    ms.iter()
                        .map(|m| {
                            m.get("input_tokens").and_then(Value::as_u64).unwrap_or(0)
                                + m.get("output_tokens").and_then(Value::as_u64).unwrap_or(0)
                        })
                        .sum::<u64>()
                })
                .unwrap_or(0)
        })
        .sum()
}

/// Refuse a run that would break the repository's token budget.
fn check_budget(repo: &Path, cfg: &RepoConfig, estimate: Option<u64>) -> Result<(), String> {
    let est = estimate.unwrap_or(0);
    if let Some(cap) = cfg.max_tokens_per_run
        && est > cap
    {
        return Err(format!(
            "budget: this kind of run has cost ~{est} tokens, over max_tokens_per_run = {cap}\nnext: raise max_tokens_per_run in .launchpad/config.toml, or split the work"
        ));
    }
    if let Some(cap) = cfg.max_tokens_per_day {
        let used = tokens_last_day(repo);
        if used + est > cap {
            return Err(format!(
                "budget: {used} tokens used in the last 24 hours, plus ~{est} for this run, is over max_tokens_per_day = {cap}\nnext: wait, or raise max_tokens_per_day in .launchpad/config.toml"
            ));
        }
    }
    Ok(())
}

fn clean_verify_cache(
    repo: &Path,
    target_dir: &Path,
    policy: VerifyCachePolicy,
) -> Option<Result<u64, String>> {
    const MB: u64 = 1024 * 1024;
    if !target_dir.exists() {
        return None;
    }
    let expected = match std::path::absolute(repo) {
        Ok(abs) => abs.join("target").join("verify"),
        Err(e) => return Some(Err(format!("cannot resolve {}: {e}", repo.display()))),
    };
    if target_dir != expected {
        return Some(Err(format!(
            "refusing to remove {}: not {}",
            target_dir.display(),
            expected.display()
        )));
    }
    if policy == VerifyCachePolicy::Keep {
        return None;
    }
    let size_bytes = match dir_size_bytes(target_dir) {
        Ok(s) => s,
        Err(e) => return Some(Err(e.to_string())),
    };
    let should_remove = match policy {
        VerifyCachePolicy::Keep => false,
        VerifyCachePolicy::Clean => true,
        VerifyCachePolicy::MaxMb(n) => size_bytes > n.saturating_mul(MB),
    };
    if !should_remove {
        return None;
    }
    // Another run may be verifying in this directory right now: never pull it from under them.
    let _lock = lp_verify::TargetLock::try_acquire(target_dir)?;
    match std::fs::remove_dir_all(target_dir) {
        Ok(()) => Some(Ok(size_bytes / MB)),
        Err(e) => Some(Err(e.to_string())),
    }
}

fn parse_scripted_replies(text: &str) -> Result<Vec<lp_model::ScriptedReply>, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("invalid scripted replies: {e}"))?;
    let entries = value
        .as_array()
        .ok_or_else(|| "invalid scripted replies: expected JSON array".to_string())?;
    let mut replies = Vec::with_capacity(entries.len());
    for entry in entries {
        let reply_text = entry
            .get("text")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "invalid scripted replies: missing string field `text`".to_string())?
            .to_string();
        let mut writes = Vec::new();
        if let Some(raw_writes) = entry.get("writes") {
            let pairs = raw_writes
                .as_array()
                .ok_or_else(|| "invalid scripted replies: `writes` must be an array".to_string())?;
            for pair in pairs {
                let pair_arr = pair.as_array().ok_or_else(|| {
                    "invalid scripted replies: write entry must be [path, content]".to_string()
                })?;
                let [path, content] = pair_arr.as_slice() else {
                    return Err(
                        "invalid scripted replies: write entry must be [path, content]".to_string(),
                    );
                };
                let path = path
                    .as_str()
                    .ok_or_else(|| {
                        "invalid scripted replies: write path must be string".to_string()
                    })?
                    .to_string();
                let content = content
                    .as_str()
                    .ok_or_else(|| {
                        "invalid scripted replies: write content must be string".to_string()
                    })?
                    .to_string();
                writes.push((path, content));
            }
        }
        replies.push(lp_model::ScriptedReply {
            text: reply_text,
            writes,
        });
    }
    Ok(replies)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const VALID_TOML: &str = r#"schema = 1
name = "surgical-tdd"
title = "Surgical TDD"
version = "1.0.0"
principle = "Failing test first; minimal diff."
harness = "strict"

[[stages]]
id = "red"
instruction = "Write a failing test."
scope = "tests"
check = "tests_fail"

[[stages]]
id = "green"
instruction = "Make it pass."
scope = "code"
check = "tests_pass"
max_changed_lines = 40
"#;

    #[test]
    fn import_skill_repairs_once_and_injects_source() {
        let bad = json!({
            "workflow_toml": "schema = 1\nname = \"x\"",
            "enforced": [],
            "advisory": []
        })
        .to_string();
        let good = json!({
            "workflow_toml": VALID_TOML,
            "enforced": ["Write a failing test first"],
            "advisory": ["Prefer simple code"]
        })
        .to_string();
        let gw = lp_model::ScriptedGateway::new(vec![
            lp_model::ScriptedReply {
                text: bad,
                writes: Vec::new(),
            },
            lp_model::ScriptedReply {
                text: good,
                writes: Vec::new(),
            },
        ]);

        let imported = import_skill("# Skill\n- Write tests first", "SKILL.md", &gw, "m1")
            .expect("repair should succeed");
        assert_eq!(imported.workflow.name, "surgical-tdd");
        assert_eq!(
            imported.workflow.source.as_deref(),
            Some("Imported from SKILL.md")
        );
        assert!(
            imported
                .toml
                .contains("source = \"Imported from SKILL.md\"")
        );
        assert_eq!(imported.enforced, vec!["Write a failing test first"]);
        assert_eq!(imported.advisory, vec!["Prefer simple code"]);

        // Re-parsing the returned TOML succeeds and preserves `source`.
        let reparsed = lp_workflow::parse_workflow(&imported.toml).expect("valid toml");
        assert_eq!(reparsed.source.as_deref(), Some("Imported from SKILL.md"));

        let calls = gw.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].mode, lp_model::Mode::ReadOnly);
        assert_eq!(calls[0].timeout_s, 300);
        assert!(
            calls[1]
                .prompt
                .starts_with("Your previous answer was invalid:")
        );
        assert!(
            calls[1]
                .prompt
                .ends_with("Answer again with only the JSON object.")
        );
    }

    #[test]
    fn import_skill_fails_when_repair_also_invalid() {
        let gw = lp_model::ScriptedGateway::new(vec![
            lp_model::ScriptedReply {
                text: "not json".to_string(),
                writes: Vec::new(),
            },
            lp_model::ScriptedReply {
                text: "still not json".to_string(),
                writes: Vec::new(),
            },
        ]);
        let err = import_skill("# Skill", "SKILL.md", &gw, "m1").unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(gw.calls().len(), 2);
    }

    #[test]
    fn repo_config_validates_lessons_and_loads_workflow() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lp_dir = dir.path().join(".launchpad");
        std::fs::create_dir_all(&lp_dir).expect("create .launchpad");

        std::fs::write(
            lp_dir.join("config.toml"),
            "lessons = \"on\"\nworkflow = \"test-first\"\n",
        )
        .expect("write valid config");
        let cfg = RepoConfig::load(dir.path()).expect("valid config");
        assert_eq!(cfg.lessons.as_deref(), Some("on"));
        assert_eq!(cfg.workflow.as_deref(), Some("test-first"));

        std::fs::write(lp_dir.join("config.toml"), "lessons = \"maybe\"\n")
            .expect("write invalid config");
        let err = RepoConfig::load(dir.path()).unwrap_err();
        assert!(err.contains("lessons"), "{err}");
    }

    #[test]
    fn prompt_lessons_ignores_corrupt_history_and_respects_off()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let lp_dir = dir.path().join(".launchpad");
        std::fs::create_dir_all(&lp_dir)?;
        std::fs::write(
            lp_dir.join("lessons.md"),
            "# Lessons\n\n- keep diffs small\n- \n- run tests\n",
        )?;
        std::fs::write(lp_dir.join("ledger.jsonl"), "not valid json\n")?;

        let on = prompt_lessons(dir.path(), &RepoConfig::default());
        assert_eq!(on, vec!["keep diffs small", "run tests"]);

        let off_cfg = RepoConfig {
            lessons: Some("off".to_string()),
            ..RepoConfig::default()
        };
        assert!(prompt_lessons(dir.path(), &off_cfg).is_empty());
        Ok(())
    }
}
