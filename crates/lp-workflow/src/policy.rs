//! Policy packs: what an organisation requires of every workflow. `policy.toml` at the root of
//! the organisation library; applied on every lookup, so no repository or team can weaken it.

use crate::{Harness, Stage, StageCheck, StageScope, Workflow, WorkflowError};
use serde::Deserialize;
use std::path::Path;

/// A stage every workflow must contain.
#[derive(Debug, Clone, Deserialize)]
pub struct Required {
    pub id: String,
    pub scope: StageScope,
    pub check: StageCheck,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    pub instruction: String,
    /// `start` or `end` (default).
    #[serde(default)]
    pub position: Option<String>,
}

/// An organisation's policy.
#[derive(Debug, Clone, Deserialize)]
pub struct Policy {
    pub schema: u32,
    #[serde(default)]
    pub min_harness: Option<Harness>,
    #[serde(default)]
    pub max_changed_lines: Option<usize>,
    #[serde(default, rename = "require")]
    pub required: Vec<Required>,
}

/// Load `<org>/policy.toml`, if there is one.
pub fn load_policy(org: &Path) -> Result<Option<Policy>, WorkflowError> {
    match std::fs::read_to_string(org.join("policy.toml")) {
        Ok(t) => toml::from_str(&t)
            .map(Some)
            .map_err(|e| WorkflowError::Invalid(format!("policy.toml: {e}"))),
        Err(_) => Ok(None),
    }
}

fn rank(h: Harness) -> u8 {
    match h {
        Harness::Light => 0,
        Harness::Standard => 1,
        Harness::Strict => 2,
    }
}

/// Apply the policy; returns the governed workflow and what the policy changed, in plain words.
/// Idempotent.
pub fn apply_policy(mut w: Workflow, p: &Policy) -> (Workflow, Vec<String>) {
    let mut notes = Vec::new();
    if let Some(min) = p.min_harness
        && rank(w.harness) < rank(min)
    {
        notes.push(format!(
            "policy raises harness to {}",
            format!("{min:?}").to_lowercase()
        ));
        w.harness = min;
    }
    for r in &p.required {
        let st = Stage {
            id: r.id.clone(),
            instruction: r.instruction.clone(),
            scope: r.scope,
            check: r.check,
            command: r.command.clone(),
            models: Vec::new(),
            max_attempts: None,
            role: r.role.clone(),
            max_changed_lines: None,
            max_changed_files: None,
            after: None,
            before: None,
        };
        match w.stages.iter().position(|s| s.id == r.id) {
            Some(i) => {
                let s = &mut w.stages[i];
                if s.scope != r.scope || s.check != r.check || s.command != r.command {
                    notes.push(format!("policy restores required stage {}", r.id));
                    s.scope = r.scope;
                    s.check = r.check;
                    s.command = r.command.clone();
                    s.role = r.role.clone().or(s.role.take());
                }
            }
            None => {
                notes.push(format!("policy adds required stage {}", r.id));
                if r.position.as_deref() == Some("start") {
                    w.stages.insert(0, st);
                } else {
                    w.stages.push(st);
                }
            }
        }
    }
    if let Some(cap) = p.max_changed_lines {
        for s in &mut w.stages {
            if matches!(s.scope, StageScope::Code | StageScope::Any)
                && s.check != StageCheck::Approval
            {
                match s.max_changed_lines {
                    Some(l) if l <= cap => {}
                    _ => {
                        notes.push(format!("policy caps stage {} at {cap} lines", s.id));
                        s.max_changed_lines = Some(cap);
                    }
                }
            }
        }
    }
    (w, notes)
}
