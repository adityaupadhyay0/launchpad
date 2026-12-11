//! `launchpad issue` and `launchpad pr`: GitHub, GitLab and Jira in and out (INTG-03..05).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lp_adapters::{Source, fetch, notify, open_change};

fn source_file(repo: &Path, id: &str) -> PathBuf {
    repo.join(".launchpad")
        .join("sources")
        .join(format!("{id}.txt"))
}

/// Read the issue; the caller runs it as a work item. Returns (id, title, description).
pub fn take_issue(repo: &Path, source: &str) -> Result<(String, String, String), String> {
    let src = Source::parse(source)?;
    let issue = fetch(&src)?;
    let host = match src {
        Source::GitHub { .. } => "GitHub",
        Source::GitLab { .. } => "GitLab",
        Source::Jira { .. } => "Jira",
    };
    let f = source_file(repo, &issue.id);
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&f, source).map_err(|e| e.to_string())?;
    println!("{}: {} ({})", issue.id, issue.title, issue.url);
    Ok((
        issue.id.clone(),
        issue.title.clone(),
        issue.as_description(host),
    ))
}

/// Open a pull or merge request for a verified run, with its review packet, and tell the
/// issue it came from. Pushing happens only with `--push`.
pub fn open_pr(
    repo: &Path,
    id: &str,
    to: &str,
    base: &str,
    push: bool,
    transition: Option<&str>,
    principal: &str,
) -> Result<ExitCode, String> {
    let (host, target) = to
        .split_once(':')
        .ok_or("--to takes github:owner/repo or gitlab:group/project")?;
    let shown = lp_surface::runs::show_run(repo, id).map_err(|e| e.to_string())?;
    if shown["state"] != "verified" {
        return Err(format!(
            "{id} is {}; only verified runs become pull requests",
            shown["state"].as_str().unwrap_or("unknown")
        ));
    }
    let people = lp_org::people::People::load(repo).map_err(|e| e.to_string())?;
    people
        .require(principal, "approver", None)
        .map_err(|e| e.to_string())?;
    let branch = format!("lp/{id}");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if push {
        if !git(&["push", "-u", "origin", &branch]) {
            return Err(format!("git push origin {branch} failed"));
        }
    } else if !git(&["ls-remote", "--exit-code", "--heads", "origin", &branch]) {
        return Err(format!(
            "{branch} is not on the remote\nnext: launchpad pr {id} --to {to} --push --as {principal}"
        ));
    }
    let packet = lp_surface::review::review_packet(repo, id).map_err(|e| e.to_string())?;
    let title = shown["title"].as_str().unwrap_or(id).to_string();
    let link = open_change(host, target, &branch, base, &title, &packet.markdown)?;
    println!("opened {link}");
    lp_org::people::record(repo, principal, "change.open", id, &link).map_err(|e| e.to_string())?;
    if let Ok(src) = std::fs::read_to_string(source_file(repo, id))
        && let Ok(src) = Source::parse(src.trim())
    {
        notify(
            &src,
            &format!(
                "Launchpad verified this work ({}) and opened {link} with its review packet. Risk: {}.",
                shown["workflow"].as_str().unwrap_or(""),
                packet.risk
            ),
            transition,
        )?;
        println!("told {}", src.work_id());
    }
    Ok(ExitCode::SUCCESS)
}
