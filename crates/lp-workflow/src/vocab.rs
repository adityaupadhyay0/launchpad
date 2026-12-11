//! An organisation's own vocabulary (LANG-03): its words for Launchpad's terms, its work
//! classes (and the workflow each uses), its decision classes and role names. Read from
//! `.launchpad/vocabulary.toml`, or the `[vocabulary]` table of `.launchpad/profile.toml`, or
//! the organisation library's `vocabulary.toml`. Reports and packets speak these words.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One of the organisation's work classes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkClass {
    /// The class name, in the organisation's words (`hotfix`, `regulatory change`).
    pub name: String,
    /// Title words or prefixes that mark it (`hotfix`, `SEV1`, `REG-`).
    #[serde(default)]
    pub words: Vec<String>,
    /// The workflow its work uses.
    #[serde(default)]
    pub workflow: Option<String>,
}

/// One of the organisation's decision classes, by its own name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionTerm {
    /// Decision class id (as in the profile).
    pub id: String,
    /// What the organisation calls it.
    pub name: String,
}

/// The vocabulary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vocabulary {
    /// Launchpad's word → the organisation's word (`"work item" = "ticket"`).
    #[serde(default)]
    pub terms: BTreeMap<String, String>,
    /// Work classes.
    #[serde(default, rename = "work_class")]
    pub work_classes: Vec<WorkClass>,
    /// Decision class names.
    #[serde(default, rename = "decision_class")]
    pub decision_classes: Vec<DecisionTerm>,
    /// Role names (`approver = "code owner"`).
    #[serde(default)]
    pub roles: BTreeMap<String, String>,
}

impl Vocabulary {
    /// Load the vocabulary for `repo`, or an empty one.
    pub fn load(repo: &Path) -> Result<Self, String> {
        let lp = repo.join(".launchpad");
        if let Ok(t) = std::fs::read_to_string(lp.join("vocabulary.toml")) {
            return toml::from_str(&t).map_err(|e| format!("vocabulary.toml: {e}"));
        }
        if let Ok(t) = std::fs::read_to_string(lp.join("profile.toml")) {
            let v: toml::Value = toml::from_str(&t).map_err(|e| format!("profile.toml: {e}"))?;
            if let Some(vocab) = v.get("vocabulary") {
                return vocab
                    .clone()
                    .try_into()
                    .map_err(|e| format!("profile.toml [vocabulary]: {e}"));
            }
        }
        if let Some(org) = crate::library_for(repo).org
            && let Ok(t) = std::fs::read_to_string(org.join("vocabulary.toml"))
        {
            return toml::from_str(&t).map_err(|e| format!("library vocabulary.toml: {e}"));
        }
        Ok(Self::default())
    }

    /// True when nothing is defined.
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
            && self.work_classes.is_empty()
            && self.decision_classes.is_empty()
            && self.roles.is_empty()
    }

    /// The organisation's work class for a title, if one of its words marks it.
    pub fn classify(&self, title: &str) -> Option<&WorkClass> {
        let lower = title.to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !(c.is_alphanumeric() || c == '-'))
            .filter(|w| !w.is_empty())
            .collect();
        self.work_classes.iter().find(|c| {
            c.words.iter().any(|w| {
                let w = w.to_lowercase();
                if w.ends_with('-') || w.ends_with(':') {
                    lower.starts_with(&w) || words.iter().any(|x| x.starts_with(&w))
                } else {
                    words.contains(&w.as_str()) || lower.starts_with(&format!("{w}:"))
                }
            })
        })
    }

    /// The organisation's name for a role or decision class, or the id itself.
    pub fn name_of(&self, id: &str) -> String {
        self.roles
            .get(id)
            .cloned()
            .or_else(|| {
                self.decision_classes
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.name.clone())
            })
            .unwrap_or_else(|| id.to_string())
    }

    /// Text in the organisation's words: each term replaced as a whole word, lower case and
    /// capitalised forms alike (longest terms first, so `work item` wins over `item`).
    pub fn render(&self, text: &str) -> String {
        if self.terms.is_empty() && self.roles.is_empty() {
            return text.to_string();
        }
        let mut pairs: Vec<(String, String)> = self
            .terms
            .iter()
            .chain(self.roles.iter())
            .map(|(a, b)| (a.clone(), b.clone()))
            .collect();
        pairs.sort_by_key(|(a, _)| std::cmp::Reverse(a.len()));
        let mut out = text.to_string();
        for (from, to) in pairs {
            for (f, t) in [
                (from.to_lowercase(), to.clone()),
                (capitalise(&from), capitalise(&to)),
            ] {
                out = replace_word(&out, &f, &t);
            }
        }
        out
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn replace_word(text: &str, from: &str, to: &str) -> String {
    if from.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(from) {
        let before = rest[..i].chars().next_back();
        let after = rest[i + from.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
        out.push_str(&rest[..i]);
        if boundary(before) && boundary(after) {
            out.push_str(to);
        } else {
            out.push_str(from);
        }
        rest = &rest[i + from.len()..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> Vocabulary {
        toml::from_str(
            r#"
            [terms]
            "work item" = "ticket"
            workflow = "playbook"
            [roles]
            approver = "code owner"
            [[work_class]]
            name = "hotfix"
            words = ["hotfix", "sev1", "HF-"]
            workflow = "incident"
            [[decision_class]]
            id = "merge.bugfix"
            name = "bug merge"
            "#,
        )
        .unwrap_or_default()
    }

    #[test]
    fn reports_speak_the_organisations_words() {
        let v = vocab();
        assert_eq!(
            v.render("Work item WI-1 ran the tdd workflow; the approver must approve. workflows"),
            "Ticket WI-1 ran the tdd playbook; the code owner must approve. workflows"
        );
        assert_eq!(v.name_of("merge.bugfix"), "bug merge");
        assert_eq!(v.name_of("approver"), "code owner");
    }

    #[test]
    fn the_organisations_work_classes_choose_workflows() {
        let v = vocab();
        let c = v.classify("SEV1: checkout fails").map(|c| c.name.as_str());
        assert_eq!(c, Some("hotfix"));
        assert_eq!(
            v.classify("HF-102 restore login")
                .and_then(|c| c.workflow.as_deref()),
            Some("incident")
        );
        assert!(v.classify("add a button").is_none());
        assert!(Vocabulary::default().is_empty());
    }
}
