//! Learning from what reviewers keep saying. Past review comments are read (from GitHub
//! through the `gh` CLI, or from an exported JSON file), repeated corrections are found, and
//! any one of them can become a rule in one step. Corrections are found by how reviewers
//! phrase them ("use `a` instead of `b`", "avoid `b`", "please don't `b`"), so nothing is
//! guessed by a model.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

/// One review comment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub body: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
}

/// A correction reviewers made more than once.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    /// What reviewers asked people to stop writing.
    pub avoid: String,
    /// What they asked for instead, when they said.
    pub prefer: Option<String>,
    pub count: usize,
    /// How many different reviewers said it.
    pub reviewers: usize,
    /// The convention it matches, when there is one.
    pub matches_convention: Option<String>,
    pub examples: Vec<Comment>,
}

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("cannot read {0}: {1}")]
    Read(String, String),
    #[error("cannot parse review comments: {0}")]
    Parse(String),
    #[error("{0}")]
    Gh(String),
}

/// Read comments from a JSON file: an array of objects with `body` and optionally `path`,
/// `html_url`/`url` and `user.login`/`author` (GitHub's export works as it is).
pub fn from_file(path: &Path) -> Result<Vec<Comment>, ReviewError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| ReviewError::Read(path.display().to_string(), e.to_string()))?;
    parse(&text)
}

pub fn parse(text: &str) -> Result<Vec<Comment>, ReviewError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| ReviewError::Parse(e.to_string()))?;
    // `gh api --paginate` prints one array per page; accept one array or many.
    let items: Vec<serde_json::Value> = match value {
        serde_json::Value::Array(a) => a,
        _ => return Err(ReviewError::Parse("expected a JSON array".into())),
    };
    Ok(items.into_iter().filter_map(comment_of).collect())
}

fn comment_of(v: serde_json::Value) -> Option<Comment> {
    let body = v.get("body")?.as_str()?.to_string();
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    Some(Comment {
        body,
        path: s("path"),
        url: s("html_url").or_else(|| s("url")),
        author: v
            .get("user")
            .and_then(|u| u.get("login"))
            .and_then(|x| x.as_str())
            .map(str::to_string)
            .or_else(|| s("author")),
    })
}

/// Read review comments for the repository's GitHub remote through the `gh` CLI.
pub fn from_github(root: &Path, limit_pages: usize) -> Result<Vec<Comment>, ReviewError> {
    let remote = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["remote", "get-url", "origin"])
        .output()
        .map_err(|e| ReviewError::Gh(e.to_string()))?;
    let url = String::from_utf8_lossy(&remote.stdout).trim().to_string();
    let slug = github_slug(&url)
        .ok_or_else(|| ReviewError::Gh(format!("origin is not a GitHub repository: {url}")))?;
    let mut all = Vec::new();
    for page in 1..=limit_pages.max(1) {
        let out = Command::new("gh")
            .args([
                "api",
                &format!("repos/{slug}/pulls/comments?per_page=100&page={page}&sort=created&direction=desc"),
            ])
            .output()
            .map_err(|e| ReviewError::Gh(format!("gh is not available: {e}")))?;
        if !out.status.success() {
            return Err(ReviewError::Gh(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        let batch = parse(&String::from_utf8_lossy(&out.stdout))?;
        let done = batch.len() < 100;
        all.extend(batch);
        if done {
            break;
        }
    }
    Ok(all)
}

/// `owner/repo` from a GitHub remote URL.
pub fn github_slug(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let slug = rest.trim_end_matches('/').trim_end_matches(".git");
    (slug.split('/').count() == 2).then(|| slug.to_string())
}

/// The `code` spans in a comment, in order.
fn code_spans(body: &str) -> Vec<String> {
    body.split('`')
        .enumerate()
        .filter(|(i, s)| i % 2 == 1 && !s.trim().is_empty() && s.len() <= 60 && !s.contains('\n'))
        .map(|(_, s)| s.trim().to_string())
        .collect()
}

/// What a comment asks to avoid and prefer, if it is phrased as a correction.
pub fn correction_in(body: &str) -> Option<(String, Option<String>)> {
    let lower = body.to_lowercase();
    let spans = code_spans(body);
    if spans.is_empty() {
        return None;
    }
    let pos = |needle: &str| lower.find(needle);
    let span_after = |at: usize| {
        let mut seen = 0;
        for (i, part) in body.split('`').enumerate() {
            if i % 2 == 1 && seen >= at {
                return Some(part.trim().to_string());
            }
            seen += part.len() + 1;
        }
        None
    };
    // "use `a` instead of `b`", "prefer `a` over `b`", "`a` rather than `b`"
    for (joiner, preferred_first) in [
        (" instead of ", true),
        (" over ", true),
        (" rather than ", true),
        (" not ", true),
    ] {
        if let Some(j) = pos(joiner)
            && spans.len() >= 2
        {
            let after = span_after(j);
            let before: Vec<&String> = spans
                .iter()
                .filter(|s| body.find(s.as_str()).is_some_and(|p| p < j))
                .collect();
            if let (Some(a), Some(b)) = (before.last(), after) {
                return Some(if preferred_first {
                    (b, Some((*a).clone()))
                } else {
                    ((*a).clone(), Some(b))
                });
            }
        }
    }
    // "don't use `b`", "avoid `b`", "no `b`", "remove `b`"
    for cue in [
        "don't use",
        "do not use",
        "avoid",
        "please don't",
        "please do not",
        "no need for",
        "remove",
        "shouldn't use",
        "should not use",
        "never use",
        "never call",
        "never add",
        "don't use",
        "do not use",
        "don't call",
        "do not call",
    ] {
        if let Some(j) = pos(cue)
            && let Some(b) = span_after(j)
        {
            return Some((b, None));
        }
    }
    None
}

/// Conventions a correction is about, by the code it names.
fn convention_for(avoid: &str) -> Option<String> {
    let a = avoid.to_lowercase();
    let id = if a.contains("unwrap") || a.contains("expect") {
        "rust.panics"
    } else if a.contains("println")
        || a.contains("eprintln")
        || a.contains("dbg!")
        || a.starts_with("log::")
    {
        "rust.logging"
    } else if a.contains("anyhow") || a.contains("box<dyn") {
        "rust.fallible"
    } else if a.contains("mod.rs") {
        "rust.module-files"
    } else if a.contains("format!") {
        "rust.format-args"
    } else {
        return None;
    };
    Some(id.to_string())
}

/// Corrections made at least `min` times, most frequent first.
/// A comment with the correction found in it: (comment, preferred, avoided).
type Grouped<'a> = (&'a Comment, Option<String>, String);

pub fn repeated(comments: &[Comment], min: usize) -> Vec<Correction> {
    let mut groups: BTreeMap<String, Vec<Grouped<'_>>> = BTreeMap::new();
    for c in comments {
        if let Some((avoid, prefer)) = correction_in(&c.body) {
            groups
                .entry(avoid.to_lowercase())
                .or_default()
                .push((c, prefer, avoid));
        }
    }
    let mut out: Vec<Correction> = groups
        .into_values()
        .filter(|g| g.len() >= min)
        .map(|g| {
            let mut prefs: BTreeMap<String, usize> = BTreeMap::new();
            for (_, p, _) in &g {
                if let Some(p) = p {
                    *prefs.entry(p.clone()).or_default() += 1;
                }
            }
            let prefer = prefs.into_iter().max_by_key(|(_, n)| *n).map(|(p, _)| p);
            let reviewers = g
                .iter()
                .filter_map(|(c, _, _)| c.author.clone())
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            let avoid = g[0].2.clone();
            Correction {
                matches_convention: convention_for(&avoid),
                avoid,
                prefer,
                count: g.len(),
                reviewers,
                examples: g.iter().take(3).map(|(c, _, _)| (*c).clone()).collect(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then(a.avoid.cmp(&b.avoid)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrections_are_read_from_how_reviewers_phrase_them() {
        assert_eq!(
            correction_in("Please use `tracing::warn!` instead of `println!` here."),
            Some(("println!".into(), Some("tracing::warn!".into())))
        );
        assert_eq!(
            correction_in("prefer `?` over `.unwrap()`"),
            Some((".unwrap()".into(), Some("?".into())))
        );
        assert_eq!(
            correction_in("Let's avoid `Box<dyn Error>` in library code"),
            Some(("Box<dyn Error>".into(), None))
        );
        assert_eq!(correction_in("Looks good to me"), None);
        assert_eq!(correction_in("What does `foo` do?"), None);
    }

    #[test]
    fn repeated_corrections_are_grouped_and_ranked() {
        let c = |b: &str, who: &str| Comment {
            body: b.into(),
            path: Some("src/a.rs".into()),
            url: None,
            author: Some(who.into()),
        };
        let comments = vec![
            c("use `log::warn!` instead of `println!`", "ana"),
            c("Please don't use `println!` in the library", "ben"),
            c("again: `log::warn!` rather than `println!`", "ana"),
            c("avoid `clone()` here", "ben"),
            c("nice", "ana"),
        ];
        let r = repeated(&comments, 2);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].avoid, "println!");
        assert_eq!(r[0].prefer.as_deref(), Some("log::warn!"));
        assert_eq!(r[0].count, 3);
        assert_eq!(r[0].reviewers, 2);
        assert_eq!(r[0].matches_convention.as_deref(), Some("rust.logging"));
    }

    #[test]
    fn github_slugs_come_from_remotes() {
        assert_eq!(
            github_slug("https://github.com/tokio-rs/tokio.git").as_deref(),
            Some("tokio-rs/tokio")
        );
        assert_eq!(
            github_slug("git@github.com:a/b.git").as_deref(),
            Some("a/b")
        );
        assert_eq!(github_slug("https://gitlab.com/a/b"), None);
    }
}
