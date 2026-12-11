#![allow(clippy::unwrap_used, clippy::expect_used)]

use lp_repo::*;
use std::fs;
use std::path::Path;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

#[test]
fn languages_by_extension() {
    assert_eq!(language_of("src/main.rs"), Some("Rust"));
    assert_eq!(language_of("a/b/App.TSX"), Some("TypeScript"));
    assert_eq!(language_of("x.hpp"), Some("C++"));
    assert_eq!(language_of("build.gradle.kts"), Some("Kotlin"));
    assert_eq!(language_of("README.md"), Some("Markdown"));
    assert_eq!(language_of("Makefile"), None);
    assert_eq!(language_of("image.png"), None);
}

#[test]
fn test_paths() {
    for p in [
        "tests/a.rs",
        "crates/x/tests/it.rs",
        "src/__tests__/a.js",
        "spec/models/user_spec.rb",
        "pkg/foo_test.go",
        "test_api.py",
        "src/app.test.ts",
        "web/x.spec.js",
        "test/Foo.java",
    ] {
        assert!(is_test_path(p), "{p}");
    }
    for p in [
        "src/main.rs",
        "src/testing.rs",
        "contest/a.py",
        "latest/x.go",
        "src/attest.rs",
    ] {
        assert!(!is_test_path(p), "{p}");
    }
}

fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
    write(
        r,
        "crates/alpha/Cargo.toml",
        "[package]\nname = \"alpha-core\"\nversion = \"0.1.0\"\n",
    );
    write(r, "crates/alpha/src/lib.rs", "pub fn a() {}\n");
    write(r, "crates/alpha/tests/a.rs", "#[test] fn t() {}\n");
    write(
        r,
        "web/package.json",
        "{\"name\": \"@acme/web\", \"scripts\": {\"test\": \"jest\"}}",
    );
    write(r, "web/src/app.ts", "export const x = 1;\n");
    write(r, "web/src/app.test.ts", "test('x', () => {});\n");
    write(
        r,
        "tools/pyproject.toml",
        "[project]\nname = \"acme-tools\"\n",
    );
    write(r, "tools/acme/cli.py", "print('hi')\n");
    write(r, "svc/go.mod", "module github.com/acme/svc\n\ngo 1.22\n");
    write(r, "svc/main.go", "package main\n");
    write(
        r,
        "Makefile",
        "build:\n\tcargo build\ntest:\n\tcargo test\n",
    );
    write(
        r,
        ".github/CODEOWNERS",
        "# owners\n* @acme/core\n*.ts @acme/web\n/crates/ @acme/rust\ndocs/ @acme/docs\nweb/src/app.ts @alice\nlonely\n",
    );
    write(r, "node_modules/left-pad/index.js", "module.exports = 1;\n");
    write(r, "target/debug/junk.rs", "fn junk() {}\n");
    write(r, ".git/HEAD", "ref: refs/heads/main\n");
    write(r, "docs/guide/intro.md", "# Intro\n");
    d
}

#[test]
fn scan_builds_model() {
    let d = fixture();
    let m = scan(d.path()).unwrap();

    let paths: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.windows(2).all(|w| w[0] < w[1]), "sorted");
    assert!(paths.contains(&"crates/alpha/src/lib.rs"));
    assert!(!paths.iter().any(|p| p.starts_with("node_modules")
        || p.starts_with("target")
        || p.starts_with(".git/")));
    let lib = m
        .files
        .iter()
        .find(|f| f.path == "crates/alpha/src/lib.rs")
        .unwrap();
    assert_eq!(lib.bytes, 14);
    assert_eq!(lib.language.as_deref(), Some("Rust"));
    assert!(!lib.is_test);
    assert_eq!(m.test_file_count(), 2);

    let rust = m.languages.iter().find(|l| l.language == "Rust").unwrap();
    assert_eq!(rust.files, 2);
    assert!(
        m.languages.windows(2).all(|w| w[0].bytes > w[1].bytes
            || (w[0].bytes == w[1].bytes && w[0].language < w[1].language))
    );

    let mods: Vec<(&str, &str, ModuleKind)> = m
        .modules
        .iter()
        .map(|x| (x.name.as_str(), x.path.as_str(), x.kind))
        .collect();
    assert_eq!(
        mods,
        vec![
            ("alpha-core", "crates/alpha", ModuleKind::Cargo),
            ("github.com/acme/svc", "svc", ModuleKind::Go),
            ("acme-tools", "tools", ModuleKind::Python),
            ("@acme/web", "web", ModuleKind::Npm),
        ]
    );

    assert_eq!(
        m.commands.build,
        vec!["cargo build --workspace", "make build"]
    );
    assert_eq!(m.commands.test, vec!["cargo test --workspace", "make test"]);

    assert_eq!(m.owners_file.as_deref(), Some(".github/CODEOWNERS"));
    assert_eq!(m.owners.len(), 5, "comment and owner-less lines skipped");
}

#[test]
fn owners_last_match_wins() {
    let d = fixture();
    let m = scan(d.path()).unwrap();
    assert_eq!(m.owners_for("README.md"), vec!["@acme/core"]);
    assert_eq!(m.owners_for("web/src/other.ts"), vec!["@acme/web"]);
    assert_eq!(m.owners_for("web/src/app.ts"), vec!["@alice"]);
    assert_eq!(m.owners_for("crates/alpha/src/lib.rs"), vec!["@acme/rust"]);
    assert_eq!(
        m.owners_for("x/crates/y.rs"),
        vec!["@acme/core"],
        "/crates/ is anchored"
    );
    assert_eq!(
        m.owners_for("site/docs/a.md"),
        vec!["@acme/docs"],
        "docs/ matches at any depth"
    );
}

#[test]
fn root_package_json_commands_and_names() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "package.json",
        "{\"scripts\": {\"build\": \"tsc\", \"test\": \"vitest\"}}",
    );
    write(d.path(), "pytest.ini", "[pytest]\n");
    let m = scan(d.path()).unwrap();
    assert_eq!(m.commands.build, vec!["npm run build"]);
    assert_eq!(m.commands.test, vec!["npm test", "pytest"]);
    let root_name = d
        .path()
        .canonicalize()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert_eq!(
        m.modules,
        vec![Module {
            name: root_name,
            path: ".".into(),
            kind: ModuleKind::Npm
        }]
    );
    assert!(m.owners.is_empty() && m.owners_file.is_none());
    assert!(m.owners_for("anything").is_empty());
}

#[test]
fn scan_is_read_only_and_rejects_files() {
    let d = fixture();
    let before = listing(d.path());
    scan(d.path()).unwrap();
    assert_eq!(listing(d.path()), before);
    assert!(matches!(
        scan(&d.path().join("Makefile")),
        Err(RepoError::NotADirectory(_))
    ));
}

/// Files only: (path, size, modified). Directory timestamps are not compared because
/// Windows updates them lazily, independent of anything the scan does.
fn listing(root: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(&dir).unwrap() {
            let e = e.unwrap();
            let md = e.metadata().unwrap();
            if md.is_dir() {
                stack.push(e.path());
                out.push((e.path().display().to_string(), 0, std::time::UNIX_EPOCH));
            } else {
                out.push((
                    e.path().display().to_string(),
                    md.len(),
                    md.modified().unwrap(),
                ));
            }
        }
    }
    out.sort();
    out
}
