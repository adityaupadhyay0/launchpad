//! The work register (PLN-01, DISC-11): one register for all work, discovered,
//! requested or started by humans, with every state change recorded (HUM-01).

use lp_core::Actor;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Where a work item came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    /// Found by discovery in a source (e.g. `git:abc123`, `issue:42`).
    Discovered {
        /// Source reference.
        source: String,
    },
    /// Requested by someone (PLN-02).
    Requested {
        /// Who asked.
        by: String,
    },
    /// Started by a human directly in a system of record (HUM-01).
    Human {
        /// Who started it.
        by: String,
    },
}

/// Lifecycle state of a work item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkState {
    /// Known but not yet accepted as work.
    Proposed,
    /// Accepted and ready to start.
    Ready,
    /// Being worked on.
    InProgress,
    /// Waiting for review.
    InReview,
    /// Blocked on something.
    Blocked,
    /// Finished (terminal).
    Done,
    /// Will not be done (terminal).
    Rejected,
}

impl WorkState {
    /// Allowed transitions:
    /// Proposed → Ready | Rejected;
    /// Ready → InProgress | Blocked | Rejected;
    /// InProgress → InReview | Blocked | Ready;
    /// InReview → Done | InProgress | Rejected;
    /// Blocked → Ready | Rejected;
    /// Done and Rejected → nothing.
    pub fn can_move_to(self, to: WorkState) -> bool {
        matches!(
            (self, to),
            (Self::Proposed, Self::Ready | Self::Rejected)
                | (
                    Self::Ready,
                    Self::InProgress | Self::Blocked | Self::Rejected
                )
                | (
                    Self::InProgress,
                    Self::InReview | Self::Blocked | Self::Ready
                )
                | (
                    Self::InReview,
                    Self::Done | Self::InProgress | Self::Rejected
                )
                | (Self::Blocked, Self::Ready | Self::Rejected)
        )
    }
}

/// A recorded state change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transition {
    /// Previous state.
    pub from: WorkState,
    /// New state.
    pub to: WorkState,
    /// Unix milliseconds.
    pub at_unix_ms: u64,
    /// Who made the change.
    pub actor: Actor,
    /// Optional reason.
    #[serde(default)]
    pub note: String,
}

/// A typed link from a work item to another record (DISC-11, PLN-09).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// Kind, e.g. `commit`, `pull_request`, `issue`, `test`, `evidence`.
    pub kind: String,
    /// Target reference.
    pub target: String,
}

/// One unit of work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItem {
    /// `WI-0001`, `WI-0002`, ... (at least four digits, zero-padded).
    pub id: String,
    /// One-line title.
    pub title: String,
    /// Where it came from.
    pub origin: Origin,
    /// Work class, if classified.
    #[serde(default)]
    pub work_class: Option<String>,
    /// Current state.
    pub state: WorkState,
    /// Links, unique by (kind, target), in insertion order.
    #[serde(default)]
    pub links: Vec<Link>,
    /// Every transition, oldest first.
    #[serde(default)]
    pub history: Vec<Transition>,
    /// Creation time, unix milliseconds.
    pub created_at_unix_ms: u64,
}

/// Register errors.
#[derive(Debug, Error)]
pub enum WorkError {
    /// No item with that id.
    #[error("no work item `{0}`")]
    NotFound(String),
    /// The transition is not allowed.
    #[error("cannot move {id} from {from:?} to {to:?}")]
    IllegalTransition {
        /// Item id.
        id: String,
        /// Current state.
        from: WorkState,
        /// Requested state.
        to: WorkState,
    },
    /// Title is blank.
    #[error("title is empty")]
    EmptyTitle,
    /// File system error.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The register file is not valid JSON for a register.
    #[error("corrupt register: {0}")]
    Corrupt(String),
}

/// Stored form of the register.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    next: u64,
    items: Vec<WorkItem>,
}

/// The register, persisted as one JSON file.
#[derive(Debug, Clone)]
pub struct WorkRegister {
    path: PathBuf,
    data: Stored,
}

impl WorkRegister {
    /// Load the register at `path`; a missing file is an empty register whose first id is `WI-0001`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, WorkError> {
        let path = path.as_ref().to_path_buf();
        match std::fs::read_to_string(&path) {
            Ok(contents) => {
                let data: Stored = serde_json::from_str(&contents)
                    .map_err(|e| WorkError::Corrupt(e.to_string()))?;
                Ok(Self { path, data })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path,
                data: Stored {
                    next: 1,
                    items: Vec::new(),
                },
            }),
            Err(e) => Err(WorkError::Io(e)),
        }
    }

    /// Add an item in state `Proposed` (no transition recorded) and return its id.
    /// Titles are trimmed; blank is `EmptyTitle`.
    pub fn add(
        &mut self,
        title: &str,
        origin: Origin,
        at_unix_ms: u64,
    ) -> Result<String, WorkError> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(WorkError::EmptyTitle);
        }
        let id = format!("WI-{:04}", self.data.next);
        self.data.next += 1;
        self.data.items.push(WorkItem {
            id: id.clone(),
            title: trimmed.to_string(),
            origin,
            work_class: None,
            state: WorkState::Proposed,
            links: Vec::new(),
            history: Vec::new(),
            created_at_unix_ms: at_unix_ms,
        });
        Ok(id)
    }

    /// Move an item to `to`, recording the transition. Illegal moves change nothing.
    pub fn transition(
        &mut self,
        id: &str,
        to: WorkState,
        actor: Actor,
        at_unix_ms: u64,
        note: &str,
    ) -> Result<(), WorkError> {
        let item = self.find_mut(id)?;
        let from = item.state;
        if !from.can_move_to(to) {
            return Err(WorkError::IllegalTransition {
                id: id.to_string(),
                from,
                to,
            });
        }
        item.state = to;
        item.history.push(Transition {
            from,
            to,
            at_unix_ms,
            actor,
            note: note.to_string(),
        });
        Ok(())
    }

    /// Add a link unless the same (kind, target) is already present.
    pub fn link(&mut self, id: &str, kind: &str, target: &str) -> Result<(), WorkError> {
        let item = self.find_mut(id)?;
        if !item
            .links
            .iter()
            .any(|l| l.kind == kind && l.target == target)
        {
            item.links.push(Link {
                kind: kind.to_string(),
                target: target.to_string(),
            });
        }
        Ok(())
    }

    /// Set the work class.
    pub fn classify(&mut self, id: &str, work_class: &str) -> Result<(), WorkError> {
        let item = self.find_mut(id)?;
        item.work_class = Some(work_class.to_string());
        Ok(())
    }

    /// Find an item.
    pub fn get(&self, id: &str) -> Option<&WorkItem> {
        self.data.items.iter().find(|w| w.id == id)
    }

    /// Items in id order, optionally only those in `state`.
    pub fn list(&self, state: Option<WorkState>) -> Vec<&WorkItem> {
        self.data
            .items
            .iter()
            .filter(|w| state.is_none_or(|s| w.state == s))
            .collect()
    }

    /// Write the register: pretty JSON to `<path>.tmp`, then rename over `path`,
    /// so a crash never leaves a half-written register (NFR-04).
    pub fn save(&self) -> Result<(), WorkError> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut tmp_name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        tmp_name.push(".tmp");
        let tmp_path = self.path.with_file_name(tmp_name);
        let json = serde_json::to_string_pretty(&self.data)
            .map_err(|e| WorkError::Corrupt(e.to_string()))?;
        std::fs::write(&tmp_path, json)?;
        std::fs::rename(&tmp_path, &self.path)?;
        Ok(())
    }

    fn find_mut(&mut self, id: &str) -> Result<&mut WorkItem, WorkError> {
        self.data
            .items
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| WorkError::NotFound(id.to_string()))
    }
}
