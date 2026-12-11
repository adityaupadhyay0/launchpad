#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_core::Actor;
use lp_learn::*;
use lp_ledger::{CostTerms, FileLedger, NewEntry, Outcome};
use std::path::Path;
use std::process::Command;

const WINDOW: u32 = 36500;

fn git(repo: &Path, date: &str, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init(repo: &Path) {
    git(repo, "2024-03-01T00:00:00Z", &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("base.txt"), "base").unwrap();
    git(repo, "2024-03-01T00:00:00Z", &["add", "."]);
    git(
        repo,
        "2024-03-01T00:00:00Z",
        &["commit", "-q", "-m", "init"],
    );
}

fn commit(repo: &Path, date: &str, file: &str, msg: &str) {
    std::fs::write(repo.join(file), msg).unwrap();
    git(repo, date, &["add", "."]);
    git(repo, date, &["commit", "-q", "-m", msg]);
}

/// A branch whose single commit is authored at `start` and merged (--no-ff) at `merged`.
fn merge_branch(repo: &Path, branch: &str, start: &str, merged: &str) {
    git(repo, start, &["checkout", "-q", "-b", branch, "main"]);
    commit(
        repo,
        start,
        &format!("{}.txt", branch.replace('/', "_")),
        &format!("feat: {branch}"),
    );
    git(repo, merged, &["checkout", "-q", "main"]);
    git(
        repo,
        merged,
        &[
            "merge",
            "--no-ff",
            "-q",
            "-m",
            &format!("Merge branch '{branch}'"),
            branch,
        ],
    );
}

fn tag(repo: &Path, date: &str, name: &str) {
    git(repo, date, &["tag", name]);
}

#[test]
fn lead_time_is_split_between_launchpad_and_other_and_needs_three_points() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    init(r);
    // Launchpad merges: 2h, 4h and 10h from first author time to merge.
    merge_branch(r, "lp/WI-1", "2024-03-02T08:00:00Z", "2024-03-02T10:00:00Z");
    merge_branch(r, "lp/WI-2", "2024-03-03T08:00:00Z", "2024-03-03T12:00:00Z");
    merge_branch(r, "lp/WI-3", "2024-03-04T08:00:00Z", "2024-03-04T18:00:00Z");
    // Other merges: only two.
    merge_branch(
        r,
        "feature/a",
        "2024-03-05T08:00:00Z",
        "2024-03-05T09:00:00Z",
    );
    merge_branch(
        r,
        "feature/b",
        "2024-03-06T08:00:00Z",
        "2024-03-06T09:00:00Z",
    );

    let d = delivery(r, WINDOW, "v*").unwrap();
    assert_eq!(d.launchpad.merges, 3);
    assert_eq!(d.other.merges, 2);
    assert!((d.launchpad.lead_time_median_hours.unwrap() - 4.0).abs() < 1e-9);
    assert!((d.launchpad.lead_time_p90_hours.unwrap() - 10.0).abs() < 1e-9);
    assert_eq!(
        d.other.lead_time_median_hours, None,
        "two points is too few"
    );
    assert_eq!(d.other.lead_time_p90_hours, None);

    let md = delivery_markdown(&d);
    assert!(md.contains("too few"), "{md}");
    assert!(md.contains("n=3"), "sample sizes are stated: {md}");
    assert!(md.contains("n=2"), "sample sizes are stated: {md}");
}

#[test]
fn direct_pushes_have_zero_lead_time() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    init(r);
    for (i, day) in ["02", "03", "04"].iter().enumerate() {
        commit(
            r,
            &format!("2024-03-{day}T10:00:00Z"),
            &format!("f{i}.txt"),
            "chore: direct",
        );
    }
    let d = delivery(r, WINDOW, "v*").unwrap();
    assert!((d.other.lead_time_median_hours.unwrap()).abs() < 1e-9);
    assert!((d.other.lead_time_p90_hours.unwrap()).abs() < 1e-9);
}

#[test]
fn deployment_frequency_counts_matching_tags_per_week() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    init(r);
    commit(r, "2024-03-02T10:00:00Z", "a.txt", "feat: a");
    tag(r, "2024-03-02T10:00:00Z", "v1");
    commit(r, "2024-03-09T10:00:00Z", "b.txt", "feat: b");
    tag(r, "2024-03-09T10:00:00Z", "v2");
    commit(r, "2024-03-16T10:00:00Z", "c.txt", "feat: c");
    tag(r, "2024-03-16T10:00:00Z", "v3");
    commit(r, "2024-03-17T10:00:00Z", "d.txt", "feat: d");
    tag(r, "2024-03-17T10:00:00Z", "nightly-1");

    let d = delivery(r, WINDOW, "v*").unwrap();
    assert_eq!(d.deployments, 3, "only tags matching the pattern count");
    assert!(d.deploys_per_week.is_some());

    let all = delivery(r, WINDOW, "*").unwrap();
    assert_eq!(all.deployments, 4);

    // Nothing in a one-day window (the fixture is from 2024).
    let none = delivery(r, 1, "v*").unwrap();
    assert_eq!(none.deployments, 0);
    assert_eq!(none.deploys_per_week, None);
}

#[test]
fn change_failure_rate_counts_deployments_followed_by_a_revert_or_fix() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    init(r);
    commit(r, "2024-03-02T10:00:00Z", "a.txt", "feat: a");
    tag(r, "2024-03-02T10:00:00Z", "v1");
    // A fix touching a file changed in v1, within 7 days.
    std::fs::write(r.join("a.txt"), "fixed").unwrap();
    git(r, "2024-03-04T10:00:00Z", &["add", "."]);
    git(
        r,
        "2024-03-04T10:00:00Z",
        &["commit", "-q", "-m", "fix: a is wrong"],
    );
    commit(r, "2024-03-12T10:00:00Z", "b.txt", "feat: b");
    tag(r, "2024-03-12T10:00:00Z", "v2");
    commit(r, "2024-03-22T10:00:00Z", "c.txt", "feat: c");
    tag(r, "2024-03-22T10:00:00Z", "v3");
    git(r, "2024-03-24T10:00:00Z", &["revert", "--no-edit", "HEAD"]);

    let d = delivery(r, WINDOW, "v*").unwrap();
    assert_eq!(d.deployments, 3);
    let cfr = d.change_failure_rate.unwrap();
    assert!((cfr - 2.0 / 3.0).abs() < 1e-9, "got {cfr}");
}

#[test]
fn change_failure_rate_is_too_few_below_three_deployments() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    init(r);
    commit(r, "2024-03-02T10:00:00Z", "a.txt", "feat: a");
    tag(r, "2024-03-02T10:00:00Z", "v1");
    let d = delivery(r, WINDOW, "v*").unwrap();
    assert_eq!(d.change_failure_rate, None);
    assert!(delivery_markdown(&d).contains("too few"));
}

fn incident(repo: &Path, run: &str, at_unix_ms: u64) {
    let dir = repo.join(".launchpad");
    std::fs::create_dir_all(&dir).unwrap();
    FileLedger::open(dir.join("ledger.jsonl"))
        .append(NewEntry {
            run_id: run.into(),
            work_item: format!("WI-{run}"),
            work_class: Some("incident".into()),
            actor: Actor::Launchpad { run_id: run.into() },
            at_unix_ms,
            models: vec![],
            costs: CostTerms::default(),
            outcome: Outcome::Accepted,
        })
        .unwrap();
}

#[test]
fn time_to_restore_uses_incident_runs_and_their_branch_merge() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    init(r);
    // 2024-03-02T00:00:00Z = 1709337600 s. Restores after 1h, 3h and 5h.
    let base_ms: u64 = 1_709_337_600_000;
    let hour: u64 = 3_600_000;
    for (i, (day, hrs)) in [("02", 1u64), ("03", 3), ("04", 5)].iter().enumerate() {
        let run = format!("i{i}");
        let start_ms = base_ms + (i as u64) * 24 * hour;
        incident(r, &run, start_ms);
        let merged = format!("2024-03-{day}T{:02}:00:00Z", hrs);
        merge_branch(
            r,
            &format!("lp/WI-{run}"),
            &format!("2024-03-{day}T00:00:00Z"),
            &merged,
        );
    }
    let d = delivery(r, WINDOW, "v*").unwrap();
    assert!((d.launchpad.restore_median_hours.unwrap() - 3.0).abs() < 1e-9);
    assert_eq!(d.launchpad.restores, 3);
}

#[test]
fn time_to_restore_is_not_available_without_incidents() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    init(r);
    let d = delivery(r, WINDOW, "v*").unwrap();
    assert_eq!(d.launchpad.restore_median_hours, None);
    assert_eq!(d.launchpad.restores, 0);
    assert!(delivery_markdown(&d).contains("n/a"));
}

#[test]
fn rework_rate_is_a_share_when_there_is_enough_history() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    init(r);
    let d = delivery(r, WINDOW, "v*").unwrap();
    let rate: Option<f64> = d.launchpad.rework_rate;
    assert!(rate.is_none_or(|x| (0.0..=1.0).contains(&x)));
    let other: Option<f64> = d.other.rework_rate;
    assert!(other.is_none_or(|x| (0.0..=1.0).contains(&x)));
}

#[test]
fn delivery_fails_cleanly_outside_a_git_repository() {
    let d = tempfile::tempdir().unwrap();
    assert!(delivery(d.path(), 90, "v*").is_err());
}
