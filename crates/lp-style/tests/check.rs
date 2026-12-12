#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Confirmed conventions become checks: seeded violations are caught on changed lines, old
//! code is left alone, area exceptions hold, decisions survive new proposals, and agent
//! context files keep the team's own words.

use std::fs;
use std::path::Path;
use std::process::Command;

use lp_style::check::check;
use lp_style::confirmed::{self, Conventions, Status};
use lp_style::context::{self, State};
use lp_style::{Options, learn};

fn git(root: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn documented(i: usize) -> String {
    format!(
        "/// Item {i}.\npub fn item_{i}() -> Result<u8, String> {{\n    let v = get().expect(\"value present\");\n    Ok(v)\n}}\n"
    )
}

/// A committed repository whose code documents public items, says why it panics and
/// writes lowercase messages, plus one area (`legacy`) that does not document.
fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    for i in 0..14 {
        write(r, &format!("core/src/m{i}.rs"), &documented(i));
    }
    for i in 0..9 {
        write(
            r,
            &format!("legacy/src/l{i}.rs"),
            &format!("pub fn old_{i}() -> u8 {{ {i} }}\n"),
        );
    }
    // One old exception in core that a check of changes must not flag.
    write(
        r,
        "core/src/old.rs",
        "pub fn undocumented_old() -> u8 { 1 }\n",
    );
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "start"]);
    d
}

fn confirmed(root: &Path) -> Conventions {
    let style = learn(root, &Options::default()).unwrap();
    let mut conv = confirmed::propose(&style, None);
    for r in &mut conv.rules {
        r.status = Status::Confirmed;
    }
    conv
}

#[test]
fn seeded_violations_are_caught_only_on_changed_lines() {
    let d = repo();
    let r = d.path();
    let conv = confirmed(r);
    let docs = conv
        .rules
        .iter()
        .find(|x| x.id == "rust.public-docs")
        .unwrap();
    assert_eq!(docs.way, "documented");
    assert_eq!(docs.except_areas, vec!["legacy".to_string()]);

    // Nothing changed: nothing to report, even though old exceptions exist.
    let clean = check(r, &conv, Some("HEAD")).unwrap();
    assert!(clean.violations.is_empty(), "{clean:#?}");

    // Seed three violations in an existing file and one in a new file.
    let mut m0 = fs::read_to_string(r.join("core/src/m0.rs")).unwrap();
    m0.push_str(
        "pub fn seeded() -> u8 {\n    let v = get().expect(\"Value present.\");\n    v\n}\n",
    );
    fs::write(r.join("core/src/m0.rs"), m0).unwrap();
    write(r, "core/src/new.rs", "pub fn brand_new() -> u8 { 2 }\n");
    // A change in the excepted area is not a violation.
    write(r, "legacy/src/l9.rs", "pub fn old_9() -> u8 { 9 }\n");

    let rep = check(r, &conv, Some("HEAD")).unwrap();
    let found: Vec<(&str, &str, usize)> = rep
        .violations
        .iter()
        .map(|v| (v.rule.as_str(), v.file.as_str(), v.line))
        .collect();
    assert!(
        found.contains(&("rust.public-docs", "core/src/m0.rs", 6)),
        "{found:?}"
    );
    assert!(
        found.contains(&("rust.public-docs", "core/src/new.rs", 1)),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f.0 == "rust.error-message-case" && f.2 == 7),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f.0 == "rust.error-message-end" && f.2 == 7),
        "{found:?}"
    );
    assert!(
        !found.iter().any(|f| f.1.starts_with("legacy/")),
        "{found:?}"
    );
    assert!(!found.iter().any(|f| f.1 == "core/src/old.rs"), "{found:?}");
    assert!(!rep.passed());

    // Checking every file does see the old exception.
    let all = check(r, &conv, None).unwrap();
    assert!(all.violations.iter().any(|v| v.file == "core/src/old.rs"));
}

#[test]
fn rejected_and_proposed_rules_are_never_checked() {
    let d = repo();
    let r = d.path();
    let style = learn(r, &Options::default()).unwrap();
    let mut conv = confirmed::propose(&style, None);
    write(r, "core/src/new.rs", "pub fn brand_new() -> u8 { 2 }\n");
    assert_eq!(check(r, &conv, Some("HEAD")).unwrap().rules_checked, 0);
    conv.confirm("rust.public-docs", None, &style).unwrap();
    assert_eq!(check(r, &conv, Some("HEAD")).unwrap().violations.len(), 1);
    conv.reject("rust.public-docs").unwrap();
    assert!(check(r, &conv, Some("HEAD")).unwrap().violations.is_empty());
}

#[test]
fn decisions_survive_a_new_proposal_and_drift_is_reported() {
    let d = repo();
    let r = d.path();
    let style = learn(r, &Options::default()).unwrap();
    let mut conv = confirmed::propose(&style, None);
    conv.confirm("rust.public-docs", None, &style).unwrap();
    conv.reject("rust.panics").unwrap();
    conv.save(&confirmed::confirmed_path(r)).unwrap();
    let loaded = Conventions::load(r).unwrap().unwrap();
    assert_eq!(loaded, conv);

    let again = confirmed::propose(&style, Some(&loaded));
    let status = |id: &str| again.rules.iter().find(|x| x.id == id).unwrap().status;
    assert_eq!(status("rust.public-docs"), Status::Confirmed);
    assert_eq!(status("rust.panics"), Status::Rejected);

    // The code drifts: most public items lose their docs.
    for i in 0..14 {
        write(
            r,
            &format!("core/src/m{i}.rs"),
            &format!("pub fn item_{i}() -> u8 {{ {i} }}\n"),
        );
    }
    let drifted = learn(r, &Options::default()).unwrap();
    let d = confirmed::drift(&loaded, &drifted);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].id, "rust.public-docs");
    assert!(d[0].share_now < 0.7);
}

#[test]
fn a_choice_on_a_question_must_be_a_way_the_code_uses() {
    let d = repo();
    let style = learn(d.path(), &Options::default()).unwrap();
    let mut conv = confirmed::propose(&style, None);
    let err = conv
        .confirm("rust.public-docs", Some("telepathy"), &style)
        .unwrap_err();
    assert!(err.to_string().contains("documented"), "{err}");
    conv.confirm("rust.public-docs", Some("undocumented"), &style)
        .unwrap();
    let rule = conv
        .rules
        .iter()
        .find(|x| x.id == "rust.public-docs")
        .unwrap();
    assert_eq!(rule.way, "undocumented");
    assert!(rule.except_areas.is_empty());
}

#[test]
fn context_files_keep_the_team_s_words() {
    let d = repo();
    let r = d.path();
    write(r, "AGENTS.md", "# Agents\n\nRun the linter first.\n");
    write(r, "CLAUDE.md", "@AGENTS.md\n");
    let conv = confirmed(r);
    let w = context::write(r, &conv, false).unwrap();
    assert_eq!(w.written, vec!["AGENTS.md", "CLAUDE.md"]);
    let agents = fs::read_to_string(r.join("AGENTS.md")).unwrap();
    assert!(agents.starts_with("# Agents\n\nRun the linter first.\n"));
    assert!(agents.contains("Public items have doc comments"));
    assert!(
        fs::read_to_string(r.join("CLAUDE.md"))
            .unwrap()
            .starts_with("@AGENTS.md\n")
    );
    assert!(check(r, &conv, None).unwrap().stale_context.is_empty());

    // The rules change: Launchpad's own section is stale and refreshes.
    let mut fewer = conv.clone();
    fewer.reject("rust.public-docs").unwrap();
    let rep = check(r, &fewer, None).unwrap();
    assert_eq!(rep.stale_context, vec!["AGENTS.md", "CLAUDE.md"]);

    // Someone edits inside the section: kept, not stale, not overwritten.
    let edited = agents.replace(
        "Public items have doc comments.",
        "Public items have doc comments with an example.",
    );
    fs::write(r.join("AGENTS.md"), &edited).unwrap();
    assert_eq!(context::state_of(&edited, &fewer), State::EditedByHand);
    let w = context::write(r, &fewer, false).unwrap();
    assert_eq!(w.kept, vec!["AGENTS.md"]);
    assert_eq!(fs::read_to_string(r.join("AGENTS.md")).unwrap(), edited);
    let rep = check(r, &fewer, None).unwrap();
    assert!(!rep.stale_context.contains(&"AGENTS.md".to_string()));
    assert_eq!(rep.edited_context, vec!["AGENTS.md"]);
    // Only when asked is it replaced.
    context::write(r, &fewer, true).unwrap();
    assert!(
        !fs::read_to_string(r.join("AGENTS.md"))
            .unwrap()
            .contains("with an example")
    );
}
