//! Habits worth spreading, measured on changes rather than people.
//!
//! A habit (tests with the change, small changes, one area at a time) is judged by how often
//! changes with it needed a follow-up fix compared with changes without it. Comparing changes
//! works with three contributors or three thousand, needs no ranking of anyone, and says
//! exactly what a workflow should enforce. It shows association in this history, not cause.
//!
//! A change that touches more files has more chances to be followed by a fix, and habits such
//! as shipping tests travel with bigger changes. So each habit is compared within groups of
//! changes that touch the same number of source files (1, 2 to 3, 4 or more), and the groups are
//! pooled with Mantel-Haenszel weights. The sentence reports the plain rates; whether the habit
//! helps, and how sure that is, comes from the pooled comparison.

use serde::{Deserialize, Serialize};

/// The facts about one change that habits are judged on.
pub(crate) struct ChangeFacts<'a> {
    pub sha: &'a str,
    pub lines: u64,
    pub tests: bool,
    /// Source files touched (not tests or docs).
    pub files: usize,
    pub areas: usize,
    pub followed_by_fix: bool,
}

/// How sure a comparison is: `strong`, `moderate`, or `thin`.
fn confidence(n1: usize, n2: usize, z: f64) -> &'static str {
    if n1.min(n2) < 20 {
        "thin"
    } else if z.abs() >= 2.58 {
        "strong"
    } else if z.abs() >= 1.96 {
        "moderate"
    } else {
        "thin"
    }
}

/// Size group of a change, by source files touched.
fn stratum(files: usize) -> usize {
    match files {
        0 | 1 => 0,
        2 | 3 => 1,
        _ => 2,
    }
}

/// Mantel-Haenszel pooled risk difference (without minus with) and its z statistic, over
/// strata of (with, with followed by a fix, without, without followed by a fix).
fn pooled(strata: &[(usize, usize, usize, usize); 3]) -> (f64, f64) {
    let (mut num, mut den, mut var) = (0.0, 0.0, 0.0);
    for &(n1, x1, n2, x2) in strata {
        if n1 == 0 || n2 == 0 {
            continue;
        }
        let (n1f, n2f) = (n1 as f64, n2 as f64);
        let (p1, p2) = (x1 as f64 / n1f, x2 as f64 / n2f);
        let w = n1f * n2f / (n1f + n2f);
        num += w * (p2 - p1);
        den += w;
        var += w * w * (p1 * (1.0 - p1) / n1f + p2 * (1.0 - p2) / n2f);
    }
    if den == 0.0 {
        return (0.0, 0.0);
    }
    let rd = num / den;
    let se = var.sqrt() / den;
    (rd, if se == 0.0 { 0.0 } else { rd / se })
}

/// One habit, compared across changes that have it and changes that do not.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Habit {
    /// `tests-with-change`, `small-changes`, or `one-area`.
    pub id: String,
    pub title: String,
    /// One sentence a person can check against the numbers.
    pub statement: String,
    pub with_changes: usize,
    pub with_followed_by_fix: usize,
    pub without_changes: usize,
    pub without_followed_by_fix: usize,
    /// Share of changes with the habit that needed a follow-up fix within two weeks.
    pub rate_with: f64,
    /// The same share for changes without it.
    pub rate_without: f64,
    /// Difference in follow-up-fix rate (without minus with), after comparing changes of the
    /// same size; positive when the habit goes with fewer follow-up fixes.
    pub adjusted_difference: f64,
    /// z statistic of the adjusted difference.
    pub z: f64,
    /// `strong`, `moderate`, or `thin`.
    pub confidence: String,
    /// True when the habit goes with fewer follow-up fixes here.
    pub helps: bool,
    /// For `small-changes`: the size, in changed lines, that counts as small here.
    pub threshold_lines: Option<u64>,
    /// Short hashes of changes without the habit that needed a follow-up fix (up to 8).
    pub evidence: Vec<String>,
}

fn pct(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

fn compare(
    id: &str,
    title: &str,
    subject: &str,
    changes: &[ChangeFacts<'_>],
    has: impl Fn(&ChangeFacts<'_>) -> bool,
    threshold_lines: Option<u64>,
) -> Habit {
    let (mut n1, mut x1, mut n2, mut x2) = (0usize, 0usize, 0usize, 0usize);
    let mut strata = [(0usize, 0usize, 0usize, 0usize); 3];
    let mut evidence = Vec::new();
    for c in changes {
        let st = &mut strata[stratum(c.files)];
        let fixed = usize::from(c.followed_by_fix);
        if has(c) {
            n1 += 1;
            x1 += fixed;
            st.0 += 1;
            st.1 += fixed;
        } else {
            n2 += 1;
            x2 += fixed;
            st.2 += 1;
            st.3 += fixed;
            if c.followed_by_fix && evidence.len() < 8 {
                evidence.push(c.sha.to_string());
            }
        }
    }
    let rate = |x: usize, n: usize| if n == 0 { 0.0 } else { x as f64 / n as f64 };
    let (r1, r2) = (rate(x1, n1), rate(x2, n2));
    let (rd, z) = pooled(&strata);
    let conf = confidence(n1, n2, z);
    let mut statement = format!(
        "{}: {} needed a follow-up fix within two weeks, against {} without ({} and {} changes).",
        subject,
        pct(r1),
        pct(r2),
        n1,
        n2
    );
    if conf == "thin" && n1.min(n2) < 20 {
        statement.push_str(" Too few changes to rely on yet.");
    } else if conf == "thin" {
        statement.push_str(" No reliable difference once changes of the same size are compared.");
    } else if rd > 0.0 {
        statement.push_str(&format!(
            " Comparing changes of the same size, {:.0} points fewer with it.",
            rd * 100.0
        ));
    } else {
        statement.push_str(&format!(
            " Comparing changes of the same size, {:.0} points more with it: not a habit to spread from this history.",
            -rd * 100.0
        ));
    }
    Habit {
        id: id.into(),
        title: title.into(),
        statement,
        with_changes: n1,
        with_followed_by_fix: x1,
        without_changes: n2,
        without_followed_by_fix: x2,
        rate_with: r1,
        rate_without: r2,
        adjusted_difference: rd,
        z,
        confidence: conf.into(),
        helps: rd > 0.0,
        threshold_lines,
        evidence,
    }
}

/// Compare every habit over the given changes (source changes by people, not bots).
/// Habits that go with fewer follow-up fixes, and are surest, come first.
pub(crate) fn habits(changes: &[ChangeFacts<'_>]) -> Vec<Habit> {
    if changes.len() < 10 {
        return Vec::new();
    }
    let mut sizes: Vec<u64> = changes.iter().map(|c| c.lines).collect();
    sizes.sort_unstable();
    let small = sizes[(sizes.len() - 1) / 2].max(1);
    let mut out = vec![
        compare(
            "tests-with-change",
            "Tests with every change",
            "Changes that came with tests",
            changes,
            |c| c.tests,
            None,
        ),
        compare(
            "small-changes",
            "Small changes",
            &format!("Changes of at most {small} lines"),
            changes,
            |c| c.lines <= small,
            Some(small),
        ),
        compare(
            "one-area",
            "One area at a time",
            "Changes that stayed in one area of the code",
            changes,
            |c| c.areas <= 1,
            None,
        ),
    ];
    let rank = |h: &Habit| match (h.helps, h.confidence.as_str()) {
        (true, "strong") => 0,
        (true, "moderate") => 1,
        (true, _) => 2,
        _ => 3,
    };
    out.sort_by(|a, b| rank(a).cmp(&rank(b)).then(b.z.total_cmp(&a.z)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(n: usize, tests: bool, fixed_every: usize) -> Vec<(String, bool, bool)> {
        (0..n)
            .map(|i| {
                (
                    format!("{i:07x}"),
                    tests,
                    fixed_every > 0 && i % fixed_every == 0,
                )
            })
            .collect()
    }

    #[test]
    fn tests_habit_is_found_with_its_evidence() {
        let mut raw = facts(200, true, 25);
        raw.extend(facts(200, false, 4));
        let changes: Vec<ChangeFacts<'_>> = raw
            .iter()
            .map(|(sha, tests, f)| ChangeFacts {
                sha,
                lines: 10,
                tests: *tests,
                files: 1,
                areas: 1,
                followed_by_fix: *f,
            })
            .collect();
        let hs = habits(&changes);
        let t = hs.iter().find(|h| h.id == "tests-with-change").unwrap();
        assert!(t.helps);
        assert_eq!(t.confidence, "strong");
        assert_eq!((t.with_changes, t.without_changes), (200, 200));
        assert_eq!(t.with_followed_by_fix, 8);
        assert_eq!(t.without_followed_by_fix, 50);
        assert_eq!(t.evidence.len(), 8);
        assert!(t.statement.contains("4%") && t.statement.contains("25%"));
        assert_eq!(hs[0].id, "tests-with-change");
    }

    #[test]
    fn small_samples_are_thin_not_hidden() {
        let mut raw = facts(12, true, 0);
        raw.extend(facts(6, false, 2));
        let changes: Vec<ChangeFacts<'_>> = raw
            .iter()
            .map(|(sha, tests, f)| ChangeFacts {
                sha,
                lines: 10,
                tests: *tests,
                files: 1,
                areas: 1,
                followed_by_fix: *f,
            })
            .collect();
        let hs = habits(&changes);
        let t = hs.iter().find(|h| h.id == "tests-with-change").unwrap();
        assert_eq!(t.confidence, "thin");
        assert!(t.statement.contains("Too few changes to rely on"));
    }
}
