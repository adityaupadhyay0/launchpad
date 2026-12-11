//! Evidence bundles (EVD) and the append-only, hash-chained cost ledger (LED).
//!
//! The ledger is a JSON Lines file. Each entry stores the SHA-256 of the
//! previous entry, so any edit to history is detectable (EVD-06, NFR-05).

use lp_core::Actor;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// The provenance class of a claim (DISC-07, EVD-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// An instruction from a human or the profile.
    Instruction,
    /// A written policy.
    Policy,
    /// A fact read from a source.
    RetrievedFact,
    /// A reasoned interpretation.
    Inference,
    /// A claim not yet tested.
    Hypothesis,
    /// Something taken as given without evidence.
    Assumption,
}

/// One claim in an evidence bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    /// The claim.
    pub text: String,
    /// Its provenance class.
    pub provenance: Provenance,
    /// Source references (file paths, URLs, record ids).
    #[serde(default)]
    pub sources: Vec<String>,
}

/// The result of one check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    /// Check name, e.g. `cargo test`.
    pub name: String,
    /// Whether it passed.
    pub passed: bool,
    /// Short detail.
    #[serde(default)]
    pub detail: String,
}

/// Every cost term of the economic model, per run (LED-01). Money in USD.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct CostTerms {
    /// Writing and clarifying the specification.
    pub specification: f64,
    /// Assembling context.
    pub context: f64,
    /// Generating the change.
    pub generation: f64,
    /// Coordination overhead.
    pub coordination: f64,
    /// Verification.
    pub verification: f64,
    /// Retries.
    pub retries: f64,
    /// Human minutes spent (not money).
    pub human_minutes: f64,
}

impl CostTerms {
    /// Sum of the money terms (everything except `human_minutes`).
    pub fn money_total(&self) -> f64 {
        self.specification
            + self.context
            + self.generation
            + self.coordination
            + self.verification
            + self.retries
    }
}

/// The evidence attached to a change (EVD-01).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceBundle {
    /// Run id.
    pub run_id: String,
    /// Work item id.
    pub work_item: String,
    /// What the change is meant to achieve.
    pub intent: String,
    /// Instructions and policies in force.
    #[serde(default)]
    pub instructions_in_force: Vec<String>,
    /// Claims with provenance.
    #[serde(default)]
    pub claims: Vec<Claim>,
    /// Actions taken.
    #[serde(default)]
    pub actions: Vec<String>,
    /// Checks run.
    #[serde(default)]
    pub checks: Vec<CheckResult>,
    /// What was not checked (VER-07). `None` means nobody stated it, which is incomplete.
    #[serde(default)]
    pub not_checked: Option<Vec<String>>,
    /// Cost of the run.
    #[serde(default)]
    pub cost: CostTerms,
}

impl EvidenceBundle {
    /// EVD-04: list every reason this bundle is incomplete, in this order:
    /// - `"intent is empty"` when intent is blank;
    /// - `"no checks recorded"` when `checks` is empty;
    /// - `"not_checked not stated"` when `not_checked` is `None`;
    /// - `"claim {i} has no source"` for each claim with provenance
    ///   retrieved_fact or policy and no sources (i = index).
    ///
    /// Returns `Ok(())` when there are none.
    pub fn completeness(&self) -> Result<(), Vec<String>> {
        let mut reasons = Vec::new();
        if self.intent.trim().is_empty() {
            reasons.push("intent is empty".to_string());
        }
        if self.checks.is_empty() {
            reasons.push("no checks recorded".to_string());
        }
        if self.not_checked.is_none() {
            reasons.push("not_checked not stated".to_string());
        }
        for (i, claim) in self.claims.iter().enumerate() {
            if matches!(
                claim.provenance,
                Provenance::RetrievedFact | Provenance::Policy
            ) && claim.sources.is_empty()
            {
                reasons.push(format!("claim {i} has no source"));
            }
        }
        if reasons.is_empty() {
            Ok(())
        } else {
            Err(reasons)
        }
    }
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The change was accepted.
    Accepted,
    /// The change was rejected.
    Rejected,
    /// Escalated to a human.
    Escalated,
    /// The run failed.
    Failed,
}

/// Token usage of one model (LED-05, MOD-05).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUsage {
    /// Provider, e.g. `antigravity`, `anthropic`, `local`.
    pub provider: String,
    /// Model name and version.
    pub model: String,
    /// Input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
}

/// What a caller supplies to append an entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEntry {
    /// Run id.
    pub run_id: String,
    /// Work item id.
    pub work_item: String,
    /// Work class, if known.
    #[serde(default)]
    pub work_class: Option<String>,
    /// Who ran it.
    pub actor: Actor,
    /// Unix time in milliseconds.
    pub at_unix_ms: u64,
    /// Model usage.
    #[serde(default)]
    pub models: Vec<ModelUsage>,
    /// Cost terms.
    pub costs: CostTerms,
    /// Outcome.
    pub outcome: Outcome,
}

/// A stored ledger entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    /// 0-based sequence number.
    pub seq: u64,
    /// Hash of the previous entry; 64 zeros for the first.
    pub prev_hash: String,
    /// The recorded data.
    #[serde(flatten)]
    pub entry: NewEntry,
    /// The run's evidence file, referenced by hash (NFR-06). Covered by `hash`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<EvidenceRef>,
    /// Lowercase hex SHA-256 of this entry serialized to JSON with `hash` set to `""`.
    pub hash: String,
}

/// An evidence file referenced from the ledger by its SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRef {
    /// Path relative to the ledger's folder, with `/` separators.
    pub path: String,
    /// Lowercase hex SHA-256 of the file's bytes.
    pub sha256: String,
}

/// Lowercase hex SHA-256 of some bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Ledger errors.
#[derive(Debug, Error)]
pub enum LedgerError {
    /// File system error.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A line is not a valid entry.
    #[error("line {line}: {message}")]
    Corrupt {
        /// 1-based line number.
        line: usize,
        /// Parser message.
        message: String,
    },
    /// The chain is broken at this sequence number (bad seq, prev_hash or hash).
    #[error("hash chain broken at entry {0}")]
    Broken(u64),
    /// An evidence file is missing or no longer matches the hash in the ledger.
    #[error("evidence of entry {seq} ({path}) is missing or was changed")]
    Evidence {
        /// Sequence number.
        seq: u64,
        /// Evidence path as recorded.
        path: String,
    },
}

/// The hash used for the first entry's `prev_hash`.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// An append-only ledger stored as JSON Lines at `path` (KNW-06 file backend).
#[derive(Debug, Clone)]
pub struct FileLedger {
    path: PathBuf,
}

impl FileLedger {
    /// Open (or lazily create on first append) the ledger at `path`.
    pub fn open(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
        }
    }

    /// The file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// All entries in order. A missing file is an empty ledger.
    pub fn entries(&self) -> Result<Vec<LedgerEntry>, LedgerError> {
        let content = match std::fs::read_to_string(&self.path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(LedgerError::Io(e)),
        };
        let mut out = Vec::new();
        for (idx, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let entry: LedgerEntry =
                serde_json::from_str(line).map_err(|e| LedgerError::Corrupt {
                    line: idx + 1,
                    message: e.to_string(),
                })?;
            out.push(entry);
        }
        Ok(out)
    }

    /// Append an entry, assigning `seq`, `prev_hash` and `hash`. Writes one line and flushes.
    pub fn append(&self, entry: NewEntry) -> Result<LedgerEntry, LedgerError> {
        self.append_inner(entry, None)
    }

    /// Append an entry that references its evidence file by hash. `evidence` must lie inside
    /// the ledger's folder.
    pub fn append_with_evidence(
        &self,
        entry: NewEntry,
        evidence: &Path,
    ) -> Result<LedgerEntry, LedgerError> {
        let bytes = std::fs::read(evidence)?;
        let dir = self.path.parent().unwrap_or(Path::new("."));
        let rel = evidence
            .strip_prefix(dir)
            .unwrap_or(evidence)
            .to_string_lossy()
            .replace('\\', "/");
        self.append_inner(
            entry,
            Some(EvidenceRef {
                path: rel,
                sha256: sha256_hex(&bytes),
            }),
        )
    }

    fn append_inner(
        &self,
        entry: NewEntry,
        evidence: Option<EvidenceRef>,
    ) -> Result<LedgerEntry, LedgerError> {
        let existing = self.entries()?;
        let seq = existing.len() as u64;
        let prev_hash = existing
            .last()
            .map(|e| e.hash.clone())
            .unwrap_or_else(|| GENESIS.to_string());
        let mut ledger_entry = LedgerEntry {
            seq,
            prev_hash,
            entry,
            evidence,
            hash: String::new(),
        };
        ledger_entry.hash = entry_hash(&ledger_entry);
        let line = serde_json::to_string(&ledger_entry).map_err(|e| LedgerError::Corrupt {
            line: 0,
            message: e.to_string(),
        })?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{line}")?;
        file.flush()?;
        Ok(ledger_entry)
    }

    /// Verify the whole chain; returns the number of entries.
    pub fn verify(&self) -> Result<u64, LedgerError> {
        let entries = self.entries()?;
        let mut expected_prev = GENESIS.to_string();
        for (i, entry) in entries.iter().enumerate() {
            let expected_seq = i as u64;
            if entry.seq != expected_seq
                || entry.prev_hash != expected_prev
                || entry.hash != entry_hash(entry)
            {
                return Err(LedgerError::Broken(expected_seq));
            }
            expected_prev = entry.hash.clone();
        }
        Ok(entries.len() as u64)
    }

    /// Verify the chain and every referenced evidence file; returns the number of entries.
    pub fn verify_with_evidence(&self) -> Result<u64, LedgerError> {
        let n = self.verify()?;
        let dir = self.path.parent().unwrap_or(Path::new("."));
        for e in self.entries()? {
            if let Some(ev) = &e.evidence {
                let ok = std::fs::read(dir.join(&ev.path))
                    .map(|b| sha256_hex(&b) == ev.sha256)
                    .unwrap_or(false);
                if !ok {
                    return Err(LedgerError::Evidence {
                        seq: e.seq,
                        path: ev.path.clone(),
                    });
                }
            }
        }
        Ok(n)
    }

    /// Export the ledger as CSV, one row per entry (for auditors and spreadsheets).
    pub fn export_csv(&self) -> Result<String, LedgerError> {
        let mut out = String::from(
            "seq,at_unix_ms,run_id,work_item,work_class,actor,outcome,input_tokens,output_tokens,money,evidence,evidence_sha256,hash,prev_hash\n",
        );
        for e in self.entries()? {
            let (inp, outp) = e.entry.models.iter().fold((0u64, 0u64), |(a, b), m| {
                (a + m.input_tokens, b + m.output_tokens)
            });
            let actor = serde_json::to_string(&e.entry.actor).unwrap_or_default();
            let outcome = serde_json::to_value(e.entry.outcome)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            let cells = [
                e.seq.to_string(),
                e.entry.at_unix_ms.to_string(),
                e.entry.run_id.clone(),
                e.entry.work_item.clone(),
                e.entry.work_class.clone().unwrap_or_default(),
                actor,
                outcome,
                inp.to_string(),
                outp.to_string(),
                format!("{:.4}", e.entry.costs.money_total()),
                e.evidence
                    .as_ref()
                    .map(|v| v.path.clone())
                    .unwrap_or_default(),
                e.evidence
                    .as_ref()
                    .map(|v| v.sha256.clone())
                    .unwrap_or_default(),
                e.hash.clone(),
                e.prev_hash.clone(),
            ];
            let row: Vec<String> = cells
                .iter()
                .map(|c| {
                    if c.contains([',', '"', '\n']) {
                        format!("\"{}\"", c.replace('"', "\"\""))
                    } else {
                        c.clone()
                    }
                })
                .collect();
            out.push_str(&row.join(","));
            out.push('\n');
        }
        Ok(out)
    }

    /// LED-02: total money cost of all entries (optionally only one work class)
    /// divided by the number of `Accepted` entries among them. `None` when none were accepted.
    pub fn cost_per_accepted_change(
        &self,
        work_class: Option<&str>,
    ) -> Result<Option<f64>, LedgerError> {
        let entries = self.entries()?;
        let mut total_cost = 0.0;
        let mut accepted = 0u64;
        for entry in &entries {
            if let Some(wc) = work_class
                && entry.entry.work_class.as_deref() != Some(wc)
            {
                continue;
            }
            total_cost += entry.entry.costs.money_total();
            if entry.entry.outcome == Outcome::Accepted {
                accepted += 1;
            }
        }
        if accepted == 0 {
            Ok(None)
        } else {
            Ok(Some(total_cost / accepted as f64))
        }
    }
}

/// Compute the hash of an entry as documented on [`LedgerEntry::hash`].
pub fn entry_hash(entry: &LedgerEntry) -> String {
    let mut cloned = entry.clone();
    cloned.hash.clear();
    let json = serde_json::to_string(&cloned).unwrap_or_default();
    let digest = Sha256::digest(json.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
