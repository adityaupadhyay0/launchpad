#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_parallel::*;
use std::path::Path;
use std::process::Command;

fn git(r: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(r)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false"
            ])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn commit(r: &Path, files: &[&str], n: usize) {
    for f in files {
        let p = r.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!("v{n}\n")).unwrap();
    }
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", &format!("c{n}")]);
}

fn item(id: &str, text: &str) -> WorkItem {
    WorkItem {
        id: id.into(),
        title: id.into(),
        description: text.into(),
    }
}

#[test]
fn items_that_share_a_hotspot_never_run_side_by_side() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    for n in 0..40 {
        // src/main.rs and Cargo.lock change in every commit: a source hotspot and a lockfile
        let mut f = vec!["src/main.rs", "Cargo.lock", "tests/cli.rs"];
        if n % 10 == 0 {
            f.push("src/x.rs");
            f.push("src/y.rs");
        }
        commit(r, &f, n);
    }
    commit(r, &["docs/guide.txt"], 99);
    let items = vec![
        item("WI-1", "Add a command in src/main.rs; update Cargo.lock"),
        item("WI-2", "Another command, also in `src/main.rs`"),
        item("WI-3", "Improve docs/guide.txt and Cargo.lock"),
        item("WI-4", "Rework src/x.rs; add a case to tests/cli.rs"),
        item("WI-5", "More tests in tests/cli.rs"),
    ];
    let plan = plan(r, &items, 4, Vec::new()).unwrap();
    assert!(
        plan.hotspots
            .iter()
            .any(|h| h.file == "src/main.rs" && h.advice.contains("seam")),
        "{:?}",
        plan.hotspots
    );
    // co-change: x.rs always moves with y.rs
    assert!(
        plan.footprints["WI-4"].files.contains("src/y.rs"),
        "{:?}",
        plan.footprints["WI-4"]
    );
    let pair = |a: &str, b: &str| {
        plan.pairs
            .iter()
            .find(|p| p.a == a && p.b == b)
            .map(|p| p.risk)
    };
    assert_eq!(pair("WI-1", "WI-2"), Some(Risk::High));
    // a shared lockfile is not a conflict; a shared test file is a warning, not a block
    assert_eq!(pair("WI-1", "WI-3"), None);
    assert_eq!(pair("WI-4", "WI-5"), Some(Risk::Medium));
    let wave_of = |id: &str| {
        plan.waves
            .iter()
            .position(|w| w.iter().any(|x| x == id))
            .unwrap()
    };
    assert_ne!(wave_of("WI-1"), wave_of("WI-2"));
    assert_eq!(wave_of("WI-4"), wave_of("WI-5"));
    assert_eq!(plan.waves.len(), 2, "{:?}", plan.waves);
    assert!(
        plan.advice.iter().any(|a| a.contains("contract-first")),
        "{:?}",
        plan.advice
    );
    let capped = lp_parallel::plan(r, &items, 1, Vec::new()).unwrap();
    assert!(capped.waves.iter().all(|w| w.len() == 1));
    let low = lp_parallel::plan(
        r,
        &items,
        3,
        vec![Pool {
            name: "Gemini Models".into(),
            window: "weekly".into(),
            remaining_percent: Some(9),
        }],
    )
    .unwrap();
    assert!(low.advice.iter().any(|a| a.contains("quota is low")));
}
