//! The few findings that matter, each tied to the workflow that acts on it and the commits it
//! rests on. The terminal and the studio show the same findings in the same words.

use crate::{Insights, propose};
use serde::{Deserialize, Serialize};

/// One finding a person can act on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    /// `habit`, `barrier`, `hotspot`, or `delegate`.
    pub kind: String,
    /// One line: what is true here.
    pub claim: String,
    /// The number a reader checks first, as written ("16 points", "7 fixes", "2 h/month").
    pub number: String,
    /// The full sentence behind the claim.
    pub detail: String,
    /// `strong`, `moderate`, or `thin`.
    pub confidence: String,
    /// The proposed workflow that acts on it (its file stem under `.launchpad/proposed/workflows`).
    pub workflow: String,
    /// Short hashes of the commits it rests on.
    pub evidence: Vec<String>,
}

/// At most four findings, surest and most valuable first: a habit worth spreading, a barrier
/// between teams, the costliest hotspot, and the work most worth delegating. Only findings whose workflow is
/// among `proposed` (file names from [`propose_workflows`](crate::propose_workflows)) are kept.
pub fn findings(ins: &Insights, proposed: &[String]) -> Vec<Finding> {
    let has = |stem: &str| proposed.iter().any(|f| f == &format!("{stem}.toml"));
    let mut out = Vec::new();
    if let Some(h) = ins
        .habits
        .iter()
        .find(|h| h.helps && h.confidence != "thin")
        .filter(|_| has("team-practice"))
    {
        out.push(Finding {
            kind: "habit".into(),
            claim: format!(
                "{}: {:.0}% of changes with it needed a follow-up fix, {:.0}% without.",
                h.title,
                h.rate_with * 100.0,
                h.rate_without * 100.0
            ),
            number: format!("{:.0} points", h.adjusted_difference * 100.0),
            detail: h.statement.clone(),
            confidence: h.confidence.clone(),
            workflow: "team-practice".into(),
            evidence: h.evidence.clone(),
        });
    }
    if let Some(bd) = ins
        .org
        .boundaries
        .iter()
        .find(|b| b.barrier)
        .filter(|_| has("boundary-guard"))
    {
        out.push(Finding {
            kind: "barrier".into(),
            claim: format!(
                "The code couples {} and {}, but their people rarely meet in it.",
                bd.a, bd.b
            ),
            number: format!("{:.0}% met", bd.congruence * 100.0),
            detail: format!(
                "{} of {} pairs of people whose work needs coordinating have worked on the same files; {} changes crossed between the two.",
                bd.met_pairs, bd.needed_pairs, bd.crossing_changes
            ),
            confidence: if bd.needed_pairs >= 20 {
                "strong"
            } else if bd.needed_pairs >= 8 {
                "moderate"
            } else {
                "thin"
            }
            .into(),
            workflow: "boundary-guard".into(),
            evidence: bd.evidence.clone(),
        });
    }
    if let Some(hs) = ins.hotspots.first().filter(|_| has("hotspot-guard")) {
        out.push(Finding {
            kind: "hotspot".into(),
            claim: format!("{} keeps needing fixes.", hs.file),
            number: format!("{} fixes", hs.fixes),
            detail: format!(
                "{} fixes in {} changes by {} people in {} days.",
                hs.fixes, hs.changes, hs.authors, ins.summary.days
            ),
            confidence: if hs.fixes >= 5 {
                "strong"
            } else if hs.fixes >= 3 {
                "moderate"
            } else {
                "thin"
            }
            .into(),
            workflow: "hotspot-guard".into(),
            evidence: hs.fix_commits.clone(),
        });
    }
    if let Some(o) = ins
        .opportunities
        .iter()
        .find(|o| has(&propose::slug(&o.kind)))
    {
        out.push(Finding {
            kind: "delegate".into(),
            claim: format!(
                "{} can move to agents under the {} workflow.",
                o.kind, o.workflow
            ),
            number: format!("{:.0} h/month", o.hours_per_month),
            detail: format!(
                "{} such changes in {} days, mostly in {}. Estimated from the stated hours per change.",
                o.changes,
                ins.summary.days,
                if o.top_areas.is_empty() {
                    "the repository".to_string()
                } else {
                    o.top_areas.join(", ")
                }
            ),
            confidence: if o.changes >= 30 {
                "strong"
            } else if o.changes >= 10 {
                "moderate"
            } else {
                "thin"
            }
            .into(),
            workflow: propose::slug(&o.kind),
            evidence: Vec::new(),
        });
    }
    out
}
