//! Parallel work: which items can run side by side, in what waves, within what budget.
//!
//! Learned building Launchpad with many runs at once: worktrees isolate work but move conflicts
//! to merge time; items that share a hotspot (a registry, a main entry point, a shared test file)
//! collide; and parallelism must be paced to the model quota that is left.

pub mod queue;
pub use queue::{Entry, Outcome, QueueReport, run_queue};

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Errors.
#[derive(Debug, thiserror::Error)]
pub enum ParallelError {
    #[error("git: {0}")]
    Git(String),
    #[error("{0}")]
    Io(String),
}

/// A piece of work to schedule.
#[derive(Debug, Clone, Serialize)]
pub struct WorkItem {
    pub id: String,
    pub title: String,
    pub description: String,
}

/// What an item is predicted to touch.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Footprint {
    pub files: BTreeSet<String>,
    pub areas: BTreeSet<String>,
    pub hotspots: BTreeSet<String>,
}

/// Risk that two items conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

/// A risky pair.
#[derive(Debug, Clone, Serialize)]
pub struct Pair {
    pub a: String,
    pub b: String,
    pub risk: Risk,
    pub shared: Vec<String>,
}

/// A hotspot and what to do about it.
#[derive(Debug, Clone, Serialize)]
pub struct Hotspot {
    pub file: String,
    pub share: f64,
    pub advice: String,
}

/// A model pool's remaining quota, when the worker reports it.
#[derive(Debug, Clone, Serialize)]
pub struct Pool {
    pub name: String,
    pub window: String,
    pub remaining_percent: Option<u32>,
}

/// The plan.
#[derive(Debug, Clone, Serialize)]
pub struct ParallelPlan {
    pub waves: Vec<Vec<String>>,
    pub pairs: Vec<Pair>,
    pub hotspots: Vec<Hotspot>,
    pub footprints: BTreeMap<String, Footprint>,
    pub pools: Vec<Pool>,
    pub max_parallel: usize,
    pub advice: Vec<String>,
}

fn git(repo: &Path, args: &[&str]) -> Result<String, ParallelError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    if let Some(parent) = std::path::absolute(repo)
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let out = cmd
        .output()
        .map_err(|e| ParallelError::Git(e.to_string()))?;
    if !out.status.success() {
        return Err(ParallelError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The area of a path: `crates/x`, `packages/x`, ... or the first segment.
pub fn area_of(path: &str) -> String {
    let segs: Vec<&str> = path.split('/').collect();
    const C: [&str; 10] = [
        "crates", "packages", "apps", "services", "libs", "cmd", "pkg", "internal", "plugins",
        "modules",
    ];
    if segs.len() >= 2 && C.contains(&segs[0]) {
        format!("{}/{}", segs[0], segs[1])
    } else if segs.len() >= 2 {
        segs[0].to_string()
    } else {
        "(root)".into()
    }
}

/// Commits of recent history as lists of files (newest first).
pub fn history(repo: &Path, max_commits: usize) -> Result<Vec<Vec<String>>, ParallelError> {
    let out = git(
        repo,
        &[
            "-c",
            "core.quotepath=false",
            "log",
            "--no-merges",
            &format!("--max-count={max_commits}"),
            "--name-only",
            "--format=%x1e",
        ],
    )?;
    Ok(out
        .split('\u{1e}')
        .map(|c| {
            c.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .collect())
}

fn is_manifest(f: &str) -> bool {
    let n = f.rsplit('/').next().unwrap_or(f);
    matches!(
        n,
        "Cargo.lock"
            | "Cargo.toml"
            | "package.json"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "go.mod"
            | "go.sum"
            | "poetry.lock"
            | "uv.lock"
            | "Gemfile.lock"
            | "composer.lock"
    )
}

fn is_doc_or_meta(f: &str) -> bool {
    f.starts_with(".launchpad/")
        || f.starts_with("tasks/")
        || f.starts_with(".agents/")
        || f.ends_with(".md")
}

/// Files changed by more than `share` of recent commits, with advice.
pub fn hotspots(hist: &[Vec<String>], share: f64) -> Vec<Hotspot> {
    let n = hist.len().max(1) as f64;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for c in hist {
        for f in c {
            *counts.entry(f.as_str()).or_default() += 1;
        }
    }
    let mut out: Vec<Hotspot> = counts
        .into_iter()
        .filter(|(f, k)| !is_doc_or_meta(f) && *k as f64 / n > share)
        .map(|(f, k)| {
            let name = f.rsplit('/').next().unwrap_or(f);
            let advice = if lp_repo::is_test_path(f) {
                format!("split {f} by feature into separate test files, so parallel work adds files instead of editing one")
            } else if matches!(name, "main.rs" | "lib.rs" | "mod.rs" | "index.ts" | "index.js" | "main.go" | "app.py" | "__init__.py") {
                format!("make {f} a seam: move each command or registration into its own file and keep only a list here")
            } else if name.ends_with(".toml") || name.ends_with(".json") || name.ends_with(".lock") || name.ends_with(".yaml") {
                format!("{f} is shared configuration: let one item per wave change it, or merge it through the queue first")
            } else {
                format!("{f} changes in {:.0}% of commits: run one item touching it per wave", k as f64 / n * 100.0)
            };
            Hotspot { file: f.to_string(), share: k as f64 / n, advice }
        })
        .collect();
    out.sort_by(|a, b| b.share.total_cmp(&a.share));
    out
}

fn mentioned_paths(repo: &Path, text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for raw in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '(' | ')' | ',' | ';' | '"' | '\'' | '[' | ']' | '{' | '}'
            )
    }) {
        let t = raw.trim_end_matches(['.', ':']).trim_start_matches("./");
        if t.is_empty() || t.starts_with("http") || t.contains('*') {
            continue;
        }
        // crate or package names: lp-foo -> crates/lp-foo
        for root in ["crates", "packages", "apps", "services"] {
            let dir = format!("{root}/{t}");
            if !t.contains('/') && repo.join(&dir).is_dir() {
                out.insert(format!("{dir}/"));
            }
        }
        if t.contains('/') {
            let p = repo.join(t);
            if p.is_file() {
                out.insert(t.to_string());
            } else if p.is_dir() {
                out.insert(format!("{}/", t.trim_end_matches('/')));
            } else if t.contains('.') {
                // a file the item will create
                out.insert(t.to_string());
            }
        }
    }
    out
}

/// Predict an item's footprint: paths and crates it names, plus files that changed together
/// with those in at least 30% of their commits.
pub fn footprint(repo: &Path, item: &WorkItem, hist: &[Vec<String>], hot: &[Hotspot]) -> Footprint {
    let named = mentioned_paths(repo, &format!("{}\n{}", item.title, item.description));
    let mut files: BTreeSet<String> = BTreeSet::new();
    let mut areas: BTreeSet<String> = BTreeSet::new();
    for n in &named {
        if n.ends_with('/') {
            areas.insert(area_of(&format!("{n}x")));
        } else {
            files.insert(n.clone());
            areas.insert(area_of(n));
        }
    }
    // co-change for named files
    let mut extra = BTreeSet::new();
    for f in &files {
        let with: Vec<&Vec<String>> = hist.iter().filter(|c| c.contains(f)).collect();
        if with.len() < 3 {
            continue;
        }
        let mut co: BTreeMap<&str, usize> = BTreeMap::new();
        for c in &with {
            for g in c.iter() {
                if g != f
                    && !is_doc_or_meta(g)
                    && !is_manifest(g)
                    && !hot.iter().any(|h| &h.file == g)
                {
                    *co.entry(g.as_str()).or_default() += 1;
                }
            }
        }
        for (g, k) in co {
            if k as f64 / with.len() as f64 >= 0.5 {
                extra.insert(g.to_string());
            }
        }
    }
    files.extend(extra);
    for f in &files {
        areas.insert(area_of(f));
    }
    let hotspots: BTreeSet<String> = hot
        .iter()
        .filter(|h| files.contains(&h.file))
        .map(|h| h.file.clone())
        .collect();
    Footprint {
        files,
        areas,
        hotspots,
    }
}

/// The risk that two footprints conflict, and what they share. High (never side by side): a
/// shared source file, or a shared source hotspot. Medium (warned, allowed): a shared test file
/// or test hotspot. Low: only lockfiles or manifests (merge mechanically) or the same area.
pub fn risk(a: &Footprint, b: &Footprint) -> (Risk, Vec<String>) {
    let shared: Vec<String> = a
        .files
        .intersection(&b.files)
        .chain(a.hotspots.intersection(&b.hotspots))
        .filter(|f| !is_manifest(f))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let src: Vec<String> = shared
        .iter()
        .filter(|f| !lp_repo::is_test_path(f))
        .cloned()
        .collect();
    if !src.is_empty() {
        return (Risk::High, src);
    }
    if !shared.is_empty() {
        return (Risk::Medium, shared);
    }
    let shared_areas: Vec<String> = a.areas.intersection(&b.areas).cloned().collect();
    (Risk::Low, shared_areas)
}

/// Read the worker's remaining quota (Antigravity's `agy usage`), when available.
pub fn pools() -> Vec<Pool> {
    let Ok(out) = Command::new("agy").arg("usage").output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .filter_map(|l| {
            let cols: Vec<&str> = l.split('\t').collect();
            if cols.len() < 3 || !cols[1].contains("Limit") {
                return None;
            }
            Some(Pool {
                name: cols[0].trim().to_string(),
                window: cols[1]
                    .trim()
                    .replace(" Limit Remaining", "")
                    .to_lowercase(),
                remaining_percent: cols[2].trim().trim_end_matches('%').parse().ok(),
            })
        })
        .collect()
}

/// Plan waves: items whose footprints carry medium or high risk never share a wave; waves hold
/// at most `max_parallel` items; larger footprints go first.
pub fn plan(
    repo: &Path,
    items: &[WorkItem],
    max_parallel: usize,
    pools_now: Vec<Pool>,
) -> Result<ParallelPlan, ParallelError> {
    let hist = history(repo, 1000)?;
    let hot = hotspots(&hist, 0.10);
    let mut fps: BTreeMap<String, Footprint> = BTreeMap::new();
    for it in items {
        fps.insert(it.id.clone(), footprint(repo, it, &hist, &hot));
    }
    let mut pairs = Vec::new();
    for (i, a) in items.iter().enumerate() {
        for b in items.iter().skip(i + 1) {
            let (r, shared) = risk(&fps[&a.id], &fps[&b.id]);
            if r > Risk::Low {
                pairs.push(Pair {
                    a: a.id.clone(),
                    b: b.id.clone(),
                    risk: r,
                    shared,
                });
            }
        }
    }
    pairs.sort_by_key(|x| std::cmp::Reverse(x.risk));
    let conflicts = |x: &str, y: &str| {
        pairs
            .iter()
            .any(|p| p.risk == Risk::High && ((p.a == x && p.b == y) || (p.a == y && p.b == x)))
    };
    let mut order: Vec<&WorkItem> = items.iter().collect();
    order.sort_by(|a, b| {
        fps[&b.id]
            .files
            .len()
            .cmp(&fps[&a.id].files.len())
            .then(a.id.cmp(&b.id))
    });
    let cap = max_parallel.max(1);
    let mut waves: Vec<Vec<String>> = Vec::new();
    for it in order {
        let slot = waves
            .iter()
            .position(|w| w.len() < cap && w.iter().all(|o| !conflicts(o, &it.id)));
        match slot {
            Some(i) => waves[i].push(it.id.clone()),
            None => waves.push(vec![it.id.clone()]),
        }
    }
    let mut advice = Vec::new();
    let high: Vec<&Pair> = pairs.iter().filter(|p| p.risk == Risk::High).collect();
    for p in high.iter().take(4) {
        advice.push(format!(
            "{} and {} both change {}: put the shared interface's tests on main first, then run both as contract-first",
            p.a, p.b, p.shared.join(", ")
        ));
    }
    if high.len() > 4 {
        advice.push(format!(
            "{} more pairs share source files (see kept apart)",
            high.len() - 4
        ));
    }
    for h in hot.iter().take(5) {
        if fps
            .values()
            .filter(|f| f.hotspots.contains(&h.file))
            .count()
            >= 2
            && !is_manifest(&h.file)
        {
            advice.push(h.advice.clone());
        }
    }
    let low: Vec<&Pool> = pools_now
        .iter()
        .filter(|p| p.remaining_percent.is_some_and(|r| r < 20))
        .collect();
    if !low.is_empty() {
        advice.push(format!(
            "quota is low ({}): run one wave at a time with the cheapest adequate models; a wave of {cap} can drain a small window in minutes",
            low.iter().map(|p| format!("{} {} {}%", p.name, p.window, p.remaining_percent.unwrap_or(0))).collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(ParallelPlan {
        waves,
        pairs,
        hotspots: hot.into_iter().take(10).collect(),
        footprints: fps,
        pools: pools_now,
        max_parallel: cap,
        advice,
    })
}

/// Read work items from `tasks/<id>.md`-style files: id from the file name, title from the first
/// heading or line, description from the rest.
pub fn items_from_files(paths: &[PathBuf]) -> Result<Vec<WorkItem>, ParallelError> {
    let mut out = Vec::new();
    for p in paths {
        let text = std::fs::read_to_string(p)
            .map_err(|e| ParallelError::Io(format!("{}: {e}", p.display())))?;
        let id = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let first = text
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim_start_matches('#')
            .trim();
        let title: String = first.chars().take(120).collect();
        out.push(WorkItem {
            id,
            title,
            description: text,
        });
    }
    Ok(out)
}
