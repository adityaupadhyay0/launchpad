//! Intents: what a change is for, in the team's words, kept in the repository.
//!
//! An intent names the area it covers, what a change there must do and must never do, and
//! the tests that hold it. A person confirms it; at that moment the tests are fingerprinted,
//! so if the tests are later changed (by a person or an agent) the intent asks to be
//! confirmed again rather than silently trusting weaker tests.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const INTENT_DIR: &str = ".launchpad/intents";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentStatus {
    Draft,
    Confirmed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    pub id: String,
    pub title: String,
    /// Path prefix the intent covers.
    pub area: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub must: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub never: Vec<String>,
    /// Test files that hold the intent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    pub status: IntentStatus,
    /// Where it came from: a ticket, a request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests_fingerprint: Option<String>,
    /// How a second model, shown only the must and never lines, read the intent back. When it
    /// differs from what the owner meant, the intent is not yet clear enough.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restatement: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum IntentError {
    #[error("cannot read {0}: {1}")]
    Read(String, String),
    #[error("cannot write {0}: {1}")]
    Write(String, String),
    #[error("no intent {0}")]
    Unknown(String),
    #[error("an intent needs {0}")]
    Missing(&'static str),
    #[error("test file not found: {0}")]
    TestNotFound(String),
}

fn dir(root: &Path) -> PathBuf {
    root.join(INTENT_DIR)
}

fn file(root: &Path, id: &str) -> PathBuf {
    dir(root).join(format!("{id}.toml"))
}

pub fn list(root: &Path) -> Result<Vec<Intent>, IntentError> {
    let Ok(entries) = std::fs::read_dir(dir(root)) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "toml") {
            let text = std::fs::read_to_string(&p)
                .map_err(|err| IntentError::Read(p.display().to_string(), err.to_string()))?;
            let i: Intent = toml::from_str(&text)
                .map_err(|err| IntentError::Read(p.display().to_string(), err.to_string()))?;
            out.push(i);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

pub fn get(root: &Path, id: &str) -> Result<Intent, IntentError> {
    list(root)?
        .into_iter()
        .find(|i| i.id == id)
        .ok_or_else(|| IntentError::Unknown(id.to_string()))
}

pub fn save(root: &Path, i: &Intent) -> Result<(), IntentError> {
    std::fs::create_dir_all(dir(root))
        .map_err(|e| IntentError::Write(INTENT_DIR.to_string(), e.to_string()))?;
    let body =
        toml::to_string_pretty(i).map_err(|e| IntentError::Write(i.id.clone(), e.to_string()))?;
    let p = file(root, &i.id);
    std::fs::write(&p, body).map_err(|e| IntentError::Write(p.display().to_string(), e.to_string()))
}

fn next_id(root: &Path) -> Result<String, IntentError> {
    let max = list(root)?
        .iter()
        .filter_map(|i| i.id.strip_prefix("IN-").and_then(|n| n.parse::<u32>().ok()))
        .max()
        .unwrap_or(0);
    Ok(format!("IN-{:04}", max + 1))
}

/// Draft a new intent. Nothing is enforced until a person confirms it.
pub fn create(
    root: &Path,
    title: &str,
    area: &str,
    must: Vec<String>,
    never: Vec<String>,
    tests: Vec<String>,
    source: Option<String>,
) -> Result<Intent, IntentError> {
    if title.trim().is_empty() {
        return Err(IntentError::Missing("a title"));
    }
    if area.trim().is_empty() {
        return Err(IntentError::Missing("an area"));
    }
    if must.is_empty() && never.is_empty() {
        return Err(IntentError::Missing("at least one --must or --never"));
    }
    let owner = crate::owner_of(area, &crate::declared_teams(root));
    let i = Intent {
        id: next_id(root)?,
        title: title.trim().to_string(),
        area: area.trim_end_matches('/').to_string(),
        owner,
        must,
        never,
        tests,
        status: IntentStatus::Draft,
        source,
        confirmed_by: None,
        confirmed_at_unix_ms: None,
        tests_fingerprint: None,
        restatement: None,
    };
    save(root, &i)?;
    Ok(i)
}

/// The draft a model made from a ticket, before anyone confirms it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TicketDraft {
    pub title: String,
    #[serde(default)]
    pub must: Vec<String>,
    #[serde(default)]
    pub never: Vec<String>,
}

pub fn draft_prompt(ticket: &str, area: &str) -> String {
    format!(
        "Turn this ticket into an intent for changes under `{area}`. Do not run commands or read files. \
An intent says what a change there must do and must never do, in short plain sentences a reviewer can check \
against a diff or a test. Write only what the ticket supports; leave out implementation choices. \
Answer with JSON only: {{\"title\": \"<one line>\", \"must\": [\"...\"], \"never\": [\"...\"]}}.\n\nTICKET\n{ticket}"
    )
}

pub fn restate_prompt(i: &Intent) -> String {
    let mut s = String::from(
        "Another engineer wrote these rules for changes to one area of a codebase. Without guessing the \
reason, say in two or three plain sentences what a change there would have to do and avoid. \
Answer with the sentences only.\n\n",
    );
    for m in &i.must {
        s.push_str(&format!("MUST: {m}\n"));
    }
    for n in &i.never {
        s.push_str(&format!("NEVER: {n}\n"));
    }
    s
}

pub fn parse_draft(text: &str) -> Result<TicketDraft, IntentError> {
    let (Some(a), Some(b)) = (text.find('{'), text.rfind('}')) else {
        return Err(IntentError::Missing("a JSON draft from the model"));
    };
    let d: TicketDraft = serde_json::from_str(&text[a..=b])
        .map_err(|_| IntentError::Missing("a readable draft from the model"))?;
    if d.must.is_empty() && d.never.is_empty() {
        return Err(IntentError::Missing(
            "at least one must or never in the model's draft",
        ));
    }
    Ok(d)
}

/// Draft an intent from a ticket: one model drafts, a different model restates the draft
/// without seeing the ticket, and both stay on the draft for the owner to compare.
/// `ask(model_role, prompt)` makes the call: role is "draft" or "restate".
pub fn from_ticket(
    root: &Path,
    ticket: &str,
    source: &str,
    area: &str,
    tests: Vec<String>,
    mut ask: impl FnMut(&str, &str) -> Result<String, String>,
) -> Result<Intent, String> {
    let draft =
        parse_draft(&ask("draft", &draft_prompt(ticket, area))?).map_err(|e| e.to_string())?;
    let mut i = create(
        root,
        &draft.title,
        area,
        draft.must,
        draft.never,
        tests,
        Some(source.to_string()),
    )
    .map_err(|e| e.to_string())?;
    let restated = ask("restate", &restate_prompt(&i))?;
    i.restatement = Some(restated.trim().to_string());
    save(root, &i).map_err(|e| e.to_string())?;
    Ok(i)
}

/// The intent read back in plain words, for the owner to check it says what they meant.
pub fn readback(i: &Intent) -> String {
    let mut s = format!("In {}, {}", i.area, lower_first(&i.title));
    if !i.must.is_empty() {
        s.push_str(&format!(". A change here must: {}", i.must.join("; ")));
    }
    if !i.never.is_empty() {
        s.push_str(&format!(". It must never: {}", i.never.join("; ")));
    }
    if i.tests.is_empty() {
        s.push_str(". No test holds this yet.");
    } else {
        s.push_str(&format!(". Held by: {}.", i.tests.join(", ")));
    }
    s
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// A fingerprint of the intent's test files as they are now.
pub fn tests_fingerprint(root: &Path, tests: &[String]) -> Result<String, IntentError> {
    let mut h = Sha256::new();
    for t in tests {
        let bytes =
            std::fs::read(root.join(t)).map_err(|_| IntentError::TestNotFound(t.clone()))?;
        // Line endings do not change what a test checks.
        let text: Vec<u8> = bytes.into_iter().filter(|b| *b != b'\r').collect();
        h.update(t.as_bytes());
        h.update([0]);
        h.update(&text);
        h.update([0]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Confirm an intent as `by`: its tests are fingerprinted now.
pub fn confirm(root: &Path, id: &str, by: &str) -> Result<Intent, IntentError> {
    let mut i = get(root, id)?;
    i.tests_fingerprint = Some(tests_fingerprint(root, &i.tests)?);
    i.status = IntentStatus::Confirmed;
    i.confirmed_by = Some(by.to_string());
    i.confirmed_at_unix_ms = Some(crate::record::now_ms());
    save(root, &i)?;
    Ok(i)
}

/// Something about an intent that needs a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentIssue {
    pub id: String,
    pub kind: IssueKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    /// Still a draft: nobody has confirmed it.
    Unconfirmed,
    /// No test holds it.
    NoTests,
    /// A test file it relies on is gone.
    TestMissing,
    /// Its tests changed after it was confirmed: confirm again.
    TestsChanged,
}

pub fn check(root: &Path) -> Result<Vec<IntentIssue>, IntentError> {
    let mut out = Vec::new();
    for i in list(root)? {
        let issue = |kind, detail: String| IntentIssue {
            id: i.id.clone(),
            kind,
            detail,
        };
        if i.status == IntentStatus::Draft {
            out.push(issue(
                IssueKind::Unconfirmed,
                format!("{} is a draft", i.title),
            ));
            continue;
        }
        if i.tests.is_empty() {
            out.push(issue(
                IssueKind::NoTests,
                format!("no test holds \"{}\"", i.title),
            ));
            continue;
        }
        match tests_fingerprint(root, &i.tests) {
            Err(IntentError::TestNotFound(t)) => {
                out.push(issue(IssueKind::TestMissing, format!("{t} is gone")));
            }
            Err(e) => return Err(e),
            Ok(fp) if Some(&fp) != i.tests_fingerprint.as_ref() => out.push(issue(
                IssueKind::TestsChanged,
                format!(
                    "its tests changed after {} confirmed it: confirm again with `launchpad intent confirm {}`",
                    i.confirmed_by.as_deref().unwrap_or("someone"),
                    i.id
                ),
            )),
            Ok(_) => {}
        }
    }
    Ok(out)
}

/// Confirmed intents covering `path`.
pub fn covering<'a>(intents: &'a [Intent], path: &str) -> Vec<&'a Intent> {
    intents
        .iter()
        .filter(|i| {
            i.status == IntentStatus::Confirmed
                && (path == i.area || path.starts_with(&format!("{}/", i.area)) || i.area == ".")
        })
        .collect()
}
