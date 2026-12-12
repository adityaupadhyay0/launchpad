//! Turn what the insights found into real, editable Launchpad workflows.

use crate::Insights;
use lp_workflow::{Harness, Workflow};

pub(crate) fn slug(s: &str) -> String {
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
/// hotspots, one that enforces the habits that go with fewer follow-up fixes here, and one that
/// builds a test safety net where agents cannot be checked yet. Each cites its evidence. Returns (file name, TOML).
pub fn propose_workflows(ins: &Insights) -> Vec<(String, String)> {
    let mut out: Vec<Workflow> = Vec::new();
    let days = ins.summary.days;
    for o in ins.opportunities.iter().take(4) {
        let Some(b) = base(&o.workflow) else { continue };
        let mut principle = format!(
            "{} such changes in {days} days, mostly in {}; agents take them with a {}-line budget (the 90th percentile here).",
            o.changes,
            if o.top_areas.is_empty() {
                "the repository".to_string()
            } else {
                o.top_areas.join(", ")
            },
            budget(o.p90_lines)
        );
        let without = o.changes - o.with_tests;
        if o.with_tests >= 5 && without >= 5 {
            principle.push_str(&format!(
                " On this history: {} of {} came without tests, and {:.0}% of those needed a follow-up fix, against {:.0}% of those with tests.",
                without,
                o.changes,
                100.0 * o.without_tests_followed_by_fix as f64 / without as f64,
                100.0 * o.with_tests_followed_by_fix as f64 / o.with_tests as f64
            ));
        }
        out.push(shape(
            b,
            slug(&o.kind),
            o.kind.clone(),
            principle,
            Some(budget(o.p90_lines)),
            Some(6),
        ));
    }
    if let (Some(h), Some(mut b)) = (ins.hotspots.first(), base("test-first")) {
        b.harness = Harness::Strict;
        for st in &mut b.stages {
            match st.scope {
                lp_workflow::StageScope::Tests => {
                    st.instruction = "Write a test that reproduces the problem. Change only test files. The test must fail on the current code.".into();
                }
                lp_workflow::StageScope::Code => {
                    st.instruction = "Make the failing test pass with the smallest fix. Do not change the tests written in the previous stage.".into();
                }
                _ => {}
            }
        }
        let evidence = if h.fix_commits.is_empty() {
            String::new()
        } else {
            format!(" Fixes: {}.", h.fix_commits.join(", "))
        };
        out.push(shape(
            b,
            "hotspot-guard".into(),
            "Hotspot guard".into(),
            format!(
                "{} needed {} fixes in {} changes by {} people. Each change there starts with a failing test that shows the problem, then the smallest fix that makes it pass.{evidence}",
                h.file, h.fixes, h.changes, h.authors
            ),
            Some(90),
            Some(3),
        ));
    }
    if let (Some(bd), Some(mut b)) = (
        ins.org.boundaries.iter().find(|b| b.barrier),
        base("test-first"),
    ) {
        b.harness = Harness::Strict;
        let mut wf = shape(
            b,
            "boundary-guard".into(),
            "Boundary guard".into(),
            format!(
                "The code couples {} and {}, but their people rarely work on the same files ({} of {} pairs who need to coordinate have). Changes that cross into the other team's area add tests first and wait for a person from that team.",
                bd.a, bd.b, bd.met_pairs, bd.needed_pairs
            ),
            Some(150),
            Some(8),
        );
        if let Ok(text) = toml::to_string(&wf) {
            let text = format!(
                "{text}\n[[stages]]\nid = \"cross-team-review\"\ninstruction = \"A person from the team that owns the other side reviews the change before it goes on.\"\nscope = \"any\"\ncheck = \"approval\"\nrole = \"reviewer\"\n"
            );
            if let Ok(parsed) = lp_workflow::parse_workflow(&text) {
                wf = parsed;
            }
        }
        out.push(wf);
    }
    let sure: Vec<&crate::Habit> = ins
        .habits
        .iter()
        .filter(|h| h.helps && h.confidence != "thin")
        .collect();
    if !sure.is_empty() {
        let tests = sure.iter().any(|h| h.id == "tests-with-change");
        let lines = sure
            .iter()
            .find_map(|h| h.threshold_lines)
            .map(|l| budget(l as f64 * 2.0));
        let files = sure.iter().any(|h| h.id == "one-area").then_some(4);
        if let Some(b) = base(if tests { "test-first" } else { "change" }) {
            out.push(shape(
                b,
                "team-practice".into(),
                "Team practice".into(),
                sure.iter()
                    .map(|h| h.statement.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                lines.or(Some(200)),
                files.or(Some(8)),
            ));
        }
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
