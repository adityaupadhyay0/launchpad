//! The record: every decision about how the team works (a convention confirmed, a layer of
//! the orchestration changed, an intent confirmed) is appended to
//! `.launchpad/decisions.jsonl`, each entry chained to the one before by its hash. Anything
//! can be configured; nothing can be configured invisibly.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const RECORD_FILE: &str = ".launchpad/decisions.jsonl";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub seq: u64,
    pub at_unix_ms: u64,
    /// Who decided: the git user, or "launchpad" for what it proposes.
    pub by: String,
    /// What kind of decision, e.g. `conventions.confirm`, `orchestration.set`.
    pub kind: String,
    pub detail: serde_json::Value,
    /// Hash of the previous entry ("" for the first).
    pub prev: String,
    /// Hash of this entry's other fields.
    pub hash: String,
}

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("cannot read the record: {0}")]
    Read(String),
    #[error("cannot write the record: {0}")]
    Write(String),
    #[error("the record is broken at entry {0}: {1}")]
    Broken(u64, String),
}

fn path(root: &Path) -> PathBuf {
    root.join(RECORD_FILE)
}

fn digest(
    seq: u64,
    at: u64,
    by: &str,
    kind: &str,
    detail: &serde_json::Value,
    prev: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(format!("{seq}\n{at}\n{by}\n{kind}\n{detail}\n{prev}").as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The person deciding, from git's configured name, or "someone".
pub fn who(root: &Path) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["config", "user.name"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "someone".to_string())
}

pub fn entries(root: &Path) -> Result<Vec<Decision>, RecordError> {
    let p = path(root);
    if !p.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&p).map_err(|e| RecordError::Read(e.to_string()))?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| RecordError::Read(e.to_string())))
        .collect()
}

/// Append a decision, chained to the last one.
pub fn append(
    root: &Path,
    by: &str,
    kind: &str,
    detail: serde_json::Value,
) -> Result<Decision, RecordError> {
    let existing = entries(root)?;
    let (seq, prev) = existing
        .last()
        .map_or((1, String::new()), |d| (d.seq + 1, d.hash.clone()));
    let at = now_ms();
    let hash = digest(seq, at, by, kind, &detail, &prev);
    let d = Decision {
        seq,
        at_unix_ms: at,
        by: by.to_string(),
        kind: kind.to_string(),
        detail,
        prev,
        hash,
    };
    let p = path(root);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| RecordError::Write(e.to_string()))?;
    }
    let line = serde_json::to_string(&d).map_err(|e| RecordError::Write(e.to_string()))?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
        .map_err(|e| RecordError::Write(e.to_string()))?;
    writeln!(f, "{line}").map_err(|e| RecordError::Write(e.to_string()))?;
    Ok(d)
}

/// Check every entry's hash and link. Returns how many entries were verified.
pub fn verify(root: &Path) -> Result<u64, RecordError> {
    verify_entries(&entries(root)?)
}

pub fn verify_entries(list: &[Decision]) -> Result<u64, RecordError> {
    let links: Vec<Link<String>> = list
        .iter()
        .map(|d| Link {
            seq: d.seq,
            prev: d.prev.clone(),
            hash: d.hash.clone(),
            recomputed: digest(d.seq, d.at_unix_ms, &d.by, &d.kind, &d.detail, &d.prev),
        })
        .collect();
    check_links(&links).map_err(|(seq, why)| RecordError::Broken(seq, why.into()))
}

/// What the chain check needs from one entry: its position, the hash it points back to, the
/// hash written with it, and the hash of its content as it reads now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link<H> {
    pub seq: u64,
    pub prev: H,
    pub hash: H,
    pub recomputed: H,
}

/// The chain rule, separate from hashing so it can be checked exhaustively and proven:
/// entry i has sequence i+1, points at the previous entry's hash (the first at the empty
/// hash), and its content still hashes to what was written.
pub fn check_links<H: PartialEq + Default + Clone>(
    list: &[Link<H>],
) -> Result<u64, (u64, &'static str)> {
    let mut prev = H::default();
    for (i, d) in list.iter().enumerate() {
        let seq = i as u64 + 1;
        if d.seq != seq {
            return Err((seq, "sequence out of order"));
        }
        if d.prev != prev {
            return Err((seq, "link to the previous entry changed"));
        }
        if d.recomputed != d.hash {
            return Err((seq, "entry changed after it was written"));
        }
        prev = d.hash.clone();
    }
    Ok(list.len() as u64)
}

/// Proof harnesses for `cargo kani` (not run in CI). Hashes are modelled as values that are
/// distinct for distinct entries, which is what SHA-256 gives in practice.
#[cfg(kani)]
mod proofs {
    use super::*;

    fn honest(n: usize, hashes: &[u8; 4]) -> Vec<Link<u8>> {
        let mut out = Vec::new();
        let mut prev = 0u8;
        for (i, h) in hashes.iter().take(n).enumerate() {
            out.push(Link {
                seq: i as u64 + 1,
                prev,
                hash: *h,
                recomputed: *h,
            });
            prev = *h;
        }
        out
    }

    fn distinct_nonzero(h: &[u8; 4]) -> bool {
        h.iter().all(|x| *x != 0) && (0..4).all(|i| (0..4).all(|j| i == j || h[i] != h[j]))
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn honest_records_verify() {
        let h: [u8; 4] = kani::any();
        let n: usize = kani::any();
        kani::assume(n <= 4 && distinct_nonzero(&h));
        assert!(check_links(&honest(n, &h)).is_ok());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn any_edited_entry_is_detected() {
        let h: [u8; 4] = kani::any();
        let n: usize = kani::any();
        let i: usize = kani::any();
        let edited: u8 = kani::any();
        kani::assume(n >= 1 && n <= 4 && i < n && distinct_nonzero(&h) && edited != h[i]);
        let mut l = honest(n, &h);
        l[i].recomputed = edited;
        assert!(check_links(&l).is_err());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn removing_swapping_or_inserting_inside_is_detected() {
        let h: [u8; 4] = kani::any();
        let n: usize = kani::any();
        let i: usize = kani::any();
        let op: u8 = kani::any();
        kani::assume(n >= 2 && n <= 4 && i + 1 < n && distinct_nonzero(&h) && op < 3);
        let mut l = honest(n, &h);
        match op {
            0 => {
                l.remove(i);
            }
            1 => l.swap(i, i + 1),
            _ => {
                let c = l[i].clone();
                l.insert(i, c);
            }
        }
        assert!(check_links(&l).is_err());
    }
}
