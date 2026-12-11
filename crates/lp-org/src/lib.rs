//! Launchpad for organisations: people and attribution, review routing and review time,
//! graduated autonomy and escaped defects, lessons across repositories, improvement
//! proposals, and multi-repository workspaces.

pub mod autonomy;
pub mod improve;
pub mod people;
pub mod review;
pub mod workspace;

use std::path::Path;

use thiserror::Error;

/// Errors.
#[derive(Debug, Error)]
pub enum OrgError {
    /// File system error.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A file or input is invalid.
    #[error("{0}")]
    Invalid(String),
    /// The person may not do this.
    #[error("{0}")]
    NotAllowed(String),
    /// Every action needs a person's name.
    #[error("every action is attributed: pass --as <your name>")]
    Unattributed,
    /// git failed.
    #[error("git: {0}")]
    Git(String),
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn git(repo: &Path, args: &[&str]) -> Result<String, OrgError> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(OrgError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(crate) fn ledger_entries(repo: &Path) -> Vec<lp_ledger::LedgerEntry> {
    lp_ledger::FileLedger::open(repo.join(".launchpad").join("ledger.jsonl"))
        .entries()
        .unwrap_or_default()
}
