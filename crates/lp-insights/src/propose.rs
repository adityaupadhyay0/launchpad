//! Turn what the insights found into real, editable Launchpad workflows.

use crate::Insights;
use lp_workflow::{Harness, Workflow};

fn slug(s: &str) -> String {
    let mut out = String::new();
    for ch in s.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.starts_with(|c: char| c.is_ascii_lowercase()) {
        out
    } else {
        format!("w-{out}")
    }
}

fn budget(lines: f64) -> usize {
    let b = ((lines.max(20.0) * 1.2) / 10.0).ceil() as usize * 10;
    b.clamp(30, 600)
}

fn base(name: &str) -> Option<Workflow> {
    lp_workflow::builtin().into_iter().find(|w| w.name == name)
}

fn shape(
    mut wf: Workflow,
    name: String,
    title: String,
    principle: String,
    lines: Option<usize>,
    files: Option<usize>,
) -> Workflow {
    wf.name = name;
    wf.title = title;
    wf.version = "0.1.0".into();
    wf.principle = principle;
    wf.source =
        Some("launchpad insights (proposed from this repository's history; edit freely)".into());
    for st in &mut wf.stages {
        if matches!(
            st.scope,
            lp_workflow::StageScope::Code | lp_workflow::StageScope::Any
        ) {
            if let Some(l) = lines {
                st.max_changed_lines = Some(st.max_changed_lines.map_or(l, |x| x.min(l)));
            }
            if let Some(f) = files {
                st.max_changed_files = Some(st.max_changed_files.map_or(f, |x| x.min(f)));
            }
        }
    }
    wf
}

/// Workflows proposed from the insights: one per kind of work agents can take, one for the
/// hotspots, one that spreads the most reliable contributors' practice, and one that builds a
/// test safety net where agents cannot be checked yet. Returns (file name, TOML).
pub fn propose_workflows(ins: &Insights) -> Vec<(String, String)> {
    let mut out: Vec<Workflow> = Vec::new();
    let days = ins.summary.days;
    for o in ins.opportunities.iter().take(4) {
        let Some(b) = base(&o.workflow) else { continue };
        out.push(shape(
            b,
            slug(&o.kind),
            o.kind.clone(),
            format!(
                "{} such changes in {days} days, mostly in {}; agents take them with a {}-line budget (the 90th percentile here).",
                o.changes,
                if o.top_areas.is_empty() { "the repository".to_string() } else { o.top_areas.join(", ") },
                budget(o.p90_lines)
            ),
            Some(budget(o.p90_lines)),
            Some(6),
        ));
    }
    if let (Some(h), Some(mut b)) = (ins.hotspots.first(), base("safe-refactor")) {
        b.harness = Harness::Strict;
        out.push(shape(
            b,
            "hotspot-guard".into(),
            "Hotspot guard".into(),
            format!(
                "Files that are fixed again and again ({} was fixed {} times) get small, strictly verified changes with a review packet.",
                h.file, h.fixes
            ),
            Some(120),
            Some(3),
        ));
    }
    if let (Some(p), Some(b)) = (&ins.practice, base("test-first")) {
        out.push(shape(
            b,
            "team-practice".into(),
            "Our best contributors' practice".into(),
            p.statement.clone(),
            Some(budget(p.top_median_lines * 3.0)),
            Some(6),
        ));
    }
    let need: Vec<&str> = ins
        .areas
        .iter()
        .filter(|a| a.verdict == "needs tests first")
        .map(|a| a.name.as_str())
        .take(3)
        .collect();
    if let (false, Some(mut b)) = (need.is_empty(), base("test-first")) {
        for st in &mut b.stages {
            if matches!(st.scope, lp_workflow::StageScope::Tests) {
                st.instruction = format!(
                    "{} Cover the behaviour the change touches in {} so later work there can be proven.",
                    st.instruction,
                    need.join(", ")
                );
            }
        }
        out.push(shape(
            b,
            "safety-net".into(),
            "Build the safety net".into(),
            format!("{} rarely change with tests; every change there adds the tests that make delegation safe.", need.join(", ")),
            Some(200),
            Some(8),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    out.into_iter()
        .filter(|w| seen.insert(w.name.clone()))
        .filter_map(|w| {
            let text = toml::to_string(&w).ok()?;
            lp_workflow::parse_workflow(&text).ok()?;
            Some((format!("{}.toml", w.name), text))
        })
        .collect()
}
