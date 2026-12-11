//! The review packet: everything a reviewer needs to decide on a verified change in minutes,
//! built only from the run record and git, never from the agent's own account of itself.

use crate::{CallError, RepoConfig, runs};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

/// A finished packet.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ReviewPacket {
    pub markdown: String,
    pub risk: String,
    pub flags: Vec<String>,
}

fn numstat(root: &Path, base: &str, id: &str) -> Vec<(String, u64)> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args([
        "-c",
        "core.quotepath=false",
        "diff",
        "--numstat",
        &format!("{base}...lp/{id}"),
    ]);
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            (c.len() >= 3).then(|| {
                (
                    c[2].to_string(),
                    c[0].parse::<u64>().unwrap_or(0) + c[1].parse::<u64>().unwrap_or(0),
                )
            })
        })
        .collect()
}

fn is_manifest(f: &str) -> bool {
    let n = f.rsplit('/').next().unwrap_or(f).to_ascii_lowercase();
    matches!(
        n.as_str(),
        "cargo.toml"
            | "cargo.lock"
            | "package.json"
            | "pnpm-lock.yaml"
            | "package-lock.json"
            | "yarn.lock"
            | "go.mod"
            | "go.sum"
            | "pyproject.toml"
            | "poetry.lock"
    ) || n.starts_with("requirements") && n.ends_with(".txt")
}

fn sensitive(f: &str) -> bool {
    let l = f.to_ascii_lowercase();
    [
        "auth",
        "security",
        "crypto",
        "migration",
        "payment",
        "secret",
    ]
    .iter()
    .any(|k| l.contains(k))
}

fn ci_or_build(f: &str) -> bool {
    f.starts_with(".github/")
        || f == ".gitlab-ci.yml"
        || f.ends_with("Dockerfile")
        || f.ends_with("Makefile")
}

/// The people who most often changed the touched files before this run (risk-based routing:
/// a change goes to whoever knows that code best). Excludes Launchpad's own commits.
pub fn suggested_reviewers(
    root: &Path,
    base: &str,
    files: &[(String, u64)],
) -> Vec<(String, usize)> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for (f, _) in files.iter().take(20) {
        let Ok(out) = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "log",
                "--no-merges",
                "--max-count=200",
                "--format=%an",
                base,
                "--",
                f,
            ])
            .output()
        else {
            continue;
        };
        for who in String::from_utf8_lossy(&out.stdout).lines() {
            let w = who.trim();
            if !w.is_empty()
                && !w.to_ascii_lowercase().contains("launchpad")
                && !w.contains("[bot]")
            {
                *counts.entry(w.to_string()).or_default() += 1;
            }
        }
    }
    let mut v: Vec<(String, usize)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(3);
    v
}

/// Build the packet for run `id`.
pub fn review_packet(root: &Path, id: &str) -> Result<ReviewPacket, CallError> {
    let run = runs::show_run(root, id)?;
    let base = RepoConfig::load(root)
        .ok()
        .and_then(|c| c.base)
        .unwrap_or_else(|| "main".into());
    let files = numstat(root, &base, id);
    let total: u64 = files.iter().map(|(_, n)| n).sum();
    let mut flags: Vec<String> = Vec::new();
    let mut high = false;
    for (f, _) in &files {
        if is_manifest(f) {
            flags.push(format!("dependencies changed: `{f}`"));
            high = true;
        }
        if sensitive(f) {
            flags.push(format!("sensitive area: `{f}`"));
            high = true;
        }
        if lp_repo::is_test_path(f) {
            flags.push(format!("tests changed: `{f}`"));
        }
        if ci_or_build(f) {
            flags.push(format!("CI or build configuration: `{f}`"));
        }
    }
    if total > 300 {
        flags.push(format!("large change: {total} lines"));
    }
    if files.len() > 10 {
        flags.push(format!("many files: {}", files.len()));
    }
    let risk = if high {
        "high"
    } else if flags.iter().any(|f| !f.starts_with("tests changed")) {
        "medium"
    } else {
        "low"
    };

    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut md = format!(
        "# Review: {id} {}\n\nstate: {} · workflow: {} · risk: {risk}\n\n## What was asked\n\n{}\n",
        s(&run["title"]),
        s(&run["state"]),
        s(&run["workflow"]),
        s(&run["plan"]["intent"]["goal"])
    );
    if let Some(acs) = run["plan"]["acceptance"].as_array() {
        for a in acs {
            md.push_str(&format!("- {}: {}\n", s(&a["id"]), s(&a["text"])));
        }
    }
    md.push_str(&format!(
        "\n## What changed\n\n{} files, {total} lines\n\n",
        files.len()
    ));
    for (f, n) in &files {
        md.push_str(&format!("- `{f}` ({n})\n"));
    }
    md.push_str("\n## Proof\n\n| check | status | detail |\n|---|---|---|\n");
    if let Some(rows) = run["proof"].as_array() {
        for r in rows {
            md.push_str(&format!(
                "| {} | {} | {} |\n",
                s(&r["name"]),
                s(&r["status"]),
                s(&r["detail"]).replace('|', "/")
            ));
        }
    }
    md.push_str("\n## Look closely at\n\n");
    if flags.is_empty() {
        md.push_str("nothing flagged\n");
    }
    for f in &flags {
        md.push_str(&format!("- {f}\n"));
    }
    // ORG-06: low-risk, machine-verified changes get an evidence review; the rest go to the
    // owning team's approvers.
    let people = lp_org::people::People::load(root).unwrap_or_default();
    let paths: Vec<String> = files.iter().map(|(f, _)| f.clone()).collect();
    let (route, why) = lp_org::review::route(&people, risk, &flags, &paths);
    md.push_str("\n## Review\n\n");
    match &route {
        lp_org::review::Route::Evidence => md.push_str(&format!("evidence review ({why})\n")),
        lp_org::review::Route::Approvers { names, team } => md.push_str(&format!(
            "line-by-line review by {}{} ({why})\n",
            if names.is_empty() {
                "the suggested reviewers".to_string()
            } else {
                names.join(", ")
            },
            team.as_ref()
                .map(|t| format!(" of team {t}"))
                .unwrap_or_default()
        )),
    }
    let reviewers = suggested_reviewers(root, &base, &files);
    if !reviewers.is_empty() {
        md.push_str("\n## Suggested reviewers\n\n");
        for (who, n) in &reviewers {
            md.push_str(&format!("- {who} ({n} earlier changes to these files)\n"));
        }
    }
    let attempts = run["attempts"].as_array().map_or(0, Vec::len);
    md.push_str(&format!(
        "\n## Cost\n\ntokens: {} · attempts: {attempts}\n",
        run["tokens"].as_u64().unwrap_or(0)
    ));
    let not_checked: Vec<String> = run["proof"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|r| r["status"] == "not checked")
                .map(|r| s(&r["name"]))
                .collect()
        })
        .unwrap_or_default();
    md.push_str(&format!(
        "\n## Not checked\n\n{}\n",
        if not_checked.is_empty() {
            "nothing".into()
        } else {
            not_checked.join(", ")
        }
    ));
    // LANG-03: the packet in the organisation's words.
    let md = lp_workflow::Vocabulary::load(root)
        .unwrap_or_default()
        .render(&md);
    let dir = root.join(".launchpad").join("reviews");
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join(format!("{id}.md")), &md);
    }
    Ok(ReviewPacket {
        markdown: md,
        risk: risk.into(),
        flags,
    })
}
