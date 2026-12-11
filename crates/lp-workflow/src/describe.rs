//! Plain-language views of a workflow at four levels of detail, and plain-language diffs.
//!
//! Overview first, details on demand: `Sentence` (one line), `Steps` (each stage's promise),
//! `Details` (every field), `Source` (TOML). The terminal and the studio both use these, so a
//! workflow reads the same everywhere.

use crate::{Harness, Stage, StageCheck, StageScope, Workflow};
use serde::Serialize;

/// How much to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Level {
    /// One sentence.
    Sentence,
    /// One line per stage: what it promises.
    Steps,
    /// Every field.
    Details,
    /// The TOML source.
    Source,
}

impl Level {
    /// Parse `sentence|steps|details|source` (or 0..3).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "0" | "sentence" | "summary" => Some(Self::Sentence),
            "1" | "steps" | "outline" => Some(Self::Steps),
            "2" | "details" | "detail" | "full" => Some(Self::Details),
            "3" | "source" | "toml" => Some(Self::Source),
            _ => None,
        }
    }
}

fn harness_words(h: Harness) -> &'static str {
    match h {
        Harness::Light => "lightly verified",
        Harness::Standard => "verified",
        Harness::Strict => "strictly verified",
    }
}

/// What a stage lets change, in a few words.
pub fn scope_words(s: StageScope) -> &'static str {
    match s {
        StageScope::Tests => "only tests may change",
        StageScope::Code => "code only, tests untouched",
        StageScope::Any => "any file may change",
    }
}

/// What must be true when a stage ends, in a few words.
pub fn check_words(st: &Stage) -> String {
    match st.check {
        StageCheck::TestsFail => "the new tests must fail".into(),
        StageCheck::TestsPass => "all tests must pass".into(),
        StageCheck::None => "no automatic check".into(),
        StageCheck::Command => format!(
            "`{}` must succeed",
            st.command.as_deref().unwrap_or("command")
        ),
        StageCheck::Approval => format!(
            "a person ({}) must approve",
            st.role.as_deref().unwrap_or("approver")
        ),
    }
}

/// A stage's size budget in a few words, if it has one.
pub fn budget_words(st: &Stage) -> Option<String> {
    match (st.max_changed_lines, st.max_changed_files) {
        (Some(l), Some(f)) => Some(format!("at most {l} lines in {f} files")),
        (Some(l), None) => Some(format!("at most {l} lines")),
        (None, Some(f)) => Some(format!("at most {f} files")),
        (None, None) => None,
    }
}

/// One line: the stage's promise.
pub fn stage_promise(st: &Stage) -> String {
    let mut parts = vec![scope_words(st.scope).to_string(), check_words(st)];
    if let Some(b) = budget_words(st) {
        parts.push(b);
    }
    parts.join(" · ")
}

/// The workflow as one sentence.
pub fn sentence(w: &Workflow) -> String {
    if w.stages.is_empty() {
        return format!("{}: no stages yet.", w.title);
    }
    let steps: Vec<String> = w
        .stages
        .iter()
        .map(|s| match s.check {
            StageCheck::TestsFail => format!("{} (tests that fail first)", s.id),
            StageCheck::TestsPass => format!("{} (until tests pass)", s.id),
            StageCheck::Approval => format!("{} (a person approves)", s.id),
            StageCheck::Command => format!("{} (a command must succeed)", s.id),
            StageCheck::None => s.id.clone(),
        })
        .collect();
    let smallest = w.stages.iter().filter_map(|s| s.max_changed_lines).min();
    format!(
        "{}: {}; {}{}.",
        w.title,
        steps.join(", then "),
        harness_words(w.harness),
        smallest
            .map(|l| format!(", changes kept under {l} lines"))
            .unwrap_or_default()
    )
}

/// Render at a level, as plain text lines (no colour; callers style them).
pub fn describe(w: &Workflow, level: Level) -> String {
    match level {
        Level::Sentence => sentence(w),
        Level::Steps => {
            let mut out = format!("{}\n", sentence(w));
            for (i, s) in w.stages.iter().enumerate() {
                out.push_str(&format!("  {}. {:<16} {}\n", i + 1, s.id, stage_promise(s)));
            }
            out
        }
        Level::Details => {
            let mut out = format!(
                "{} ({} {})\nprinciple: {}\nharness: {}\n",
                w.title,
                w.name,
                w.version,
                w.principle,
                harness_words(w.harness)
            );
            if let Some(src) = &w.source {
                out.push_str(&format!("source: {src}\n"));
            }
            for (i, s) in w.stages.iter().enumerate() {
                out.push_str(&format!(
                    "\n{}. {}  ({})\n   {}\n",
                    i + 1,
                    s.id,
                    stage_promise(s),
                    s.instruction
                ));
                if !s.models.is_empty() {
                    out.push_str(&format!("   models: {}\n", s.models.join(", ")));
                }
                if let Some(a) = s.max_attempts {
                    out.push_str(&format!("   attempts: at most {a}\n"));
                }
            }
            out
        }
        Level::Source => toml::to_string(w).unwrap_or_default(),
    }
}

/// What changes from `old` to `new`, as plain sentences, most consequential first.
pub fn diff(old: &Workflow, new: &Workflow) -> Vec<String> {
    let mut out = Vec::new();
    if old.harness != new.harness {
        let rank = |h: Harness| match h {
            Harness::Light => 0,
            Harness::Standard => 1,
            Harness::Strict => 2,
        };
        out.push(format!(
            "Verification becomes {} ({} before){}",
            harness_words(new.harness),
            harness_words(old.harness),
            if rank(new.harness) < rank(old.harness) {
                ": less is checked"
            } else {
                ""
            }
        ));
    }
    for s in &old.stages {
        if !new.stages.iter().any(|n| n.id == s.id) {
            out.push(format!(
                "Stage {} is removed: {} no longer holds",
                s.id,
                check_words(s)
            ));
        }
    }
    for (i, n) in new.stages.iter().enumerate() {
        match old.stages.iter().find(|s| s.id == n.id) {
            None => out.push(format!(
                "New stage {} (step {}): {}",
                n.id,
                i + 1,
                stage_promise(n)
            )),
            Some(o) => {
                if o.scope != n.scope {
                    out.push(format!(
                        "Stage {}: {} (was: {})",
                        n.id,
                        scope_words(n.scope),
                        scope_words(o.scope)
                    ));
                }
                if o.check != n.check || o.command != n.command || o.role != n.role {
                    out.push(format!(
                        "Stage {}: {} (was: {})",
                        n.id,
                        check_words(n),
                        check_words(o)
                    ));
                }
                if o.max_changed_lines != n.max_changed_lines
                    || o.max_changed_files != n.max_changed_files
                {
                    out.push(format!(
                        "Stage {}: {} (was: {})",
                        n.id,
                        budget_words(n).unwrap_or_else(|| "no size budget".into()),
                        budget_words(o).unwrap_or_else(|| "no size budget".into())
                    ));
                }
                if o.instruction != n.instruction {
                    out.push(format!("Stage {}: instruction reworded", n.id));
                }
                if o.models != n.models || o.max_attempts != n.max_attempts {
                    out.push(format!("Stage {}: models or attempts changed", n.id));
                }
            }
        }
    }
    let old_order: Vec<&str> = old
        .stages
        .iter()
        .map(|s| s.id.as_str())
        .filter(|id| new.stages.iter().any(|n| n.id == *id))
        .collect();
    let new_order: Vec<&str> = new
        .stages
        .iter()
        .map(|s| s.id.as_str())
        .filter(|id| old.stages.iter().any(|o| o.id == *id))
        .collect();
    if old_order != new_order {
        out.push(format!("Stages reordered: {}", new_order.join(" → ")));
    }
    if old.title != new.title || old.principle != new.principle {
        out.push("Title or principle reworded".into());
    }
    out
}
