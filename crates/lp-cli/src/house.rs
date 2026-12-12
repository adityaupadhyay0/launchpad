//! `launchpad conventions`: the house style, learned from the code. Settled conventions come
//! first with a place to see each one; where the code disagrees with itself, Launchpad asks
//! instead of guessing.

use std::path::Path;
use std::process::ExitCode;

use lp_style::confirmed::{self, Conventions, Status};
use lp_style::{Convention, HouseStyle, Strength};

use crate::orgmodel::Paint;

/// What the person asked `launchpad conventions` to do.
pub struct Request {
    pub all: bool,
    pub propose: bool,
    pub confirm: Vec<String>,
    pub reject: Vec<String>,
    pub confirm_settled: bool,
    pub check: bool,
    /// `None` checks every file.
    pub base: Option<String>,
    pub write_context: bool,
    /// With write_context: replace a section someone edited by hand.
    pub force: bool,
    pub replay: Option<usize>,
    pub adopt_hand_edits: bool,
}

pub fn run_conventions(repo: &Path, req: &Request, json: bool) -> Result<ExitCode, String> {
    let paint = Paint::new();
    if req.check {
        return run_check(repo, req.base.as_deref(), json, &paint);
    }
    if let Some(n) = req.replay {
        let conv = Conventions::load(repo)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "nothing confirmed to replay: confirm conventions first".to_string())?;
        let r = lp_style::replay::replay(repo, &conv, n);
        if json {
            crate::print_json(&serde_json::to_value(&r).map_err(|e| e.to_string())?)?;
        } else {
            println!(
                "{}  {}",
                paint.head("REPLAY"),
                paint.dim(&format!(
                    "the confirmed rules over the last {} commits, as they were written",
                    r.commits_examined
                ))
            );
            println!(
                "  would have stopped {} of {} commits · {} tokens",
                r.commits_stopped, r.commits_examined, r.tokens
            );
            for rule in &r.rules {
                println!(
                    "  {:<28} caught {} commit{}, {} place{}",
                    rule.rule,
                    rule.commits_caught,
                    if rule.commits_caught == 1 { "" } else { "s" },
                    rule.places,
                    if rule.places == 1 { "" } else { "s" }
                );
            }
            let silent: Vec<String> = conv
                .confirmed()
                .map(|x| x.id.clone())
                .chain(conv.confirmed_custom().map(|x| x.id.clone()))
                .filter(|id| {
                    !r.rules
                        .iter()
                        .any(|x| &x.rule == id && x.commits_caught > 0)
                })
                .collect();
            if !silent.is_empty() {
                println!(
                    "\n  {}",
                    paint.dim(&format!(
                        "Never caught anything in these commits: {}. Either the team already follows them, or they are doing nothing; retire one with `launchpad conventions --reject <id>`.",
                        silent.join(", ")
                    ))
                );
            }
            for c in r.commits.iter().filter(|c| !c.caught.is_empty()).take(10) {
                println!(
                    "    {} {}  {}",
                    c.sha,
                    c.subject,
                    paint.dim(&c.caught.join(", "))
                );
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    if req.adopt_hand_edits {
        return adopt_hand_edits(repo, &paint);
    }
    let style = lp_style::learn(repo, &lp_style::Options::default()).map_err(|e| e.to_string())?;
    let existing = Conventions::load(repo).map_err(|e| e.to_string())?;
    if !json && let Some(conv) = &existing {
        let lines = lp_style::context::hand_lines(repo, conv);
        let checkable = lines.iter().filter(|l| l.correction.is_some()).count();
        if checkable > 0 {
            for l in lines.iter().filter(|l| l.correction.is_some()) {
                println!(
                    "{} {}: someone wrote \"{}\"",
                    paint.warn("✎"),
                    l.file,
                    l.line
                );
            }
            println!(
                "  {}\n",
                paint.dim(
                    "Make these checked on every change: `launchpad conventions --adopt-hand-edits`"
                )
            );
        }
    }

    let deciding = req.confirm_settled || !req.confirm.is_empty() || !req.reject.is_empty();
    if req.propose {
        let proposal = confirmed::propose(&style, existing.as_ref());
        let path = confirmed::proposed_path(repo);
        proposal.save(&path).map_err(|e| e.to_string())?;
        println!(
            "Proposed {} conventions in {}. Nothing is checked until someone confirms.",
            proposal.rules.len(),
            confirmed::PROPOSED_FILE
        );
    }
    if deciding || req.write_context {
        let mut conv = confirmed::propose(&style, existing.as_ref());
        let mut said = Vec::new();
        if req.confirm_settled {
            let n = confirmed::confirm_settled(&mut conv, &style);
            said.push(format!("confirmed {n} settled conventions"));
        }
        for c in &req.confirm {
            let (id, way) = match c.split_once('=') {
                Some((i, w)) => (i, Some(w)),
                None => (c.as_str(), None),
            };
            conv.confirm(id, way, &style).map_err(|e| e.to_string())?;
            said.push(format!("confirmed {id}"));
        }
        for id in &req.reject {
            conv.reject(id).map_err(|e| e.to_string())?;
            said.push(format!("rejected {id}"));
        }
        if deciding {
            conv.save(&confirmed::confirmed_path(repo))
                .map_err(|e| e.to_string())?;
            lp_orch::record::append(
                repo,
                &lp_orch::record::who(repo),
                "conventions.decide",
                serde_json::json!({
                    "confirmed": req.confirm,
                    "rejected": req.reject,
                    "confirm_settled": req.confirm_settled,
                }),
            )
            .map_err(|e| e.to_string())?;
        }
        // Generated sections follow the decisions: refresh the ones that exist, create them
        // only when asked.
        let written = if req.write_context {
            lp_style::context::write(repo, &conv, req.force).map_err(|e| e.to_string())?
        } else {
            refresh_context(repo, &conv)?
        };
        if !json {
            if !said.is_empty() {
                println!("{} {}", paint.good("✓"), capitalise(&said.join(", ")));
                println!(
                    "  {} conventions confirmed in {}",
                    conv.confirmed().count(),
                    confirmed::CONFIRMED_FILE
                );
            }
            for f in &written.written {
                println!("  {} house style written to {f}", paint.good("✓"));
            }
            let kept_now: Vec<String> = lp_style::context::states(repo, &conv)
                .into_iter()
                .filter(|(f, st)| {
                    *st == lp_style::context::State::EditedByHand && !written.kept.contains(f)
                })
                .map(|(f, _)| f)
                .collect();
            if deciding {
                for f in &kept_now {
                    println!(
                        "  {} {f}: kept as edited by hand, so it does not show this decision. \
                         `--write-context --force` rewrites it.",
                        paint.warn("!")
                    );
                }
            }
            for f in &written.kept {
                println!(
                    "  {} {f}: the house style section was edited by hand, so it was kept. \
                     `--write-context --force` replaces it.",
                    paint.warn("!")
                );
            }
        } else {
            crate::print_json(&serde_json::json!({
                "confirmed": conv.confirmed().count(),
                "conventions": conv,
                "context_written": written,
            }))?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    if req.propose {
        return Ok(ExitCode::SUCCESS);
    }
    if json {
        let drift = existing
            .as_ref()
            .map(|c| confirmed::drift(c, &style))
            .unwrap_or_default();
        let value = serde_json::json!({
            "style": style,
            "confirmed": existing,
            "drift": drift,
        });
        crate::print_json(&value)?;
        return Ok(ExitCode::SUCCESS);
    }
    print!(
        "{}",
        render(&style, existing.as_ref(), &repo_name(repo), req.all, &paint)
    );
    Ok(ExitCode::SUCCESS)
}

/// Refresh sections Launchpad wrote and the rules have outgrown; hand-edited ones are kept.
fn refresh_context(repo: &Path, conv: &Conventions) -> Result<lp_style::context::Written, String> {
    if lp_style::context::stale(repo, conv).is_empty() {
        return Ok(lp_style::context::Written::default());
    }
    lp_style::context::write(repo, conv, false).map_err(|e| e.to_string())
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn run_check(
    repo: &Path,
    base: Option<&str>,
    json: bool,
    paint: &Paint,
) -> Result<ExitCode, String> {
    let Some(conv) = Conventions::load(repo).map_err(|e| e.to_string())? else {
        if json {
            crate::print_json(&serde_json::json!({"error": "no confirmed conventions"}))?;
        } else {
            println!(
                "No confirmed conventions yet. Run `launchpad conventions` to see the house style, \
                 then `--confirm-settled` or `--confirm <id>`."
            );
        }
        return Ok(ExitCode::from(2));
    };
    let report = lp_style::check::check(repo, &conv, base).map_err(|e| e.to_string())?;
    if let Some(b) = base
        && let Ok(o) = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["rev-parse", "--verify", b])
            .output()
        && o.status.success()
    {
        lp_orch::measures::record_check(
            repo,
            String::from_utf8_lossy(&o.stdout).trim(),
            report.passed(),
            report.rules_checked,
        );
    }
    if json {
        crate::print_json(&serde_json::to_value(&report).map_err(|e| e.to_string())?)?;
    } else {
        println!(
            "{}  {}",
            paint.head("HOUSE STYLE CHECK"),
            paint.dim(&format!(
                "{} rules, {} files, {}",
                report.rules_checked, report.files_checked, report.scope
            ))
        );
        if report.passed() {
            println!("{} Follows the house style.", paint.good("✓"));
        }
        let mut last = String::new();
        for v in &report.violations {
            if v.rule != last {
                println!("\n{} {}", paint.warn("✗"), v.expected);
                last.clone_from(&v.rule);
            }
            println!("    {}:{}  {}", v.file, v.line, paint.dim(&v.text));
        }
        for f in &report.edited_context {
            println!(
                "\n{} {f}: the house style section was edited by hand; it is kept as the team wrote it.",
                paint.dim("·")
            );
        }
        for f in &report.stale_context {
            println!(
                "\n{} {f}: the house style section is out of date. Run `launchpad conventions --write-context`.",
                paint.warn("✗")
            );
        }
    }
    Ok(if report.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn repo_name(repo: &Path) -> String {
    std::fs::canonicalize(repo)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| repo.display().to_string())
}

fn render(
    style: &HouseStyle,
    existing: Option<&Conventions>,
    name: &str,
    all: bool,
    paint: &Paint,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}\n",
        paint.head("HOUSE STYLE"),
        paint.dim(&format!(
            "learned from {} Rust files in {name}",
            style.files_scanned
        ))
    ));
    if style.conventions.is_empty() {
        out.push_str("\nNo conventions found yet: there is too little Rust code to count.\n");
    }
    let groups = [
        (Strength::Strong, "SETTLED", "the code agrees with itself"),
        (Strength::Leaning, "LEANING", "most of the code agrees"),
        (
            Strength::Question,
            "QUESTIONS",
            "the code disagrees with itself: which way is deliberate?",
        ),
    ];
    for (strength, title, sub) in groups {
        let items: Vec<&Convention> = style
            .conventions
            .iter()
            .filter(|c| c.strength == strength)
            .collect();
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("\n{}  {}\n", paint.head(title), paint.dim(sub)));
        for c in items {
            let status = existing
                .and_then(|e| e.rules.iter().find(|r| r.id == c.id))
                .map(|r| r.status);
            out.push_str(&convention(c, status, all, paint));
        }
    }
    if let Some(e) = existing {
        for d in confirmed::drift(e, style) {
            out.push_str(&format!(
                "\n{} {}: confirmed at {:.0}%, now {:.0}% of the code follows it. Keep it, or reject it?\n",
                paint.warn("!"),
                d.id,
                d.share_then * 100.0,
                d.share_now * 100.0
            ));
        }
    }
    let next = match existing {
        None => {
            "Next: `--confirm-settled` to agree with what the code already does, or `--confirm <id>` one by one."
        }
        Some(_) => {
            "Check a change with `--check`; put the style where agents read it with `--write-context`."
        }
    };
    out.push_str(&format!("\n{}\n", paint.dim(next)));
    if !style.notes.is_empty() {
        out.push('\n');
        for n in &style.notes {
            out.push_str(&format!("{}\n", paint.dim(n)));
        }
    }
    out.push_str(&format!(
        "\n{}\n",
        paint.dim(
            "Counted from the code, not guessed. --all shows every example; --json for tools."
        )
    ));
    out
}

fn convention(c: &Convention, status: Option<Status>, all: bool, paint: &Paint) -> String {
    let mut out = String::new();
    let pct = format!("{:.0}%", c.share * 100.0);
    let mark = match c.strength {
        Strength::Strong => paint.good("✓"),
        Strength::Leaning => paint.warn("~"),
        Strength::Question => paint.warn("?"),
    };
    if c.strength == Strength::Question {
        let ways: Vec<String> = c
            .ways
            .iter()
            .take(3)
            .map(|w| {
                format!(
                    "{} ({:.0}%)",
                    w.statement,
                    w.count as f64 * 100.0 / c.total as f64
                )
            })
            .collect();
        out.push_str(&format!("  {mark} {}: {} places\n", c.title, c.total));
        for w in ways {
            out.push_str(&format!("      {w}\n"));
        }
    } else {
        out.push_str(&format!(
            "  {mark} {}  {}{}\n",
            c.statement,
            paint.dim(&format!("{pct} of {}", c.total)),
            match status {
                Some(Status::Confirmed) => format!("  {}", paint.good("confirmed")),
                Some(Status::Rejected) => format!("  {}", paint.dim("rejected")),
                _ => String::new(),
            }
        ));
    }
    let n = if all { usize::MAX } else { 1 };
    for s in c.examples.iter().take(n) {
        out.push_str(&format!(
            "      {} {}:{}  {}\n",
            paint.dim("e.g."),
            s.file,
            s.line,
            paint.dim(&s.text)
        ));
    }
    if c.strength != Strength::Question {
        let others = c.total - c.count;
        if others > 0 {
            if let Some(s) = c.exceptions.first() {
                out.push_str(&format!(
                    "      {} {}:{}\n",
                    paint.dim(&format!(
                        "{others} {}, e.g.",
                        if others == 1 {
                            "exception"
                        } else {
                            "exceptions"
                        }
                    )),
                    s.file,
                    s.line
                ));
            }
        }
    }
    for a in &c.areas {
        let statement = c
            .ways
            .iter()
            .find(|w| w.id == a.way)
            .map_or(a.way.as_str(), |w| w.statement.as_str());
        out.push_str(&format!(
            "      {} {}: {} ({:.0}% of {})\n",
            paint.dim("differs in"),
            a.area,
            statement,
            a.share * 100.0,
            a.count
        ));
    }
    out
}

/// Lines written by hand in a house-style section that name code to avoid become custom
/// rules, checked on every change and recorded as a decision. The hand edit stays as written.
fn adopt_hand_edits(repo: &Path, paint: &Paint) -> Result<ExitCode, String> {
    let mut conv = Conventions::load(repo)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "nothing confirmed yet: run `launchpad conventions` first".to_string())?;
    let mut adopted = Vec::new();
    let mut skipped = Vec::new();
    for l in lp_style::context::hand_lines(repo, &conv) {
        match l.correction {
            Some((avoid, prefer)) => {
                let id = confirmed::custom_id(&avoid);
                conv.add_custom(confirmed::CustomRule {
                    id: id.clone(),
                    forbid: avoid,
                    prefer,
                    message: l.line.trim_end_matches('.').to_string(),
                    status: confirmed::Status::Confirmed,
                    paths: Vec::new(),
                    source: Some(format!("written by hand in {}", l.file)),
                });
                adopted.push((id, l.file));
            }
            None => skipped.push(l),
        }
    }
    if adopted.is_empty() {
        println!("No hand-written line names code to avoid, so there is nothing to check.");
    } else {
        conv.save(&confirmed::confirmed_path(repo))
            .map_err(|e| e.to_string())?;
        lp_orch::record::append(
            repo,
            &lp_orch::record::who(repo),
            "conventions.adopt_hand_edits",
            serde_json::json!({ "rules": adopted.iter().map(|(id, f)| serde_json::json!({"id": id, "from": f})).collect::<Vec<_>>() }),
        )
        .map_err(|e| e.to_string())?;
        for (id, f) in &adopted {
            println!(
                "{} {id} from {f} is now checked on every change",
                paint.good("✓")
            );
        }
    }
    for l in skipped {
        println!(
            "  {}",
            paint.dim(&format!(
                "{}: \"{}\" names no code to check; it stays guidance for agents",
                l.file, l.line
            ))
        );
    }
    Ok(ExitCode::SUCCESS)
}
