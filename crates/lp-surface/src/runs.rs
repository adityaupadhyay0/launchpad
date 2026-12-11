//! Shared run vocabulary, state/proof helpers, and `runs.list` / `runs.show` operations (UX-11, UX-13).

use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::CallError;

/// Canonical run state across all Launchpad surfaces (UX-11, UX-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    /// Planning is in progress.
    Planning,
    /// Implementation or verification is running.
    Running,
    /// All required checks passed.
    Verified,
    /// Verified change has been merged into the base branch.
    Merged,
    /// One or more checks failed.
    Failed,
    /// Waiting for human approval at a stage gate.
    AwaitingApproval,
    /// Waiting for human answers to clarifying questions.
    Questions,
}

impl RunState {
    /// Return the canonical lowercase string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planning => "planning",
            Self::Running => "running",
            Self::Verified => "verified",
            Self::Merged => "merged",
            Self::Failed => "failed",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Questions => "questions",
        }
    }

    /// Map an [`lp_agent::AgentOutcome`] to its canonical [`RunState`].
    pub fn from_outcome(outcome: &lp_agent::AgentOutcome) -> Self {
        match outcome {
            lp_agent::AgentOutcome::Verified { .. } => Self::Verified,
            lp_agent::AgentOutcome::Failed { .. } => Self::Failed,
            lp_agent::AgentOutcome::AwaitingApproval { .. } => Self::AwaitingApproval,
            lp_agent::AgentOutcome::NeedsClarification { .. } => Self::Questions,
        }
    }
}

/// Canonical check status in a run's proof panel (UX-11, UX-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    /// The verification layer ran and passed.
    Proven,
    /// The verification layer ran and failed.
    Failed,
    /// The verification layer was skipped or not configured.
    NotRun,
    /// The item was listed in the evidence's `not_checked` list.
    NotChecked,
}

impl CheckStatus {
    /// Return the canonical string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::Failed => "failed",
            Self::NotRun => "not run",
            Self::NotChecked => "not checked",
        }
    }
}

/// Compute the canonical `next` action command for a run (UX-11, UX-13).
pub fn next_action(
    state: RunState,
    _base: &str,
    work_item: &str,
    run_id: Option<&str>,
    awaiting_stage: Option<&str>,
) -> Option<String> {
    match state {
        RunState::Verified => Some(format!(
            "launchpad review {work_item}, then launchpad merge {work_item}"
        )),
        RunState::Merged => None,
        RunState::Failed => Some(format!(
            "launchpad postmortem {}",
            run_id.unwrap_or(work_item)
        )),
        RunState::AwaitingApproval => Some(format!(
            "launchpad approve --id {work_item} --stage {} --as <you>",
            awaiting_stage.unwrap_or("unknown")
        )),
        RunState::Planning | RunState::Running | RunState::Questions => None,
    }
}

const LAYER_ORDER: [&str; 5] = ["scope", "test_integrity", "build", "test", "lint"];

struct LedgerRunInfo {
    run_id: String,
    at_unix_ms: u64,
    tokens: u64,
}

/// List all recorded and in-progress runs in `root`, newest first (UX-11, UX-13).
pub fn list_runs(root: &Path) -> Result<Value, CallError> {
    let default_base = crate::RepoConfig::load(root)
        .ok()
        .and_then(|c| c.base)
        .unwrap_or_else(|| "main".to_string());
    let lp_dir = root.join(".launchpad");
    let ledger_info = ledger_info_by_work_item(&lp_dir.join("ledger.jsonl"));
    let requests_dir = lp_dir.join("requests");
    let mut by_id: HashMap<String, Value> = HashMap::new();

    // 1. Seed from events.jsonl so in-progress runs appear even before a run file exists.
    for ev in read_jsonl(&lp_dir.join("events.jsonl")) {
        let Some(wi) = ev
            .get("work_item")
            .or_else(|| ev.get("id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let ts = event_timestamp(&ev);
        let state = state_from_event(&ev);
        let is_attempt_started = ev.get("kind").and_then(Value::as_str) == Some("attempt_started");
        let entry = by_id.entry(wi.to_string()).or_insert_with(|| {
            let req_doc = find_run_doc(&requests_dir, wi);
            let title = ev
                .get("title")
                .or_else(|| req_doc.as_ref().and_then(|r| r.get("title")))
                .and_then(Value::as_str)
                .unwrap_or(wi);
            let workflow = ev
                .get("workflow")
                .or_else(|| req_doc.as_ref().and_then(|r| r.get("workflow")))
                .and_then(Value::as_str)
                .unwrap_or("change@1.0.0");
            let info = ledger_info.get(wi);
            json!({
                "work_item": wi,
                "title": title,
                "state": state.as_str(),
                "workflow": workflow,
                "attempts": 0,
                "branch": format!("lp/{wi}"),
                "tokens": info.map_or(0, |i| i.tokens),
                "run_id": ev
                    .get("run_id")
                    .cloned()
                    .or_else(|| info.map(|i| json!(i.run_id)))
                    .unwrap_or(Value::Null),
                "updated_unix_ms": ts,
            })
        });
        if let Some(obj) = entry.as_object_mut() {
            if is_attempt_started {
                let prev = obj.get("attempts").and_then(Value::as_u64).unwrap_or(0);
                obj.insert("attempts".to_string(), json!(prev.saturating_add(1)));
            }
            if ts
                >= obj
                    .get("updated_unix_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
            {
                obj.insert("updated_unix_ms".to_string(), json!(ts));
                obj.insert("state".to_string(), json!(state.as_str()));
            }
            if let Some(t) = ev.get("title").and_then(Value::as_str) {
                obj.insert("title".to_string(), json!(t));
            }
            if let Some(w) = ev.get("workflow").and_then(Value::as_str) {
                obj.insert("workflow".to_string(), json!(w));
            }
        }
    }

    // 2. Overlay recorded runs from .launchpad/runs/*.json.
    let runs_dir = lp_dir.join("runs");
    if let Ok(entries) = std::fs::read_dir(&runs_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let wi = doc
                .get("work_item")
                .or_else(|| doc.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("unknown")
                        .to_string()
                });
            let req_doc = find_run_doc(&requests_dir, &wi);
            let info = ledger_info.get(&wi);
            let state = infer_run_state(&doc);
            let base = doc
                .get("base")
                .or_else(|| req_doc.as_ref().and_then(|r| r.get("base")))
                .and_then(Value::as_str)
                .unwrap_or(&default_base);
            let state = resolve_merged_state(root, state, &wi, base);
            let attempts = doc
                .get("attempts")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let run_id = doc
                .get("run_id")
                .and_then(Value::as_str)
                .or_else(|| info.map(|i| i.run_id.as_str()))
                .map_or(Value::Null, |s| json!(s));
            let tokens = report_tokens(&doc)
                .or_else(|| info.map(|i| i.tokens))
                .unwrap_or(0);
            let updated = doc
                .get("updated_unix_ms")
                .or_else(|| doc.get("finished_unix_ms"))
                .and_then(Value::as_u64)
                .or_else(|| info.map(|i| i.at_unix_ms))
                .unwrap_or_else(|| file_mtime_ms(&path));
            let title = doc
                .get("title")
                .or_else(|| req_doc.as_ref().and_then(|r| r.get("title")))
                .and_then(Value::as_str)
                .unwrap_or(&wi);
            let workflow = doc
                .get("workflow")
                .or_else(|| req_doc.as_ref().and_then(|r| r.get("workflow")))
                .and_then(Value::as_str)
                .unwrap_or("change@1.0.0");
            let branch = extract_branch(&doc, &wi);

            by_id.insert(
                wi.clone(),
                json!({
                    "work_item": wi,
                    "title": title,
                    "state": state.as_str(),
                    "workflow": workflow,
                    "attempts": attempts,
                    "branch": branch,
                    "tokens": tokens,
                    "run_id": run_id,
                    "updated_unix_ms": updated,
                }),
            );
        }
    }

    let mut runs: Vec<Value> = by_id.into_values().collect();
    runs.sort_by(|a, b| {
        let ta = a
            .get("updated_unix_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let tb = b
            .get("updated_unix_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        tb.cmp(&ta).then_with(|| {
            let wa = a.get("work_item").and_then(Value::as_str).unwrap_or("");
            let wb = b.get("work_item").and_then(Value::as_str).unwrap_or("");
            wa.cmp(wb)
        })
    });

    let repo_name = std::path::absolute(root)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "repository".to_string());

    Ok(json!({ "repo": repo_name, "runs": runs }))
}

/// Show detailed state, plan, attempts, proof, events, and next action for `id` (UX-11, UX-13).
pub fn show_run(root: &Path, id: &str) -> Result<Value, CallError> {
    let lp_dir = root.join(".launchpad");
    let run_doc = find_run_doc(&lp_dir.join("runs"), id);
    let req_doc = find_run_doc(&lp_dir.join("requests"), id);

    let events: Vec<Value> = read_jsonl(&lp_dir.join("events.jsonl"))
        .into_iter()
        .filter(|ev| {
            ev.get("work_item")
                .or_else(|| ev.get("id"))
                .and_then(Value::as_str)
                == Some(id)
        })
        .collect();

    if run_doc.is_none() && req_doc.is_none() && events.is_empty() {
        return Err(CallError::Failed(format!("unknown run: {id}")));
    }

    let doc = run_doc.unwrap_or_else(|| json!({}));
    let state = if doc.as_object().is_some_and(|o| !o.is_empty()) {
        infer_run_state(&doc)
    } else if let Some(last_ev) = events.last() {
        state_from_event(last_ev)
    } else {
        RunState::Running
    };

    let title = doc
        .get("title")
        .or_else(|| req_doc.as_ref().and_then(|r| r.get("title")))
        .and_then(Value::as_str)
        .unwrap_or(id);
    let workflow = doc
        .get("workflow")
        .or_else(|| req_doc.as_ref().and_then(|r| r.get("workflow")))
        .and_then(Value::as_str)
        .unwrap_or("change@1.0.0");
    let branch = extract_branch(&doc, id);
    let base = doc
        .get("base")
        .or_else(|| req_doc.as_ref().and_then(|r| r.get("base")))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| crate::RepoConfig::load(root).ok().and_then(|c| c.base))
        .unwrap_or_else(|| "main".to_string());
    let state = resolve_merged_state(root, state, id, &base);
    let plan = doc.get("plan").cloned().unwrap_or(Value::Null);

    let attempts: Vec<Value> = doc
        .get("attempts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|a| {
                    json!({
                        "stage": a.get("stage").cloned().unwrap_or(Value::Null),
                        "number": a.get("number").cloned().unwrap_or(json!(0)),
                        "model": a.get("model").cloned().unwrap_or(Value::Null),
                        "passed": a.get("passed").cloned().unwrap_or(json!(false)),
                        "changed_files": a.get("changed_files").cloned().unwrap_or(json!(false)),
                        "reply": a.get("reply").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let ledger_info = ledger_info_by_work_item(&lp_dir.join("ledger.jsonl"));
    let info = ledger_info.get(id);
    let run_id = doc
        .get("run_id")
        .and_then(Value::as_str)
        .or_else(|| info.map(|i| i.run_id.as_str()));
    let evidence_doc = find_evidence_doc(&lp_dir.join("evidence"), id, run_id);
    let proof = build_proof(&doc, evidence_doc.as_ref());

    let tokens = report_tokens(&doc)
        .or_else(|| info.map(|i| i.tokens))
        .unwrap_or(0);

    let awaiting_stage = extract_awaiting_stage(&doc).or_else(|| {
        events
            .iter()
            .rev()
            .find(|e| e.get("kind").and_then(Value::as_str) == Some("awaiting_approval"))
            .and_then(|e| e.get("stage").and_then(Value::as_str))
    });
    let next = next_action(state, &base, id, run_id, awaiting_stage);

    Ok(json!({
        "work_item": id,
        "title": title,
        "state": state.as_str(),
        "workflow": workflow,
        "branch": branch,
        "plan": plan,
        "attempts": attempts,
        "proof": proof,
        "events": events,
        "tokens": tokens,
        "run_id": run_id.map_or(Value::Null, |s| json!(s)),
        "next": next,
    }))
}

fn resolve_merged_state(root: &Path, state: RunState, work_item: &str, base: &str) -> RunState {
    if state != RunState::Verified {
        return state;
    }
    let branch = format!("lp/{work_item}");
    let ok = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["merge-base", "--is-ancestor", &branch, base])
        .output()
        .is_ok_and(|o| o.status.success());
    if ok {
        RunState::Merged
    } else {
        RunState::Verified
    }
}

fn state_from_event(ev: &Value) -> RunState {
    match ev.get("kind").and_then(Value::as_str).unwrap_or("") {
        "planning_started" | "planned" => RunState::Planning,
        "awaiting_approval" => RunState::AwaitingApproval,
        "finished" => match ev.get("outcome").and_then(Value::as_str) {
            Some("verified") => RunState::Verified,
            Some("failed") => RunState::Failed,
            Some("awaiting_approval") => RunState::AwaitingApproval,
            Some("questions") => RunState::Questions,
            _ => RunState::Running,
        },
        _ => RunState::Running,
    }
}

fn event_timestamp(ev: &Value) -> u64 {
    ev.get("at_unix_ms")
        .or_else(|| ev.get("unix_ms"))
        .or_else(|| ev.get("ts"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn infer_run_state(doc: &Value) -> RunState {
    if let Some(s) = doc.get("state").and_then(Value::as_str) {
        match s {
            "planning" => return RunState::Planning,
            "running" => return RunState::Running,
            "verified" => return RunState::Verified,
            "merged" => return RunState::Merged,
            "failed" => return RunState::Failed,
            "awaiting_approval" => return RunState::AwaitingApproval,
            "questions" => return RunState::Questions,
            _ => {}
        }
    }
    if let Some(kind) = doc
        .get("outcome")
        .and_then(|o| o.get("kind"))
        .and_then(Value::as_str)
    {
        match kind {
            "verified" => return RunState::Verified,
            "merged" => return RunState::Merged,
            "failed" => return RunState::Failed,
            "awaiting_approval" => return RunState::AwaitingApproval,
            "needs_clarification" => return RunState::Questions,
            _ => {}
        }
    }
    if doc.get("awaiting_approval").and_then(Value::as_bool) == Some(true)
        || doc.get("awaiting_stage").is_some()
    {
        return RunState::AwaitingApproval;
    }
    if doc
        .get("questions")
        .and_then(Value::as_array)
        .is_some_and(|q| !q.is_empty())
    {
        return RunState::Questions;
    }
    if doc.get("verified").and_then(Value::as_bool) == Some(true)
        || doc.get("outcome").and_then(Value::as_str) == Some("verified")
    {
        return RunState::Verified;
    }
    RunState::Failed
}

fn extract_branch(doc: &Value, id: &str) -> String {
    doc.get("branch")
        .or_else(|| doc.get("outcome").and_then(|o| o.get("branch")))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("lp/{id}"))
}

fn extract_awaiting_stage(doc: &Value) -> Option<&str> {
    doc.get("awaiting_stage")
        .or_else(|| doc.get("outcome").and_then(|o| o.get("stage")))
        .or_else(|| doc.get("stage"))
        .and_then(Value::as_str)
}

fn report_tokens(doc: &Value) -> Option<u64> {
    if let Some(t) = doc.get("tokens").and_then(Value::as_u64) {
        return Some(t);
    }
    if doc.get("plan_usage").is_none() && doc.get("attempts").is_none() {
        return None;
    }
    let plan_tokens: u64 = doc
        .get("plan_usage")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|u| {
                    u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0)
                        + u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0)
                })
                .sum()
        })
        .unwrap_or(0);
    let attempt_tokens: u64 = doc
        .get("attempts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("usage"))
                .map(|u| {
                    u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0)
                        + u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0)
                })
                .sum()
        })
        .unwrap_or(0);
    Some(plan_tokens + attempt_tokens)
}

fn build_proof(doc: &Value, evidence: Option<&Value>) -> Vec<Value> {
    let last_verification = doc
        .get("attempts")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .rev()
                .find_map(|a| a.get("verification").filter(|v| !v.is_null()))
        })
        .or_else(|| doc.get("verification").filter(|v| !v.is_null()));

    let layers = last_verification
        .and_then(|v| v.get("layers"))
        .and_then(Value::as_array);

    let mut proof = Vec::new();
    for name in LAYER_ORDER {
        if let Some(layer) = layers.and_then(|ls| {
            ls.iter().find(|l| {
                l.get("layer")
                    .or_else(|| l.get("name"))
                    .and_then(Value::as_str)
                    == Some(name)
            })
        }) {
            let status = match layer.get("status").and_then(Value::as_str) {
                Some("passed") => CheckStatus::Proven,
                Some("failed") => CheckStatus::Failed,
                Some("skipped") => CheckStatus::NotRun,
                _ => {
                    let skipped = layer
                        .get("skipped")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let passed = layer
                        .get("passed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if skipped {
                        CheckStatus::NotRun
                    } else if passed {
                        CheckStatus::Proven
                    } else {
                        CheckStatus::Failed
                    }
                }
            };
            let base_detail = layer.get("detail").and_then(Value::as_str).unwrap_or("");
            let output_tail = layer
                .get("output_tail")
                .and_then(Value::as_str)
                .unwrap_or("");
            let detail = if !output_tail.is_empty() && !base_detail.is_empty() {
                format!("{base_detail}\n{output_tail}")
            } else if !output_tail.is_empty() {
                output_tail.to_string()
            } else {
                base_detail.to_string()
            };
            proof.push(json!({
                "name": name,
                "status": status.as_str(),
                "detail": detail,
            }));
        } else {
            proof.push(json!({
                "name": name,
                "status": CheckStatus::NotRun.as_str(),
                "detail": "",
            }));
        }
    }

    if let Some(not_checked) = evidence
        .and_then(|e| e.get("not_checked"))
        .or_else(|| doc.get("not_checked"))
        .and_then(Value::as_array)
    {
        for item in not_checked {
            if let Some(name) = item.as_str() {
                proof.push(json!({
                    "name": name,
                    "status": CheckStatus::NotChecked.as_str(),
                    "detail": "",
                }));
            }
        }
    }

    proof
}

fn is_safe_filename_stem(s: &str) -> bool {
    !s.is_empty() && !s.contains(['/', '\\', ':']) && !s.contains("..")
}

fn find_run_doc(dir: &Path, id: &str) -> Option<Value> {
    if is_safe_filename_stem(id) {
        let direct = dir.join(format!("{id}.json"));
        if let Ok(raw) = std::fs::read_to_string(&direct)
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
        {
            return Some(v);
        }
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
            && v.get("work_item")
                .or_else(|| v.get("id"))
                .and_then(Value::as_str)
                == Some(id)
        {
            return Some(v);
        }
    }
    None
}

fn find_evidence_doc(dir: &Path, id: &str, run_id: Option<&str>) -> Option<Value> {
    if let Some(rid) = run_id
        && is_safe_filename_stem(rid)
    {
        let by_rid = dir.join(format!("{rid}.json"));
        if let Ok(raw) = std::fs::read_to_string(&by_rid)
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
        {
            return Some(v);
        }
    }
    find_run_doc(dir, id)
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect()
}

fn ledger_info_by_work_item(path: &Path) -> HashMap<String, LedgerRunInfo> {
    let mut map = HashMap::new();
    let Ok(entries) = lp_ledger::FileLedger::open(path).entries() else {
        return map;
    };
    for record in entries {
        let tokens: u64 = record
            .entry
            .models
            .iter()
            .map(|m| m.input_tokens + m.output_tokens)
            .sum();
        map.insert(
            record.entry.work_item,
            LedgerRunInfo {
                run_id: record.entry.run_id,
                at_unix_ms: record.entry.at_unix_ms,
                tokens,
            },
        );
    }
    map
}

fn file_mtime_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn next_action_matches_canonical_commands() {
        assert_eq!(
            next_action(RunState::Verified, "main", "WI-1", Some("run-1"), None).as_deref(),
            Some("launchpad review WI-1, then launchpad merge WI-1")
        );
        assert_eq!(
            next_action(RunState::Failed, "main", "WI-1", Some("run-1"), None).as_deref(),
            Some("launchpad postmortem run-1")
        );
        assert_eq!(
            next_action(
                RunState::AwaitingApproval,
                "main",
                "WI-1",
                Some("run-1"),
                Some("review")
            )
            .as_deref(),
            Some("launchpad approve --id WI-1 --stage review --as <you>")
        );
        assert_eq!(
            next_action(RunState::Planning, "main", "WI-1", None, None),
            None
        );
        assert_eq!(
            next_action(RunState::Running, "main", "WI-1", None, None),
            None
        );
        assert_eq!(
            next_action(RunState::Questions, "main", "WI-1", None, None),
            None
        );
    }

    #[test]
    fn in_progress_runs_from_events_appear_with_planning_or_running_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lp = dir.path().join(".launchpad");
        std::fs::create_dir_all(&lp).expect("mkdir");
        std::fs::write(
            lp.join("events.jsonl"),
            concat!(
                r#"{"kind":"planned","work_item":"WI-1","at_unix_ms":1000}"#,
                "\n",
                r#"{"kind":"attempt_started","work_item":"WI-2","at_unix_ms":2000}"#,
                "\n"
            ),
        )
        .expect("write events");

        let listed = list_runs(dir.path()).expect("list");
        let runs = listed["runs"].as_array().expect("runs array");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["work_item"], "WI-2");
        assert_eq!(runs[0]["state"], "running");
        assert_eq!(runs[0]["attempts"], 1);
        assert_eq!(runs[1]["work_item"], "WI-1");
        assert_eq!(runs[1]["state"], "planning");

        let shown = show_run(dir.path(), "WI-2").expect("show");
        assert_eq!(shown["state"], "running");
        assert_eq!(shown["events"].as_array().expect("events").len(), 1);
    }

    #[test]
    fn show_run_rejects_unknown_and_traversal_ids() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("secret.json"), r#"{"id":"secret"}"#).expect("write");
        for bad in ["WI-404", "../secret"] {
            match show_run(dir.path(), bad) {
                Err(CallError::Failed(msg)) => assert!(msg.contains(bad), "{msg}"),
                other => panic!("unexpected result for {bad}: {other:?}"),
            }
        }
    }

    #[test]
    fn build_proof_maps_layer_statuses_and_appends_not_checked() {
        let doc = json!({
            "attempts": [
                {
                    "number": 0,
                    "verification": {
                        "layers": [
                            {"layer": "scope", "status": "passed", "detail": "ok", "output_tail": ""},
                            {"layer": "test_integrity", "status": "passed", "detail": "ok", "output_tail": ""},
                            {"layer": "build", "status": "passed", "detail": "ok", "output_tail": ""},
                            {"layer": "test", "status": "failed", "detail": "1 failed", "output_tail": "err"},
                            {"layer": "lint", "status": "skipped", "detail": "not configured", "output_tail": ""}
                        ]
                    }
                }
            ]
        });
        let evidence = json!({
            "not_checked": ["manual review", "security audit"]
        });
        let proof = build_proof(&doc, Some(&evidence));
        assert_eq!(proof.len(), 7);
        assert_eq!(proof[0]["name"], "scope");
        assert_eq!(proof[0]["status"], "proven");
        assert_eq!(proof[3]["name"], "test");
        assert_eq!(proof[3]["status"], "failed");
        assert_eq!(proof[3]["detail"], "1 failed\nerr");
        assert_eq!(proof[4]["name"], "lint");
        assert_eq!(proof[4]["status"], "not run");
        assert_eq!(proof[5]["name"], "manual review");
        assert_eq!(proof[5]["status"], "not checked");
        assert_eq!(proof[6]["name"], "security audit");
        assert_eq!(proof[6]["status"], "not checked");
    }
}
