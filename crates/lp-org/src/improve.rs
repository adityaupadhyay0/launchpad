//! Lessons across repositories (ORG-11) and improvement proposals after adoption (ADOPT-03).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::OrgError;
use crate::people::{People, record};

/// One lesson seen across repositories.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SharedLesson {
    /// The guidance given to models.
    pub guidance: String,
    /// Repositories where it was learned.
    pub repos: Vec<String>,
    /// Runs it came from, in total.
    pub runs: usize,
    /// Already promoted to the team or organisation library.
    pub promoted: bool,
}

/// Where promoted lessons live: `<org>/lessons.md` or `<org>/teams/<team>/lessons.md`.
pub fn library_lessons_path(repo: &Path, level: &str) -> Option<PathBuf> {
    let lib = lp_workflow::library_for(repo);
    let org = lib.org?;
    match level {
        "org" => Some(org.join("lessons.md")),
        "team" => lib
            .team
            .map(|t| org.join("teams").join(t).join("lessons.md")),
        _ => None,
    }
}

/// Lessons promoted to the library levels this repository belongs to.
pub fn library_lessons(repo: &Path) -> Vec<String> {
    ["team", "org"]
        .iter()
        .filter_map(|l| library_lessons_path(repo, l))
        .flat_map(|p| {
            std::fs::read_to_string(p)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.strip_prefix("- ").map(str::to_string))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Lessons from every repository, most widespread first.
pub fn aggregate_lessons(repos: &[PathBuf]) -> Vec<SharedLesson> {
    let mut by: BTreeMap<String, SharedLesson> = BTreeMap::new();
    let promoted: Vec<String> = repos.iter().flat_map(|r| library_lessons(r)).collect();
    for r in repos {
        let name = r
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| r.display().to_string());
        for l in lp_learn::lessons(r).unwrap_or_default() {
            let e = by.entry(l.guidance.clone()).or_insert(SharedLesson {
                guidance: l.guidance.clone(),
                repos: Vec::new(),
                runs: 0,
                promoted: promoted.contains(&l.guidance),
            });
            if !e.repos.contains(&name) {
                e.repos.push(name.clone());
            }
            e.runs += l.count;
        }
    }
    let mut out: Vec<SharedLesson> = by.into_values().collect();
    out.sort_by(|a, b| b.repos.len().cmp(&a.repos.len()).then(b.runs.cmp(&a.runs)));
    out
}

/// An admin promotes a lesson to the team or organisation library; every repository there
/// then gives it to its models.
pub fn promote(
    repo: &Path,
    guidance: &str,
    level: &str,
    principal: &str,
) -> Result<PathBuf, OrgError> {
    People::load(repo)?.require(principal, "admin", None)?;
    let path = library_lessons_path(repo, level).ok_or_else(|| {
        OrgError::Invalid(format!(
            "no {level} library: set org (and team) in .launchpad/config.toml or LAUNCHPAD_ORG"
        ))
    })?;
    let guidance = guidance.trim();
    if guidance.is_empty() || guidance.contains('\n') {
        return Err(OrgError::Invalid("a lesson is one line".into()));
    }
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    if !existing
        .lines()
        .any(|l| l.strip_prefix("- ") == Some(guidance))
    {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut text = if existing.is_empty() {
            "# Lessons\n\n".to_string()
        } else {
            existing
        };
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!("- {guidance}\n"));
        std::fs::write(&path, text)?;
    }
    record(repo, principal, "lesson.promote", level, guidance)?;
    Ok(path)
}

/// A proposed improvement to a workflow, written to `.launchpad/proposed/workflows/`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Improvement {
    /// Workflow name.
    pub name: String,
    /// Why, from the evidence.
    pub reasons: Vec<String>,
    /// The change in plain words (`describe::diff`).
    pub changes: Vec<String>,
    /// Where the proposal was written.
    pub path: String,
}

/// Failure reasons per workflow and stage, from the run events.
fn failures(repo: &Path) -> BTreeMap<String, Vec<(String, String)>> {
    let lp = repo.join(".launchpad");
    let mut wf_of: BTreeMap<String, String> = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(lp.join("runs")) {
        for e in entries.flatten() {
            if let Ok(v) = std::fs::read_to_string(e.path())
                .map_err(|_| ())
                .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|_| ()))
            {
                let id = v.get("work_item").and_then(Value::as_str).unwrap_or("");
                let wf = v.get("workflow").and_then(Value::as_str).unwrap_or("");
                let name = wf.split('@').next().unwrap_or("");
                if !id.is_empty() && !name.is_empty() {
                    wf_of.insert(id.to_string(), name.to_string());
                }
            }
        }
    }
    let mut out: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for line in std::fs::read_to_string(lp.join("events.jsonl"))
        .unwrap_or_default()
        .lines()
    {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("kind").and_then(Value::as_str) != Some("attempt_finished")
            || v.get("passed").and_then(Value::as_bool) != Some(false)
        {
            continue;
        }
        let id = v.get("work_item").and_then(Value::as_str).unwrap_or("");
        let (Some(wf), Some(reason)) = (wf_of.get(id), v.get("reason").and_then(Value::as_str))
        else {
            continue;
        };
        let stage = v
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        out.entry(wf.clone())
            .or_default()
            .push((stage, reason.to_string()));
    }
    out
}

fn bump_patch(v: &str) -> String {
    let mut parts: Vec<u64> = v.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    parts.resize(3, 0);
    parts[2] += 1;
    format!("{}.{}.{}", parts[0], parts[1], parts[2])
}

/// Propose improvements to workflows from how their runs failed and from lessons. Each is a
/// reviewable file in `.launchpad/proposed/workflows/`, never a silent edit.
pub fn propose_improvements(repo: &Path) -> Result<Vec<Improvement>, OrgError> {
    let lessons: Vec<String> = lp_learn::lessons(repo)
        .unwrap_or_default()
        .into_iter()
        .map(|l| l.guidance)
        .collect();
    let mut out = Vec::new();
    for (name, fails) in failures(repo) {
        let Ok(old) = lp_workflow::find(repo, &name) else {
            continue;
        };
        let mut new = old.clone();
        let mut reasons = Vec::new();
        for st in new.stages.iter_mut() {
            let mine: Vec<&String> = fails
                .iter()
                .filter(|(s, _)| *s == st.id)
                .map(|(_, r)| r)
                .collect();
            let too_large = mine
                .iter()
                .filter(|r| r.contains("the change is too large"))
                .count();
            let scope = mine.iter().filter(|r| r.starts_with("stage scope")).count();
            let unchanged = mine
                .iter()
                .filter(|r| r.contains("no files were changed"))
                .count();
            if too_large >= 2
                && let Some(l) = st.max_changed_lines
            {
                let raised = (l * 3).div_ceil(2).div_ceil(10) * 10;
                st.max_changed_lines = Some(raised);
                reasons.push(format!(
                    "stage {}: {too_large} attempts exceeded the {l}-line budget",
                    st.id
                ));
            }
            if scope >= 2 && !st.instruction.contains("are refused") {
                st.instruction.push_str(&format!(
                    " Change only what this stage allows ({}); other files are refused.",
                    lp_workflow::scope_words(st.scope)
                ));
                reasons.push(format!(
                    "stage {}: {scope} attempts touched files outside its scope",
                    st.id
                ));
            }
            if unchanged >= 2 && !st.instruction.contains("Edit the files") {
                st.instruction
                    .push_str(" Edit the files directly; an answer without edits fails.");
                reasons.push(format!(
                    "stage {}: {unchanged} attempts changed nothing",
                    st.id
                ));
            }
        }
        if let Some(last) = new.stages.last_mut() {
            for l in &lessons {
                if !last.instruction.contains(l.as_str()) {
                    last.instruction.push_str(&format!(" {l}"));
                    reasons.push(format!("lesson: {l}"));
                }
            }
        }
        if reasons.is_empty() {
            continue;
        }
        new.version = bump_patch(&old.version);
        let text = toml::to_string_pretty(&new).map_err(|e| OrgError::Invalid(e.to_string()))?;
        let header: String = reasons.iter().map(|r| format!("# why: {r}\n")).collect();
        let dir = repo.join(".launchpad").join("proposed").join("workflows");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{name}.toml"));
        std::fs::write(&path, format!("{header}{text}"))?;
        out.push(Improvement {
            name: name.clone(),
            changes: lp_workflow::describe::diff(&old, &new),
            reasons,
            path: format!(".launchpad/proposed/workflows/{name}.toml"),
        });
    }
    Ok(out)
}
