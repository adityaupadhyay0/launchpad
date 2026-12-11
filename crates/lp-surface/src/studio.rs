//! Workflow studio operations (WI-084): read a workflow at four levels of detail, see what an
//! edit changes in plain words, lint, save, export, import a skill and accept proposals. The
//! studio page and the CLI use the same words, because both come from `lp_workflow::describe`.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::CallError;

fn failed(e: impl std::fmt::Display) -> CallError {
    CallError::Failed(e.to_string())
}

fn str_field<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, CallError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(CallError::InvalidInput(format!("{key} must be a string"))),
    }
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Parse workflow text; names must be plain (they become file names).
fn parse(text: &str) -> Result<lp_workflow::Workflow, String> {
    let wf = lp_workflow::parse_workflow(text).map_err(|e| e.to_string())?;
    if !valid_name(&wf.name) {
        return Err(format!(
            "invalid name: {} (use lowercase letters, digits and '-')",
            wf.name
        ));
    }
    Ok(wf)
}

/// Text that looks like TOML is a workflow; anything else is the name of one.
fn text_or_name(root: &Path, s: &str) -> Result<lp_workflow::Workflow, CallError> {
    if s.contains('\n') || s.contains('=') {
        parse(s).map_err(CallError::InvalidInput)
    } else {
        lp_workflow::find(root, s).map_err(|e| failed(format!("workflow {s}: {e}")))
    }
}

/// The plain-language summary of each stage, shared by every level of the studio.
pub fn steps(wf: &lp_workflow::Workflow) -> Vec<Value> {
    wf.stages
        .iter()
        .map(|st| {
            json!({
                "id": st.id,
                "promise": lp_workflow::stage_promise(st),
                "instruction": st.instruction,
                "scope": lp_workflow::scope_words(st.scope),
                "check": lp_workflow::check_words(st),
                "budget": lp_workflow::describe::budget_words(st),
                "raw": {
                    "scope": st.scope,
                    "check": st.check,
                    "command": st.command,
                    "role": st.role,
                    "max_changed_lines": st.max_changed_lines,
                    "max_changed_files": st.max_changed_files,
                    "max_attempts": st.max_attempts,
                    "models": st.models,
                },
            })
        })
        .collect()
}

/// `workflows.describe`.
pub fn describe(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let level_word = str_field(obj, "level")?.unwrap_or("steps");
    let level = lp_workflow::Level::parse(level_word).ok_or_else(|| {
        CallError::InvalidInput(format!(
            "unknown level {level_word} (use sentence, steps, details or source)"
        ))
    })?;
    let wf = match (str_field(obj, "text")?, str_field(obj, "name")?) {
        (Some(text), _) => parse(text).map_err(CallError::InvalidInput)?,
        (None, Some(name)) => {
            lp_workflow::find(root, name).map_err(|e| failed(format!("workflow {name}: {e}")))?
        }
        (None, None) => {
            return Err(CallError::InvalidInput(
                "give the workflow as text or by name".to_string(),
            ));
        }
    };
    Ok(json!({
        "name": wf.name,
        "title": wf.title,
        "version": wf.version,
        "principle": wf.principle,
        "harness": wf.harness,
        "level": level_word,
        "sentence": lp_workflow::sentence(&wf),
        "text": lp_workflow::describe(&wf, level),
        "steps": steps(&wf),
        "warnings": lp_workflow::lint(&wf),
    }))
}

/// `workflows.diff`.
pub fn diff(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let before = str_field(obj, "before")?.unwrap_or_default();
    let after = str_field(obj, "after")?.unwrap_or_default();
    let old = text_or_name(root, before)?;
    let new = text_or_name(root, after)?;
    Ok(json!({ "changes": lp_workflow::describe::diff(&old, &new) }))
}

/// `workflows.lint`: errors are reported, not raised, so an editor can show them as you type.
pub fn lint(obj: &Map<String, Value>) -> Result<Value, CallError> {
    let text = str_field(obj, "text")?.unwrap_or_default();
    Ok(match parse(text) {
        Ok(wf) => json!({
            "ok": true,
            "error": null,
            "warnings": lp_workflow::lint(&wf),
            "sentence": lp_workflow::sentence(&wf),
            "steps": steps(&wf),
        }),
        Err(e) => json!({ "ok": false, "error": e, "warnings": [] }),
    })
}

fn workflows_dir(root: &Path) -> PathBuf {
    root.join(".launchpad").join("workflows")
}

/// `workflows.save`: write a valid workflow to `.launchpad/workflows/<name>.toml`.
pub fn save(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let text = str_field(obj, "text")?.unwrap_or_default();
    let force = obj.get("force").and_then(Value::as_bool).unwrap_or(false);
    let wf = parse(text).map_err(CallError::InvalidInput)?;
    let path = workflows_dir(root).join(format!("{}.toml", wf.name));
    let rel = format!(".launchpad/workflows/{}.toml", wf.name);
    let changes = match std::fs::read_to_string(&path) {
        Ok(old_text) => {
            if !force {
                return Err(failed(format!(
                    "{rel} already exists; save with force to replace it"
                )));
            }
            match lp_workflow::parse_workflow(&old_text) {
                Ok(old) => lp_workflow::describe::diff(&old, &wf),
                Err(_) => vec!["The previous file could not be read; it is replaced.".to_string()],
            }
        }
        Err(_) => Vec::new(),
    };
    std::fs::create_dir_all(workflows_dir(root)).map_err(failed)?;
    std::fs::write(&path, text).map_err(failed)?;
    Ok(json!({
        "path": rel,
        "name": wf.name,
        "sentence": lp_workflow::sentence(&wf),
        "changes": changes,
    }))
}

/// `workflows.export`.
pub fn export(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let name = str_field(obj, "name")?.unwrap_or_default();
    let format_word = str_field(obj, "format")?.unwrap_or_default();
    let format: lp_workflow::ExportFormat = format_word
        .parse()
        .map_err(|e: lp_workflow::WorkflowError| CallError::InvalidInput(e.to_string()))?;
    let wf = lp_workflow::find(root, name).map_err(|e| failed(format!("workflow {name}: {e}")))?;
    Ok(json!({ "name": wf.name, "format": format_word, "text": lp_workflow::export(&wf, format) }))
}

fn proposed_dir(root: &Path) -> PathBuf {
    root.join(".launchpad").join("proposed").join("workflows")
}

/// `workflows.proposed`: workflows waiting for a person to accept them.
pub fn proposed(root: &Path) -> Result<Value, CallError> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(proposed_dir(root)) {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("toml"))
            .collect();
        files.sort();
        for f in files {
            let stem = f
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let text = std::fs::read_to_string(&f).unwrap_or_default();
            out.push(match parse(&text) {
                Ok(wf) => json!({
                    "name": stem,
                    "title": wf.title,
                    "sentence": lp_workflow::sentence(&wf),
                    "toml": text,
                    "warnings": lp_workflow::lint(&wf),
                    "exists": workflows_dir(root).join(format!("{}.toml", wf.name)).exists(),
                }),
                Err(e) => json!({ "name": stem, "error": e, "toml": text }),
            });
        }
    }
    Ok(json!({ "workflows": out }))
}

/// `workflows.accept`: move a proposed workflow into `.launchpad/workflows/`.
pub fn accept(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let name = str_field(obj, "name")?.unwrap_or_default();
    let force = obj.get("force").and_then(Value::as_bool).unwrap_or(false);
    if !valid_name(name) {
        return Err(CallError::InvalidInput(format!(
            "invalid name: {name} (use lowercase letters, digits and '-')"
        )));
    }
    let src = proposed_dir(root).join(format!("{name}.toml"));
    let text = std::fs::read_to_string(&src)
        .map_err(|_| failed(format!("no proposed workflow named {name}")))?;
    let wf = parse(&text).map_err(|e| failed(format!("{name}: {e}")))?;
    let target = workflows_dir(root).join(format!("{}.toml", wf.name));
    if target.exists() && !force {
        return Err(failed(format!(
            ".launchpad/workflows/{}.toml already exists; accept with force to replace it",
            wf.name
        )));
    }
    std::fs::create_dir_all(workflows_dir(root)).map_err(failed)?;
    std::fs::write(&target, &text).map_err(failed)?;
    let _ = std::fs::remove_file(&src);
    Ok(json!({
        "name": wf.name,
        "path": format!(".launchpad/workflows/{}.toml", wf.name),
        "sentence": lp_workflow::sentence(&wf),
    }))
}

/// `workflows.import`: understand a skill as a workflow and return it; nothing is saved.
pub fn import(root: &Path, obj: &Map<String, Value>) -> Result<Value, CallError> {
    let text = str_field(obj, "text")?.unwrap_or_default();
    let source = str_field(obj, "source")?.unwrap_or("pasted");
    let (imported, _) =
        crate::import_skill_for_repo(text, source, root, None, None).map_err(failed)?;
    Ok(json!({
        "name": imported.workflow.name,
        "toml": imported.toml,
        "sentence": lp_workflow::sentence(&imported.workflow),
        "steps": steps(&imported.workflow),
        "warnings": lp_workflow::lint(&imported.workflow),
        "enforced": imported.enforced,
        "advisory": imported.advisory,
    }))
}
