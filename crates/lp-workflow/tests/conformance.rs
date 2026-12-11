#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The reference test suite (LANG-08): Launchpad must pass its own conformance cases.

#[test]
fn launchpad_passes_the_reference_suite() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("cases.json")).unwrap()).unwrap();
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path().join(".launchpad/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(root.join("cases")).unwrap().flatten() {
        std::fs::copy(e.path(), dir.join(e.file_name())).unwrap();
    }
    let cases = manifest["cases"].as_array().unwrap();
    assert!(cases.len() >= 15);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let got = lp_workflow::find(repo.path(), name);
        if case["valid"] == true {
            let wf = got.unwrap_or_else(|e| panic!("{name}: {e}"));
            let ids: Vec<&str> = wf.stages.iter().map(|s| s.id.as_str()).collect();
            let want: Vec<&str> = case["stages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            assert_eq!(ids, want, "{name}");
            if let Some(promises) = case["promises"].as_array() {
                for (st, p) in wf.stages.iter().zip(promises) {
                    assert_eq!(
                        lp_workflow::stage_promise(st),
                        p.as_str().unwrap(),
                        "{name}"
                    );
                }
            }
        } else {
            let err = got
                .err()
                .unwrap_or_else(|| panic!("{name} must be refused"))
                .to_string();
            let want = case["error"].as_str().unwrap();
            assert!(err.contains(want), "{name}: {err} should contain {want}");
        }
    }
}
