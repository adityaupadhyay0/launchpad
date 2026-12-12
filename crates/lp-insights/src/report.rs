//! Markdown rendering of the insights.

use crate::Insights;
use std::fmt::Write as _;

fn p(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

/// The insights as Markdown.
pub fn insights_markdown(i: &Insights) -> String {
    let s = &i.summary;
    let mut o = String::new();
    let _ = writeln!(o, "# Launchpad insights: {}\n", s.repos.join(", "));
    let _ = writeln!(
        o,
        "{} commits ({} by people, {} by bots) from {} contributors over {} days, across {} areas.\n",
        s.commits, s.human_commits, s.bot_commits, s.contributors, s.days, s.areas
    );
    let _ = writeln!(
        o,
        "**Capacity agents could take: about {:.0} hours a month (≈ {:.1} engineers).** Changes with tests: {}. Reworked within two weeks: {}. Median change: {:.0} lines.{}\n",
        i.capacity_hours_per_month,
        i.capacity_engineers,
        p(s.with_tests_share),
        p(s.rework_share),
        s.median_lines,
        s.lead_time_median_hours
            .map(|h| format!(" Lead time: median {h:.0} h."))
            .unwrap_or_default()
    );
    let _ = writeln!(o, "## The plan\n");
    for (n, st) in i.plan.iter().enumerate() {
        let _ = write!(o, "{}. **{}**", n + 1, st.title);
        if let Some(h) = st.hours_per_month {
            let _ = write!(o, " (≈ {h:.0} h/month)");
        }
        let _ = writeln!(o, ": {}", st.detail);
        if let Some(c) = &st.command {
            let _ = writeln!(o, "   `{c}`");
        }
    }
    let _ = writeln!(o, "\n## Teams (inferred from who works where)\n");
    let _ = writeln!(
        o,
        "| Team | Areas | People | Core | Share of work |\n|---|---|---|---|---|"
    );
    for t in &i.teams {
        let _ = writeln!(
            o,
            "| {} | {} | {} | {} | {} |",
            t.name,
            t.areas.join(", "),
            t.members,
            t.core.join(", "),
            p(t.share)
        );
    }
    let _ = writeln!(o, "\n## Areas and agent readiness\n");
    let _ = writeln!(
        o,
        "| Area | Changes | Tests | Rework | Small | Readiness | Verdict |\n|---|---|---|---|---|---|---|"
    );
    for a in &i.areas {
        let _ = writeln!(
            o,
            "| {} | {} | {} | {} | {} | {:.2} | {}: {} |",
            a.name,
            a.commits,
            p(a.with_tests_share),
            p(a.rework_share),
            p(a.small_share),
            a.readiness,
            a.verdict,
            a.why
        );
    }
    let _ = writeln!(o, "\n## What can move to agents\n");
    let _ = writeln!(
        o,
        "| Kind | Changes | Workflow | Agent share | Hours/month | Mostly in |\n|---|---|---|---|---|---|"
    );
    for x in &i.opportunities {
        let _ = writeln!(
            o,
            "| {} | {}{} | {} | {} | {:.0} | {} |",
            x.kind,
            x.changes,
            if x.already_automated > 0 {
                format!(" (+{} by bots)", x.already_automated)
            } else {
                String::new()
            },
            x.workflow,
            p(x.agent_share),
            x.hours_per_month,
            x.top_areas.join(", ")
        );
    }
    let _ = writeln!(o, "\n## Where time goes\n");
    for h in &i.hotspots {
        let _ = writeln!(
            o,
            "- `{}`: {} fixes in {} changes by {} people{}",
            h.file,
            h.fixes,
            h.changes,
            h.authors,
            if h.fix_commits.is_empty() {
                String::new()
            } else {
                format!(" (fixes: {})", h.fix_commits.join(", "))
            }
        );
    }
    for h in &i.many_hands {
        let _ = writeln!(
            o,
            "- many hands: `{}`, {} people in {} changes",
            h.file, h.authors, h.changes
        );
    }
    for s in &i.single_owner {
        let _ = writeln!(o, "- single owner: {s}");
    }
    if !i.habits.is_empty() {
        let _ = writeln!(o, "\n## Habits worth spreading\n");
        for h in &i.habits {
            let _ = writeln!(o, "- **{}** ({}): {}", h.title, h.confidence, h.statement);
            if !h.evidence.is_empty() {
                let _ = writeln!(o, "  Follow-up fixes without it: {}", h.evidence.join(", "));
            }
        }
    }
    let _ = writeln!(o, "\n## Notes\n");
    for n in &i.notes {
        let _ = writeln!(o, "- {n}");
    }
    let h = &i.hours;
    let _ = writeln!(
        o,
        "- Hours per change assumed: dependency update {}, small fix {}, docs {}, tests {}, refactor {}, chore {}, small feature {}.",
        h.dependency_update, h.small_fix, h.docs, h.tests, h.refactor, h.chore, h.small_feature
    );
    o
}
