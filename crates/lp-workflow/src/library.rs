//! The organisation library: a directory (usually a git checkout) shared by every repository.
//! `workflows/` holds the organisation's workflows; `teams/<team>/workflows/` a team's. A
//! repository finds it through `org` (and `team`) in `.launchpad/config.toml` or the
//! `LAUNCHPAD_ORG` / `LAUNCHPAD_TEAM` environment variables. Lookup order: repository, team,
//! organisation, built-in.

use crate::{Origin, Workflow, WorkflowError, parse_workflow};
use std::path::{Path, PathBuf};

/// Where a repository's library is, if it has one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Library {
    pub org: Option<PathBuf>,
    pub team: Option<String>,
}

fn expand(repo: &Path, raw: &str) -> PathBuf {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    let p = PathBuf::from(raw);
    if p.is_absolute() { p } else { repo.join(p) }
}

/// The library configured for `repo` (environment first, then `.launchpad/config.toml`).
pub fn library_for(repo: &Path) -> Library {
    let cfg: Option<toml::Value> =
        std::fs::read_to_string(repo.join(".launchpad").join("config.toml"))
            .ok()
            .and_then(|t| toml::from_str(&t).ok());
    let get = |k: &str| {
        cfg.as_ref()
            .and_then(|c| c.get(k))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let org = std::env::var("LAUNCHPAD_ORG")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| get("org"));
    let team = std::env::var("LAUNCHPAD_TEAM")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| get("team"));
    Library {
        org: org.map(|o| expand(repo, &o)),
        team,
    }
}

impl Library {
    /// The library levels that exist, highest precedence first.
    pub fn levels(&self) -> Vec<(Origin, PathBuf)> {
        let mut out = Vec::new();
        if let Some(org) = &self.org {
            if let Some(t) = &self.team {
                out.push((Origin::Team, org.join("teams").join(t).join("workflows")));
            }
            out.push((Origin::Org, org.join("workflows")));
        }
        out
    }
}

/// Find `name` in the library levels.
pub fn find_in_library(
    lib: &Library,
    name: &str,
) -> Result<Option<(Workflow, Origin)>, WorkflowError> {
    for (origin, dir) in lib.levels() {
        let p = dir.join(format!("{name}.toml"));
        if let Ok(text) = std::fs::read_to_string(&p) {
            let w = parse_workflow(&text)
                .map_err(|e| WorkflowError::Invalid(format!("{}: {e}", p.display())))?;
            if w.name != name {
                return Err(WorkflowError::Invalid(format!(
                    "{} declares name {}",
                    p.display(),
                    w.name
                )));
            }
            return Ok(Some((w, origin)));
        }
    }
    Ok(None)
}

/// Every library workflow, highest level first, a name hidden by a higher level skipped.
pub fn list_library(lib: &Library) -> Vec<(Workflow, Origin)> {
    let mut out: Vec<(Workflow, Origin)> = Vec::new();
    for (origin, dir) in lib.levels() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        paths.sort();
        for p in paths {
            if let Some(w) = std::fs::read_to_string(&p)
                .ok()
                .and_then(|t| parse_workflow(&t).ok())
            {
                if !out.iter().any(|(o, _)| o.name == w.name) {
                    out.push((w, origin));
                }
            }
        }
    }
    out
}

fn bump_version(v: &str, how: &str) -> String {
    let mut p: Vec<u64> = v.split('.').map(|x| x.parse().unwrap_or(0)).collect();
    p.resize(3, 0);
    match how {
        "major" => format!("{}.0.0", p[0] + 1),
        "minor" => format!("{}.{}.0", p[0], p[1] + 1),
        _ => format!("{}.{}.{}", p[0], p[1], p[2] + 1),
    }
}

fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> { v.split('.').map(|x| x.parse().unwrap_or(0)).collect() };
    parse(a) > parse(b)
}

/// Share the repository's workflow `name` into the library (the team's when `team` is given):
/// its version is bumped past what the library already has, and its source records where it
/// came from. Returns the written path and the version.
pub fn share(
    repo: &Path,
    lib: &Library,
    name: &str,
    team: Option<&str>,
    bump: &str,
) -> Result<(PathBuf, String), WorkflowError> {
    let org = lib
        .org
        .clone()
        .ok_or_else(|| WorkflowError::Invalid("no organisation library: set org = \"<path>\" in .launchpad/config.toml or LAUNCHPAD_ORG".into()))?;
    let src = repo
        .join(".launchpad")
        .join("workflows")
        .join(format!("{name}.toml"));
    let text = std::fs::read_to_string(&src).map_err(|_| {
        WorkflowError::NotFound(format!(
            "{name} (only repository workflows in .launchpad/workflows/ can be shared)"
        ))
    })?;
    let mut w = parse_workflow(&text)?;
    let dir = match team {
        Some(t) => org.join("teams").join(t).join("workflows"),
        None => org.join("workflows"),
    };
    let dest = dir.join(format!("{name}.toml"));
    if let Some(existing) = std::fs::read_to_string(&dest)
        .ok()
        .and_then(|t| parse_workflow(&t).ok())
    {
        let bumped = bump_version(&existing.version, bump);
        w.version = if newer(&w.version, &existing.version) && !newer(&bumped, &w.version) {
            w.version.clone()
        } else {
            bumped
        };
    }
    let repo_name = std::path::absolute(repo)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "a repository".into());
    let base_source = w
        .source
        .clone()
        .map(|s| format!("{s}; "))
        .unwrap_or_default();
    w.source = Some(format!(
        "{base_source}shared from {repo_name} by launchpad share"
    ));
    std::fs::create_dir_all(&dir).map_err(|e| WorkflowError::Io(e.to_string()))?;
    let out = toml::to_string(&w).map_err(|e| WorkflowError::Invalid(e.to_string()))?;
    std::fs::write(&dest, out).map_err(|e| WorkflowError::Io(e.to_string()))?;
    Ok((dest, w.version))
}
