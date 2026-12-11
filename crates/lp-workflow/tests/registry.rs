#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_workflow::registry;
use std::process::Command;

const PACK: &str = "schema = 1\nname = \"careful\"\ntitle = \"Careful\"\nversion = \"1.0.0\"\nprinciple = \"Lint, then verify.\"\nharness = \"standard\"\n\n[[stages]]\nid = \"lint\"\ninstruction = \"Fix whatever the linter reports.\"\nscope = \"any\"\ncheck = \"command\"\ncommand = \"cargo clippy\"\n\n[[stages]]\nid = \"finish\"\ninstruction = \"Finish the change; keep tests green.\"\nscope = \"any\"\ncheck = \"tests_pass\"\n";

fn git(dir: &std::path::Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn packs_are_published_immutable_checked_and_scored() {
    let d = tempfile::tempdir().unwrap();
    let index = d.path().join("index");
    std::fs::create_dir_all(&index).unwrap();
    git(&index, &["init", "-q", "-b", "main"]);

    assert_eq!(
        registry::publish(&index, PACK, None, None).unwrap(),
        "careful@1.0.0"
    );
    assert!(
        registry::publish(&index, PACK, None, None)
            .unwrap_err()
            .contains("already published")
    );
    let idx = registry::Index::load(&index).unwrap();
    let v = &idx.packs["careful"]["1.0.0"];
    assert_eq!(v.commands, vec!["cargo clippy"]);
    assert!(v.sentence.starts_with("Careful"));

    let c = registry::check(&index, "careful", "1.0.0", None).unwrap();
    assert_eq!(c.workflow.name, "careful");
    assert!(
        registry::check(&index, "careful", "2.0.0", None)
            .unwrap_err()
            .contains("versions: 1.0.0")
    );

    // Tampering is caught.
    std::fs::write(
        index.join("packs/careful/1.0.0.toml"),
        PACK.replace("Lint, then", "Skip"),
    )
    .unwrap();
    assert!(
        registry::check(&index, "careful", "1.0.0", None)
            .unwrap_err()
            .contains("hash")
    );
    std::fs::write(index.join("packs/careful/1.0.0.toml"), PACK).unwrap();

    // Unsigned packs are refused where signatures are required.
    let signers = d.path().join("allowed_signers");
    std::fs::write(&signers, "").unwrap();
    assert!(
        registry::check(&index, "careful", "1.0.0", Some(&signers))
            .unwrap_err()
            .contains("not signed")
    );

    // Measured listings: scorecards from several teams add up.
    for (from, runs, ok) in [("payments", 10, 9), ("web", 30, 21)] {
        registry::add_score(
            &index,
            "careful",
            "1.0.0",
            registry::Score {
                from: from.into(),
                runs,
                verified: ok,
                first_try: ok - 1,
                mean_tokens: 1000,
            },
        )
        .unwrap();
    }
    let idx = registry::Index::load(&index).unwrap();
    let t = registry::total(&idx.packs["careful"]["1.0.0"].scores);
    assert_eq!((t.runs, t.verified, t.mean_tokens), (40, 30, 1000));

    // A remote index is fetched by cloning.
    let fetched = registry::fetch(&format!(
        "file://{}",
        index.display().to_string().replace('\\', "/")
    ))
    .unwrap();
    assert!(fetched.dir.join("index.json").is_file());
}

#[test]
fn signed_packs_verify_against_the_allowed_signers() {
    if Command::new("ssh-keygen").arg("-?").output().is_err() {
        return; // no OpenSSH here
    }
    let d = tempfile::tempdir().unwrap();
    let key = d.path().join("key");
    assert!(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "asha", "-f"])
            .arg(&key)
            .status()
            .unwrap()
            .success()
    );
    let index = d.path().join("index");
    std::fs::create_dir_all(&index).unwrap();
    registry::publish(&index, PACK, Some(&key), Some("asha@example.com")).unwrap();
    let pubkey = std::fs::read_to_string(d.path().join("key.pub")).unwrap();
    let signers = d.path().join("allowed_signers");
    std::fs::write(&signers, format!("asha@example.com {pubkey}")).unwrap();
    registry::check(&index, "careful", "1.0.0", Some(&signers)).unwrap();
    let other = d.path().join("other_signers");
    std::fs::write(&other, format!("someone@example.com {pubkey}")).unwrap();
    assert!(registry::check(&index, "careful", "1.0.0", Some(&other)).is_err());
}
