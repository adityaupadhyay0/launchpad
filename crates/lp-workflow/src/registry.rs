//! The registry (LANG-06) and measured listings (LANG-07).
//!
//! An index is a git repository: `index.json` lists every pack version with its SHA-256, its
//! signer and the commands it runs; `packs/<name>/<version>.toml` holds the pack and
//! `<version>.toml.sig` its SSH signature (`ssh-keygen -Y sign`, namespace `launchpad-pack`).
//! Packs are data. A pack whose stages run commands shows them, and installing it needs an
//! explicit approval. Versions are immutable. Listings carry opt-in scorecards that teams
//! publish from their own ledgers, so packs compete on results.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{StageCheck, Workflow, parse_workflow};

/// The signature namespace.
pub const NAMESPACE: &str = "launchpad-pack";

/// One opt-in scorecard from one team's ledger.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Score {
    /// Who reported it (a repository or team name; nothing more is shared).
    pub from: String,
    /// Recorded runs.
    pub runs: usize,
    /// Accepted (verified) runs.
    pub verified: usize,
    /// Accepted on the first attempt.
    pub first_try: usize,
    /// Mean tokens per run.
    pub mean_tokens: u64,
}

/// One published version.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Version {
    /// Path of the pack in the index.
    pub file: String,
    /// SHA-256 of the pack file.
    pub sha256: String,
    /// Signer identity, when signed.
    #[serde(default)]
    pub signer: Option<String>,
    /// The workflow's one-sentence summary.
    #[serde(default)]
    pub sentence: String,
    /// Commands its stages run (shown before install).
    #[serde(default)]
    pub commands: Vec<String>,
    /// Opt-in scorecards.
    #[serde(default)]
    pub scores: Vec<Score>,
}

/// `index.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    /// name → version → entry.
    #[serde(default)]
    pub packs: BTreeMap<String, BTreeMap<String, Version>>,
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Commit in the index as its own configured author (the publisher); only an index with no
/// identity configured falls back to Launchpad's.
fn commit(index: &Path, message: &str) -> Result<String, String> {
    let has_identity = git(index, &["config", "user.email"])
        .map(|e| !e.trim().is_empty())
        .unwrap_or(false);
    let mut args: Vec<&str> = Vec::new();
    if !has_identity {
        args.extend([
            "-c",
            "user.name=Launchpad",
            "-c",
            "user.email=launchpad@localhost",
        ]);
    }
    args.extend(["-c", "commit.gpgsign=false", "commit", "-q", "-m", message]);
    git(index, &args)
}

impl Index {
    /// Read `index.json` (empty when absent).
    pub fn load(dir: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(dir.join("index.json")) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| format!("index.json: {e}")),
            Err(_) => Ok(Self::default()),
        }
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("index.json"), text + "\n").map_err(|e| e.to_string())
    }
}

/// The commands a workflow's stages run.
pub fn commands_of(w: &Workflow) -> Vec<String> {
    w.stages
        .iter()
        .filter(|s| s.check == StageCheck::Command)
        .filter_map(|s| s.command.clone())
        .collect()
}

/// Publish `text` (a workflow) into the index checkout at `index`, signed with the SSH key
/// `sign_key` when given, and commit it there. Never pushes.
pub fn publish(
    index: &Path,
    text: &str,
    sign_key: Option<&Path>,
    signer: Option<&str>,
) -> Result<String, String> {
    let w = parse_workflow(text).map_err(|e| e.to_string())?;
    let mut idx = Index::load(index)?;
    if idx
        .packs
        .get(&w.name)
        .is_some_and(|v| v.contains_key(&w.version))
    {
        return Err(format!(
            "{}@{} is already published; versions never change (bump the version)",
            w.name, w.version
        ));
    }
    let rel = format!("packs/{}/{}.toml", w.name, w.version);
    let path = index.join(&rel);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    let mut signed_by = None;
    if let Some(key) = sign_key {
        let out = Command::new("ssh-keygen")
            .args(["-Y", "sign", "-n", NAMESPACE, "-f"])
            .arg(key)
            .arg(&path)
            .output()
            .map_err(|e| format!("ssh-keygen: {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&path);
            return Err(format!(
                "signing failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        signed_by = Some(signer.unwrap_or("publisher").to_string());
    }
    idx.packs.entry(w.name.clone()).or_default().insert(
        w.version.clone(),
        Version {
            file: rel.clone(),
            sha256: hex(text.as_bytes()),
            signer: signed_by,
            sentence: crate::sentence(&w),
            commands: commands_of(&w),
            scores: Vec::new(),
        },
    );
    idx.save(index)?;
    if index.join(".git").exists() {
        git(index, &["add", "-A"])?;
        commit(index, &format!("publish {}@{}", w.name, w.version))?;
    }
    Ok(format!("{}@{}", w.name, w.version))
}

/// Add this repository's scorecard for `name@version` to the index (opt-in, LANG-07).
pub fn add_score(index: &Path, name: &str, version: &str, score: Score) -> Result<(), String> {
    let mut idx = Index::load(index)?;
    let v = idx
        .packs
        .get_mut(name)
        .and_then(|vs| vs.get_mut(version))
        .ok_or_else(|| format!("{name}@{version} is not in the index"))?;
    v.scores.retain(|s| s.from != score.from);
    v.scores.push(score);
    idx.save(index)?;
    if index.join(".git").exists() {
        git(index, &["add", "index.json"])?;
        let _ = commit(index, &format!("score {name}@{version}"));
    }
    Ok(())
}

/// Totals over every reported scorecard.
pub fn total(scores: &[Score]) -> Score {
    let runs: usize = scores.iter().map(|s| s.runs).sum();
    let tokens: u64 = scores.iter().map(|s| s.mean_tokens * s.runs as u64).sum();
    Score {
        from: format!("{} teams", scores.len()),
        runs,
        verified: scores.iter().map(|s| s.verified).sum(),
        first_try: scores.iter().map(|s| s.first_try).sum(),
        mean_tokens: if runs == 0 { 0 } else { tokens / runs as u64 },
    }
}

/// A clone of a remote index, removed when dropped.
pub struct Fetched {
    /// The index folder.
    pub dir: PathBuf,
    temp: bool,
}

impl Drop for Fetched {
    fn drop(&mut self) {
        if self.temp {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// A local index folder, or a shallow clone of a git URL.
pub fn fetch(index: &str) -> Result<Fetched, String> {
    let p = Path::new(index);
    if p.is_dir() {
        return Ok(Fetched {
            dir: p.to_path_buf(),
            temp: false,
        });
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("launchpad-index-{}-{nanos}", std::process::id()));
    let out = Command::new("git")
        .args(["clone", "-q", "--depth", "1", index])
        .arg(&dir)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cannot fetch the index {index}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(Fetched { dir, temp: true })
}

/// What an install found, before anything is written.
#[derive(Debug, Clone)]
pub struct Checked {
    /// The pack text.
    pub text: String,
    /// The workflow.
    pub workflow: Workflow,
    /// The index entry.
    pub entry: Version,
}

/// Check `name@version` in the index: hash, signature (required when `allowed_signers` is
/// given), and parse. Writes nothing.
pub fn check(
    index: &Path,
    name: &str,
    version: &str,
    allowed_signers: Option<&Path>,
) -> Result<Checked, String> {
    let idx = Index::load(index)?;
    let versions = idx
        .packs
        .get(name)
        .ok_or_else(|| format!("{name} is not in the index"))?;
    let entry = versions.get(version).cloned().ok_or_else(|| {
        format!(
            "{name}@{version} is not in the index (versions: {})",
            versions.keys().cloned().collect::<Vec<_>>().join(", ")
        )
    })?;
    let path = index.join(&entry.file);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", entry.file))?;
    if hex(text.as_bytes()) != entry.sha256 {
        return Err(format!(
            "{name}@{version}: the pack does not match its hash in the index"
        ));
    }
    if let Some(signers) = allowed_signers {
        let signer = entry.signer.clone().ok_or_else(|| {
            format!("{name}@{version} is not signed, and this repository requires signed packs")
        })?;
        let sig = PathBuf::from(format!("{}.sig", path.display()));
        let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
        let out = Command::new("ssh-keygen")
            .args(["-Y", "verify", "-n", NAMESPACE, "-f"])
            .arg(signers)
            .args(["-I", &signer, "-s"])
            .arg(&sig)
            .stdin(file)
            .output()
            .map_err(|e| format!("ssh-keygen: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "{name}@{version}: the signature does not verify for {signer}"
            ));
        }
    }
    let workflow = parse_workflow(&text).map_err(|e| e.to_string())?;
    if workflow.name != name || workflow.version != version {
        return Err(format!(
            "{name}@{version}: the pack says {}@{}",
            workflow.name, workflow.version
        ));
    }
    Ok(Checked {
        text,
        workflow,
        entry,
    })
}
