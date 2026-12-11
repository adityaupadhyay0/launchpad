//! Adoption and drift across repositories: where the shared way of working is used, where it is
//! overridden, and how far each override has drifted.

use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

/// One repository override of a shared or built-in workflow.
#[derive(Debug, Clone, Serialize)]
pub struct Drift {
    pub workflow: String,
    pub against: String,
    pub changes: Vec<String>,
}

/// How one repository uses Launchpad.
#[derive(Debug, Clone, Serialize)]
pub struct RepoAdoption {
    pub repo: String,
    pub runs_total: usize,
    pub runs_30d: usize,
    pub verified: usize,
    pub first_try: usize,
    pub workflows: BTreeMap<String, usize>,
    pub drift: Vec<Drift>,
}

/// Read one repository.
pub fn repo_adoption(repo: &Path) -> RepoAdoption {
    let name = std::path::absolute(repo)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "repo".into());
    let lp = repo.join(".launchpad");
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut runs_total = 0;
    let mut runs_30d = 0;
    if let Ok(t) = std::fs::read_to_string(lp.join("ledger.jsonl")) {
        for v in t
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        {
            runs_total += 1;
            if v.get("at_unix_ms")
                .and_then(serde_json::Value::as_i64)
                .is_some_and(|ms| now_ms - ms <= 30 * 86_400_000)
            {
                runs_30d += 1;
            }
        }
    }
    let mut workflows: BTreeMap<String, usize> = BTreeMap::new();
    let (mut verified, mut first_try) = (0, 0);
    if let Ok(rd) = std::fs::read_dir(lp.join("runs")) {
        for e in rd.flatten() {
            if e.path().extension().is_none_or(|x| x != "json") {
                continue;
            }
            let Some(v) = std::fs::read_to_string(e.path())
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            else {
                continue;
            };
            if let Some(w) = v.get("workflow").and_then(serde_json::Value::as_str) {
                *workflows
                    .entry(w.split('@').next().unwrap_or(w).to_string())
                    .or_default() += 1;
            }
            if v.pointer("/outcome/kind")
                .and_then(serde_json::Value::as_str)
                == Some("verified")
            {
                verified += 1;
                if v.get("attempts")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|a| a.len() == 1)
                {
                    first_try += 1;
                }
            }
        }
    }
    let mut drift = Vec::new();
    let lib = lp_workflow::library_for(repo);
    if let Ok(rd) = std::fs::read_dir(lp.join("workflows")) {
        let mut paths: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        paths.sort();
        for p in paths {
            let Some(mine) = std::fs::read_to_string(&p)
                .ok()
                .and_then(|t| lp_workflow::parse_workflow(&t).ok())
            else {
                continue;
            };
            let (shared, against) = if let Some(ext) = &mine.extends {
                let parent = ext.split('@').next().unwrap_or(ext).to_string();
                (
                    lp_workflow::find(repo, &mine.name)
                        .ok()
                        .zip(lp_workflow::find(repo, &parent).ok())
                        .map(|(m, p)| (p, m)),
                    format!("extends {parent}"),
                )
            } else if let Ok(Some((w, o))) = lp_workflow::library::find_in_library(&lib, &mine.name)
            {
                (
                    Some((w, mine.clone())),
                    format!(
                        "{} library",
                        if o == lp_workflow::Origin::Team {
                            "team"
                        } else {
                            "organisation"
                        }
                    ),
                )
            } else if let Some(b) = lp_workflow::builtin()
                .into_iter()
                .find(|b| b.name == mine.name)
            {
                (Some((b, mine.clone())), "built-in".into())
            } else {
                (None, String::new())
            };
            if let Some((base, mine)) = shared {
                let changes = lp_workflow::describe::diff(&base, &mine);
                if !changes.is_empty() {
                    drift.push(Drift {
                        workflow: mine.name.clone(),
                        against,
                        changes,
                    });
                }
            }
        }
    }
    RepoAdoption {
        repo: name,
        runs_total,
        runs_30d,
        verified,
        first_try,
        workflows,
        drift,
    }
}

/// The report across repositories.
pub fn adoption_markdown(repos: &[RepoAdoption]) -> String {
    let mut o = String::from(
        "# Adoption\n\n| Repository | Runs (30 days) | Runs (all) | First try | Workflows | Overrides |\n|---|---|---|---|---|---|\n",
    );
    for r in repos {
        if r.runs_total == 0 && r.workflows.is_empty() {
            o.push_str(&format!(
                "| {} | not adopted | | | | {} |\n",
                r.repo,
                r.drift.len()
            ));
            continue;
        }
        let ft = if r.verified == 0 {
            "n/a".to_string()
        } else {
            format!("{:.0}%", r.first_try as f64 / r.verified as f64 * 100.0)
        };
        let wf: Vec<String> = r
            .workflows
            .iter()
            .map(|(k, v)| format!("{k} ({v})"))
            .collect();
        o.push_str(&format!(
            "| {} | {} | {} | {ft} | {} | {} |\n",
            r.repo,
            r.runs_30d,
            r.runs_total,
            wf.join(", "),
            r.drift.len()
        ));
    }
    let any: Vec<&RepoAdoption> = repos.iter().filter(|r| !r.drift.is_empty()).collect();
    if !any.is_empty() {
        o.push_str("\n## Drift\n");
        for r in any {
            for d in &r.drift {
                o.push_str(&format!(
                    "\n**{}** · `{}` against the {}:\n",
                    r.repo, d.workflow, d.against
                ));
                for c in &d.changes {
                    o.push_str(&format!("- {c}\n"));
                }
            }
        }
    }
    o
}
