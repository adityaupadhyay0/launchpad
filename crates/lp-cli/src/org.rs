//! Organisation commands: people, audit, review time, autonomy, defects, lessons across
//! repositories, improvement proposals and workspaces.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lp_org::{autonomy, improve, people, review, workspace};

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn when(ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mins = now.saturating_sub(ms) / 60_000;
    match mins {
        0 => "just now".into(),
        m if m < 60 => format!("{m} min ago"),
        m if m < 1440 => format!("{} h ago", m / 60),
        m => format!("{} days ago", m / 1440),
    }
}

/// `launchpad people`: who holds which role, and what each person did.
pub fn run_people(repo: &Path, json: bool) -> Result<ExitCode, String> {
    let p = people::People::load(repo).map_err(s)?;
    let acts = people::actions(repo);
    if json {
        println!(
            "{}",
            serde_json::json!({"people": p.people, "teams": p.teams, "actions": acts})
        );
        return Ok(ExitCode::SUCCESS);
    }
    if p.is_empty() {
        println!(
            "no people defined: add .launchpad/people.toml (or people.toml in the org library)"
        );
        println!(
            "  [[person]]\n  name = \"asha\"\n  roles = [\"admin\"]\n  teams = [\"payments\"]"
        );
    } else {
        for person in &p.people {
            let n = acts.iter().filter(|a| a.principal == person.name).count();
            println!(
                "{:<14} {:<22} {:<20} {n} actions",
                person.name,
                person.roles.join(", "),
                person.teams.join(", ")
            );
        }
        for t in &p.teams {
            println!("team {:<10} owns {}", t.name, t.owns.join(", "));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `launchpad audit`: every attributed action, newest last; fails if any is unattributed.
pub fn run_audit(repo: &Path, json: bool) -> Result<ExitCode, String> {
    let acts = people::actions(repo);
    let missing = people::unattributed(repo);
    if json {
        println!(
            "{}",
            serde_json::json!({"actions": acts, "unattributed": missing})
        );
    } else {
        for a in &acts {
            println!(
                "{:<12} {:<12} {:<18} {} {}",
                when(a.at_unix_ms),
                if a.principal.is_empty() {
                    "(nobody)"
                } else {
                    &a.principal
                },
                a.action,
                a.target,
                a.detail
            );
        }
        println!("{} actions, {missing} unattributed", acts.len());
    }
    Ok(if missing == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// `launchpad review-time`.
pub fn run_review_time(repo: &Path, json: bool) -> Result<ExitCode, String> {
    let rows = review::review_times(repo);
    if json {
        println!("{}", serde_json::json!({ "review_time": rows }));
    } else {
        print!("{}", review::review_times_markdown(&rows));
    }
    Ok(ExitCode::SUCCESS)
}

/// `launchpad autonomy [decide <class> --accept|--reject --as <admin>]`.
pub fn run_autonomy(
    repo: &Path,
    decide: Option<&str>,
    accept: bool,
    reject: bool,
    principal: Option<&str>,
    json: bool,
) -> Result<ExitCode, String> {
    if let Some(class) = decide {
        if accept == reject {
            return Err("say --accept or --reject".into());
        }
        let who = principal.ok_or("every decision is attributed: pass --as <admin>")?;
        let st = autonomy::decide(repo, class, accept, who).map_err(s)?;
        println!(
            "{class}: {} · approval hold {} · decided by {who}",
            st.level,
            if st.require_approval { "on" } else { "off" }
        );
        return Ok(ExitCode::SUCCESS);
    }
    let a = autonomy::Autonomy::load(repo).map_err(s)?;
    let recs = autonomy::records(repo, a.thresholds.window_days);
    let props = autonomy::proposals(repo).map_err(s)?;
    let (traced, accepted) = autonomy::change_failure(repo);
    if json {
        println!(
            "{}",
            serde_json::json!({"classes": a.classes, "records": recs, "proposals": props,
                "change_failure": {"traced": traced, "accepted": accepted}})
        );
        return Ok(ExitCode::SUCCESS);
    }
    println!("class            level              runs  first-try  defects  hold");
    for (class, r) in &recs {
        let st = a.state(class);
        let rate = if r.accepted == 0 {
            0.0
        } else {
            r.first_try as f64 / r.accepted as f64
        };
        println!(
            "{class:<16} {:<18} {:>4}  {:>8.0}%  {:>7}  {}",
            st.level,
            r.runs,
            rate * 100.0,
            r.recent_defects,
            if st.require_approval {
                "approval required"
            } else {
                "-"
            }
        );
    }
    if accepted > 0 {
        println!(
            "\nchange failure rate of Launchpad work: {traced} of {accepted} accepted changes ({:.0}%)",
            traced as f64 * 100.0 / accepted as f64
        );
    }
    if props.is_empty() {
        println!(
            "\nno proposals: thresholds are {} runs, {:.0}% first try, no defect in {} days",
            a.thresholds.min_runs,
            a.thresholds.min_first_try * 100.0,
            a.thresholds.window_days
        );
    }
    for p in &props {
        println!(
            "\nproposal: {} {} from {} to {} — {}",
            p.change, p.class, p.from, p.to, p.reason
        );
        println!(
            "  next: launchpad autonomy --decide {} --accept --as <admin>",
            p.class
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `launchpad defect <fix commit> --as <name>`.
pub fn run_defect(repo: &Path, fix: &str, principal: &str) -> Result<ExitCode, String> {
    let found = autonomy::link_defect(repo, fix, principal).map_err(s)?;
    if found.is_empty() {
        println!("the fix only adds lines: nothing to trace");
    }
    for d in &found {
        match &d.work_item {
            Some(w) => println!(
                "{} came from {w} ({}): {} now needs a person's approval until an admin decides",
                &d.introduced_by[..10.min(d.introduced_by.len())],
                d.class,
                d.class
            ),
            None => println!(
                "{} was not delivered by Launchpad",
                &d.introduced_by[..10.min(d.introduced_by.len())]
            ),
        }
    }
    if found.iter().any(|d| d.work_item.is_some()) {
        println!(
            "next: launchpad autonomy  (then --decide <class> --accept|--reject --as <admin>)"
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `launchpad lessons-across --repo a --repo b`.
pub fn run_lessons_across(repos: &[PathBuf], json: bool) -> Result<ExitCode, String> {
    let all = improve::aggregate_lessons(repos);
    if json {
        println!("{}", serde_json::json!({ "lessons": all }));
        return Ok(ExitCode::SUCCESS);
    }
    if all.is_empty() {
        println!("no lessons yet: they come from failures that recur in two or more runs");
    }
    for l in &all {
        println!(
            "{} {} ({} repos, {} runs){}",
            if l.promoted { "✓" } else { "·" },
            l.guidance,
            l.repos.len(),
            l.runs,
            if l.promoted { " promoted" } else { "" }
        );
    }
    if all.iter().any(|l| !l.promoted) {
        println!("next: launchpad promote \"<lesson>\" --to org --as <admin>");
    }
    Ok(ExitCode::SUCCESS)
}

/// `launchpad promote "<lesson>" --to team|org --as <admin>`.
pub fn run_promote(
    repo: &Path,
    lesson: &str,
    to: &str,
    principal: &str,
) -> Result<ExitCode, String> {
    let path = improve::promote(repo, lesson, to, principal).map_err(s)?;
    println!("promoted to {to}: {} ({})", lesson.trim(), path.display());
    Ok(ExitCode::SUCCESS)
}

/// `launchpad improve`.
pub fn run_improve(repo: &Path, json: bool) -> Result<ExitCode, String> {
    let imps = improve::propose_improvements(repo).map_err(s)?;
    if json {
        println!("{}", serde_json::json!({ "improvements": imps }));
        return Ok(ExitCode::SUCCESS);
    }
    if imps.is_empty() {
        println!("no improvements to propose: the workflows' runs show no recurring problem");
    }
    for i in &imps {
        println!("{} -> {}", i.name, i.path);
        for r in &i.reasons {
            println!("  because {r}");
        }
        for c in &i.changes {
            println!("  · {c}");
        }
    }
    if !imps.is_empty() {
        println!(
            "next: launchpad studio (review them), then launchpad workflows accept <name> --force"
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `launchpad workspace [--file]`.
pub fn run_workspace(file: &Path, json: bool) -> Result<ExitCode, String> {
    let sum = workspace::summary(file).map_err(s)?;
    if json {
        println!("{}", serde_json::to_string(&sum).map_err(s)?);
    } else {
        print!("{}", workspace::summary_markdown(&sum));
    }
    Ok(if sum.total.ledger_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
