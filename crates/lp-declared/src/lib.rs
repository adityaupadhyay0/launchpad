//! Declared process versus observed process (DISC-10).
//!
//! Launchpad reads what a repository says about how work should happen
//! (contribution guides, pull-request templates, CODEOWNERS) and compares it with
//! what the history shows. A divergence is first treated as a gap in the declared
//! process, never as anyone's failure.

use lp_history::{Commit, WorkKind, classify, is_conventional};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::Path;
use thiserror::Error;

/// Adherence at or above this is `Followed`.
pub const FOLLOWED_AT: f64 = 0.8;
/// Adherence at or above this (and below `FOLLOWED_AT`) is `Partial`; below is `Diverges`.
pub const PARTIAL_AT: f64 = 0.3;

/// Documents searched for declared rules, in priority order.
pub const SOURCES: &[&str] = &[
    "CONTRIBUTING.md",
    ".github/CONTRIBUTING.md",
    "docs/CONTRIBUTING.md",
    ".github/pull_request_template.md",
    ".github/PULL_REQUEST_TEMPLATE.md",
    "docs/pull_request_template.md",
];

/// CODEOWNERS locations, in priority order.
pub const CODEOWNERS: &[&str] = &[".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];

/// A rule a repository may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// Commit messages follow Conventional Commits.
    ConventionalCommits,
    /// Changes update a changelog.
    ChangelogRequired,
    /// Fixes and features come with tests.
    TestsRequired,
    /// Commits carry a Signed-off-by line (DCO).
    SignedOffBy,
    /// Changes reference an issue.
    IssueLinkRequired,
    /// Code owners review changes to their paths.
    CodeOwnersReview,
}

/// All rules in declaration order.
pub const ALL_RULES: [Rule; 6] = [
    Rule::ConventionalCommits,
    Rule::ChangelogRequired,
    Rule::TestsRequired,
    Rule::SignedOffBy,
    Rule::IssueLinkRequired,
    Rule::CodeOwnersReview,
];

/// Where a rule was declared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declaration {
    /// The rule.
    pub rule: Rule,
    /// Source file relative to the root, `/` separators.
    pub source: String,
    /// The matching line, trimmed, at most 200 characters (cut at a char boundary).
    /// For CodeOwnersReview: the string `CODEOWNERS file present`.
    pub evidence: String,
}

/// Comparison outcome for one rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Declared, adherence ≥ `FOLLOWED_AT`.
    Followed,
    /// Declared, `PARTIAL_AT` ≤ adherence < `FOLLOWED_AT`.
    Partial,
    /// Declared, adherence < `PARTIAL_AT`.
    Diverges,
    /// Not declared, but adherence ≥ `FOLLOWED_AT`: a hidden convention.
    UndeclaredPractice,
    /// Not declared and not practised.
    NotDeclared,
    /// Cannot be measured from commit history (or the sample is empty).
    Unmeasured,
}

/// The comparison for one rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// The rule.
    pub rule: Rule,
    /// The declaration, if any.
    pub declared: Option<Declaration>,
    /// Share of the sample that follows the rule, 0..=1; `None` when unmeasured.
    pub adherence: Option<f64>,
    /// Number of commits in the sample.
    pub sample: usize,
    /// The outcome.
    pub status: Status,
}

/// Errors.
#[derive(Debug, Error)]
pub enum DeclaredError {
    /// File system error.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Find declarations. For each rule, the first match wins, scanning [`SOURCES`] in order
/// and lines in order; matching is case-insensitive on each line:
/// - ConventionalCommits: the line contains `conventional commit`.
/// - ChangelogRequired: the line contains `changelog`.
/// - TestsRequired: the line contains `test` and one of `must`, `should`, `required`,
///   `include`, `add`.
/// - SignedOffBy: the line contains `signed-off-by` or the word `dco`.
/// - IssueLinkRequired: the line contains `fixes #` or `closes #`, or contains both `link`
///   and `issue`.
/// - CodeOwnersReview: declared when any [`CODEOWNERS`] file exists (source = that path).
///
/// Missing files are skipped. Result is ordered by rule.
pub fn find_declarations(root: &Path) -> Result<Vec<Declaration>, DeclaredError> {
    let mut found: [Option<Declaration>; 6] = std::array::from_fn(|_| None);

    for &source in SOURCES {
        let path = root.join(source);
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(DeclaredError::Io(e)),
        };

        for line in content.lines() {
            let lower = line.to_ascii_lowercase();
            for (idx, &rule) in ALL_RULES.iter().enumerate() {
                if found[idx].is_some() || rule == Rule::CodeOwnersReview {
                    continue;
                }
                if line_matches(rule, &lower) {
                    found[idx] = Some(Declaration {
                        rule,
                        source: source.to_string(),
                        evidence: truncate_evidence(line),
                    });
                }
            }
        }
    }

    for &source in CODEOWNERS {
        if root.join(source).is_file() {
            found[5] = Some(Declaration {
                rule: Rule::CodeOwnersReview,
                source: source.to_string(),
                evidence: "CODEOWNERS file present".to_string(),
            });
            break;
        }
    }

    Ok(found.into_iter().flatten().collect())
}

fn truncate_evidence(line: &str) -> String {
    line.trim().chars().take(200).collect()
}

fn line_matches(rule: Rule, lower: &str) -> bool {
    match rule {
        Rule::ConventionalCommits => lower.contains("conventional commit"),
        Rule::ChangelogRequired => lower.contains("changelog"),
        Rule::TestsRequired => {
            lower.contains("test")
                && ["must", "should", "required", "include", "add"]
                    .iter()
                    .any(|kw| lower.contains(kw))
        }
        Rule::SignedOffBy => {
            lower.contains("signed-off-by")
                || lower
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w == "dco")
        }
        Rule::IssueLinkRequired => {
            lower.contains("fixes #")
                || lower.contains("closes #")
                || (lower.contains("link") && lower.contains("issue"))
        }
        Rule::CodeOwnersReview => false,
    }
}

/// Compare declarations with history. One finding per rule, in [`ALL_RULES`] order.
///
/// Samples and adherence:
/// - ConventionalCommits: all commits; share where `lp_history::is_conventional(subject)`.
/// - ChangelogRequired: all commits; share touching a file whose name (last path segment)
///   starts with `changelog`, case-insensitive.
/// - TestsRequired: commits classified Fix or Feature; share touching a path for which
///   `lp_repo::is_test_path` holds.
/// - IssueLinkRequired: all commits; share whose subject contains `#` followed by a digit.
/// - SignedOffBy, CodeOwnersReview: always `Unmeasured` (needs commit bodies or review data),
///   with `adherence: None` and `sample: 0`.
///
/// Status: sample 0 → Unmeasured with `adherence: None`. Declared → Followed / Partial / Diverges by thresholds.
/// Not declared → UndeclaredPractice if adherence ≥ `FOLLOWED_AT`, else NotDeclared.
pub fn compare(declarations: &[Declaration], commits: &[Commit]) -> Vec<Finding> {
    ALL_RULES
        .iter()
        .map(|&rule| {
            let declared = declarations.iter().find(|d| d.rule == rule).cloned();
            let (matching, sample) = match rule {
                Rule::ConventionalCommits => (
                    commits
                        .iter()
                        .filter(|c| is_conventional(&c.subject))
                        .count(),
                    commits.len(),
                ),
                Rule::ChangelogRequired => (
                    commits
                        .iter()
                        .filter(|c| {
                            c.files.iter().any(|f| {
                                let name = f.path.rsplit(['/', '\\']).next().unwrap_or(&f.path);
                                name.to_ascii_lowercase().starts_with("changelog")
                            })
                        })
                        .count(),
                    commits.len(),
                ),
                Rule::TestsRequired => {
                    let relevant: Vec<&Commit> = commits
                        .iter()
                        .filter(|c| {
                            matches!(classify(&c.subject), WorkKind::Fix | WorkKind::Feature)
                        })
                        .collect();
                    let with_tests = relevant
                        .iter()
                        .filter(|c| c.files.iter().any(|f| lp_repo::is_test_path(&f.path)))
                        .count();
                    (with_tests, relevant.len())
                }
                Rule::IssueLinkRequired => (
                    commits.iter().filter(|c| has_issue_ref(&c.subject)).count(),
                    commits.len(),
                ),
                Rule::SignedOffBy | Rule::CodeOwnersReview => (0, 0),
            };

            let (adherence, status) = if sample == 0 {
                (None, Status::Unmeasured)
            } else {
                let ratio = matching as f64 / sample as f64;
                let status = if declared.is_some() {
                    if ratio >= FOLLOWED_AT {
                        Status::Followed
                    } else if ratio >= PARTIAL_AT {
                        Status::Partial
                    } else {
                        Status::Diverges
                    }
                } else if ratio >= FOLLOWED_AT {
                    Status::UndeclaredPractice
                } else {
                    Status::NotDeclared
                };
                (Some(ratio), status)
            };

            Finding {
                rule,
                declared,
                adherence,
                sample,
                status,
            }
        })
        .collect()
}

fn has_issue_ref(subject: &str) -> bool {
    let bytes = subject.as_bytes();
    bytes
        .windows(2)
        .any(|w| w[0] == b'#' && w[1].is_ascii_digit())
}
