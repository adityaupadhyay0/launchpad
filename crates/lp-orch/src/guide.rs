//! The field guide: orchestrations to read and borrow from, built from public writing.
//!
//! Each card says how the work flows, who does what, what it needs and where it fits, and
//! carries an orchestration that can be opened as a draft. Cards other than the Launchpad
//! Method are drafts: built from public writing, not checked with anyone at the company named,
//! and no endorsement is implied.

use serde::{Deserialize, Serialize};

use crate::Orchestration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub name: String,
    pub title: String,
    /// "published" or "draft".
    pub status: String,
    pub summary: String,
    pub built_from: String,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub flow: Vec<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub prerequisites: Vec<String>,
    #[serde(default)]
    pub fits: Vec<String>,
    #[serde(default)]
    pub does_not_fit: Vec<String>,
    pub orchestration: Orchestration,
}

const CARDS: &[&str] = &[
    include_str!("../guide/launchpad-method.toml"),
    include_str!("../guide/one-shot-unattended.toml"),
    include_str!("../guide/fleet-migrations.toml"),
    include_str!("../guide/assisted-migrations.toml"),
    include_str!("../guide/test-migration-pipeline.toml"),
    include_str!("../guide/ai-second-reviewer.toml"),
];

/// Every card, the Launchpad Method first. A card that does not parse is skipped (tests
/// make sure none do).
pub fn cards() -> Vec<Card> {
    CARDS
        .iter()
        .filter_map(|t| toml::from_str(t).ok())
        .collect()
}

pub fn card(name: &str) -> Option<Card> {
    cards().into_iter().find(|c| c.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_card_parses_and_its_orchestration_is_valid() {
        assert_eq!(cards().len(), CARDS.len());
        for c in cards() {
            assert!(!c.flow.is_empty(), "{}", c.name);
            if c.name != "launchpad-method" {
                assert_eq!(c.status, "draft", "{}", c.name);
                assert!(c.built_from.contains("no endorsement"), "{}", c.name);
                assert!(!c.sources.is_empty(), "{}", c.name);
            }
            // Every setting a card makes is one Launchpad accepts.
            let mut o = crate::method();
            let d = &c.orchestration.defaults;
            if let Some(w) = &d.workflow {
                o.set("defaults", "workflow", w)
                    .unwrap_or_else(|e| panic!("{}: {e}", c.name));
            }
            if let Some(r) = d.rigour {
                o.set("defaults", "rigour", r.as_str())
                    .unwrap_or_else(|e| panic!("{}: {e}", c.name));
            }
        }
        assert_eq!(cards()[0].name, "launchpad-method");
    }
}
