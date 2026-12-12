#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Contract for `launchpad conventions`: learn the house style, decide, check changes
//! (exit 1 when a change does it differently, 2 when nothing is confirmed), and write the
//! style where agents read it without touching the team's own words.

use std::path::Path;
use std::process::{Command, Output};

fn lp(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_launchpad"))
        .args(args)
        .env("LAUNCHPAD_COLOR", "never")
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn git(r: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(r)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    for i in 0..14 {
        let p = r.join(format!("src/m{i}.rs"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            format!("/// Item {i}.\npub fn item_{i}() -> u8 {{ {i} }}\n"),
        )
        .unwrap();
    }
    std::fs::write(r.join("AGENTS.md"), "# Agents\n\nOur notes.\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "start"]);
    d
}

#[test]
fn learn_decide_check_and_write_context() {
    let d = repo();
    let r = d.path().to_str().unwrap();

    let o = lp(&["conventions", "--repo", r]);
    assert!(o.status.success(), "{}", text(&o));
    let t = text(&o);
    assert!(t.contains("HOUSE STYLE"), "{t}");
    assert!(t.contains("Public items have doc comments"), "{t}");
    assert!(t.contains("--confirm-settled"), "{t}");

    // Nothing confirmed yet: the check says so and exits 2.
    let o = lp(&["conventions", "--repo", r, "--check"]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));

    let o = lp(&[
        "conventions",
        "--repo",
        r,
        "--confirm-settled",
        "--write-context",
    ]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(d.path().join(".launchpad/conventions.toml").exists());
    let agents = std::fs::read_to_string(d.path().join("AGENTS.md")).unwrap();
    assert!(agents.starts_with("# Agents\n\nOur notes.\n"), "{agents}");
    assert!(agents.contains("## House style"), "{agents}");

    let o = lp(&["conventions", "--repo", r, "--check"]);
    assert!(o.status.success(), "{}", text(&o));

    std::fs::write(
        d.path().join("src/new.rs"),
        "pub fn undocumented() -> u8 { 1 }\n",
    )
    .unwrap();
    let o = lp(&["conventions", "--repo", r, "--check"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("src/new.rs:1"), "{}", text(&o));

    let o = lp(&["--json", "conventions", "--repo", r, "--check"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["violations"][0]["rule"], "rust.public-docs", "{v}");

    // A rejected rule stops being checked, and the generated section follows the decision.
    let o = lp(&["conventions", "--repo", r, "--reject", "rust.public-docs"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = lp(&["conventions", "--repo", r, "--check"]);
    assert!(o.status.success(), "{}", text(&o));
    let agents = std::fs::read_to_string(d.path().join("AGENTS.md")).unwrap();
    assert!(
        !agents.contains("Public items have doc comments"),
        "{agents}"
    );

    // An unknown id is an error, not a silent no-op.
    let o = lp(&["conventions", "--repo", r, "--confirm", "rust.nonsense"]);
    assert!(!o.status.success());
}

#[test]
fn skills_get_the_section_and_hand_edits_become_rules() {
    let d = repo();
    let r = d.path().to_str().unwrap();
    let skill = d.path().join(".claude/skills/review/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(&skill, "---\nname: review\n---\n\nReview carefully.\n").unwrap();

    let o = lp(&[
        "conventions",
        "--repo",
        r,
        "--confirm-settled",
        "--write-context",
    ]);
    assert!(o.status.success(), "{}", text(&o));
    let s = std::fs::read_to_string(&skill).unwrap();
    assert!(s.starts_with("---\nname: review\n---"), "{s}");
    assert!(s.contains("launchpad:house-style:start"), "{s}");
    assert!(s.contains("Review carefully."), "{s}");

    // Someone adds a line by hand inside the section.
    let a = d.path().join("AGENTS.md");
    let t = std::fs::read_to_string(&a).unwrap().replace(
        "<!-- launchpad:house-style:end -->",
        "- Never call `dbg!` in library code.\n<!-- launchpad:house-style:end -->",
    );
    std::fs::write(&a, t).unwrap();
    let o = lp(&["conventions", "--repo", r]);
    assert!(text(&o).contains("someone wrote"), "{}", text(&o));

    let o = lp(&["conventions", "--repo", r, "--adopt-hand-edits"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("now checked on every change"),
        "{}",
        text(&o)
    );
    std::fs::write(
        d.path().join("src/m0.rs"),
        "/// Item 0.\npub fn item_0() -> u8 { dbg!(0) }\n",
    )
    .unwrap();
    let o = lp(&["conventions", "--repo", r, "--check"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    // The hand edit is still there, as written.
    assert!(
        std::fs::read_to_string(&a)
            .unwrap()
            .contains("Never call `dbg!`")
    );

    let o = lp(&["conventions", "--repo", r, "--replay", "5"]);
    assert!(text(&o).contains("Never caught anything"), "{}", text(&o));
}
