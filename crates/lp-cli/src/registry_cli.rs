//! `launchpad workflows publish | install | search | score` (LANG-06, LANG-07).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lp_workflow::registry;

fn split(pack: &str) -> Result<(&str, &str), String> {
    pack.split_once('@')
        .ok_or_else(|| format!("{pack}: give name@version"))
}

/// This repository's scorecard for a workflow, from its ledger.
fn my_score(repo: &Path, name: &str, from: &str) -> registry::Score {
    let rows: Vec<_> = lp_learn::scorecard(repo)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.workflow == name)
        .collect();
    let runs: usize = rows.iter().map(|r| r.runs).sum();
    let tokens: u64 = rows.iter().map(|r| r.tokens).sum();
    registry::Score {
        from: from.to_string(),
        runs,
        verified: rows.iter().map(|r| r.accepted).sum(),
        first_try: rows.iter().map(|r| r.first_try).sum(),
        mean_tokens: if runs == 0 { 0 } else { tokens / runs as u64 },
    }
}

/// Where this repository's trusted signers are, if it requires signed packs.
fn allowed_signers(repo: &Path) -> Option<PathBuf> {
    let local = repo.join(".launchpad").join("allowed_signers");
    if local.is_file() {
        return Some(local);
    }
    lp_workflow::library_for(repo)
        .org
        .map(|o| o.join("allowed_signers"))
        .filter(|p| p.is_file())
}

pub fn publish(
    repo: &Path,
    name: &str,
    index: &Path,
    key: Option<&Path>,
    signer: Option<&str>,
    score: bool,
) -> Result<ExitCode, String> {
    let w = lp_workflow::find(repo, name).map_err(|e| e.to_string())?;
    let path = repo
        .join(".launchpad")
        .join("workflows")
        .join(format!("{name}.toml"));
    let text = std::fs::read_to_string(&path).map_err(|_| {
        format!(
            "{name} is not one of this repository's workflows (.launchpad/workflows/{name}.toml)"
        )
    })?;
    let id = registry::publish(index, &text, key, signer)?;
    println!(
        "published {id}{}",
        if key.is_some() {
            " (signed)"
        } else {
            " (unsigned)"
        }
    );
    if score {
        let label = repo
            .canonicalize()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "repository".into());
        registry::add_score(index, &w.name, &w.version, my_score(repo, &w.name, &label))?;
        println!("added this repository's scorecard");
    }
    println!("next: push the index so others can install it (Launchpad never pushes)");
    Ok(ExitCode::SUCCESS)
}

pub fn install(
    repo: &Path,
    pack: &str,
    index: &str,
    approve_commands: bool,
    force: bool,
) -> Result<ExitCode, String> {
    let (name, version) = split(pack)?;
    let fetched = registry::fetch(index)?;
    let signers = allowed_signers(repo);
    let c = registry::check(&fetched.dir, name, version, signers.as_deref())?;
    println!("{pack}: {}", c.entry.sentence);
    match (&c.entry.signer, &signers) {
        (Some(s), Some(_)) => println!("signature verified: {s}"),
        (Some(s), None) => {
            println!("signed by {s} (not verified: no allowed_signers in this repository)")
        }
        (None, _) => println!("unsigned"),
    }
    if !c.entry.commands.is_empty() {
        println!("this pack runs commands:");
        for cmd in &c.entry.commands {
            println!("  {cmd}");
        }
        if !approve_commands {
            return Err("installing a pack that runs commands needs your approval\nnext: read them, then add --approve-commands".into());
        }
    }
    let dest = repo
        .join(".launchpad")
        .join("workflows")
        .join(format!("{name}.toml"));
    if dest.exists() && !force {
        return Err(format!("{} already exists (use --force)", dest.display()));
    }
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&dest, &c.text).map_err(|e| e.to_string())?;
    println!("installed {pack} -> .launchpad/workflows/{name}.toml");
    Ok(ExitCode::SUCCESS)
}

pub fn search(term: Option<&str>, index: &str, json: bool) -> Result<ExitCode, String> {
    let fetched = registry::fetch(index)?;
    let idx = registry::Index::load(&fetched.dir)?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&idx).map_err(|e| e.to_string())?
        );
        return Ok(ExitCode::SUCCESS);
    }
    let term = term.map(str::to_lowercase);
    for (name, versions) in &idx.packs {
        for (version, v) in versions.iter().rev() {
            let hay = format!("{name} {}", v.sentence).to_lowercase();
            if term.as_ref().is_some_and(|t| !hay.contains(t.as_str())) {
                continue;
            }
            let t = registry::total(&v.scores);
            let measured = if t.runs == 0 {
                "no results reported yet".to_string()
            } else {
                format!(
                    "{} runs from {} · {:.0}% verified · {:.0}% first try · {} tokens/run",
                    t.runs,
                    t.from,
                    t.verified as f64 * 100.0 / t.runs as f64,
                    t.first_try as f64 * 100.0 / t.runs as f64,
                    t.mean_tokens
                )
            };
            println!(
                "{name}@{version}{}\n  {}\n  {measured}{}",
                if v.signer.is_some() { " (signed)" } else { "" },
                v.sentence,
                if v.commands.is_empty() {
                    String::new()
                } else {
                    format!("\n  runs: {}", v.commands.join(", "))
                }
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub fn score(repo: &Path, pack: &str, index: &Path, from: &str) -> Result<ExitCode, String> {
    let (name, version) = split(pack)?;
    let s = my_score(repo, name, from);
    let runs = s.runs;
    registry::add_score(index, name, version, s)?;
    println!("added {from}'s scorecard for {pack} ({runs} runs)");
    Ok(ExitCode::SUCCESS)
}
