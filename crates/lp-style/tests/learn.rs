#![allow(clippy::unwrap_used, clippy::expect_used)]

//! House style learned from a small repository whose style is known.

use std::fs;
use std::path::Path;

use lp_style::{Options, Strength, learn};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// Fourteen library modules written one way, two written the other way, and one module whose
/// format strings are evenly split.
fn sample() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "Cargo.toml", "[package]\nname = \"sample\"\n");
    write(r, "src/lib.rs", "//! Sample.\n");
    for i in 0..14 {
        write(
            r,
            &format!("src/m{i}.rs"),
            &format!(
                r#"use tracing::info;
/// Loads item {i}.
pub fn load_{i}(path: &str) -> Result<u8, LoadError> {{
    info!("loading {{path}}");
    let v = read(path).expect("file exists");
    if v.is_empty() {{
        return Err(LoadError::new("empty file"));
    }}
    Ok(v[0])
}}
#[cfg(test)]
mod tests {{
    #[test]
    fn loads_item_{i}() {{
        let x = super::load_{i}("a").unwrap();
        assert_eq!(x, 1);
    }}
}}
"#
            ),
        );
    }
    for i in 0..2 {
        write(
            r,
            &format!("src/odd{i}.rs"),
            &format!(
                r#"pub fn odd_{i}() -> u8 {{
    let v = read("x").unwrap();
    println!("{{}}", v.len());
    v[0]
}}
"#
            ),
        );
    }
    let split: String = (0..10)
        .map(|k| {
            if k % 2 == 0 {
                format!("    let a{k} = format!(\"{{}}\", {k});\n")
            } else {
                format!("    let a{k} = format!(\"{{n{k}}}\");\n")
            }
        })
        .collect();
    write(r, "src/split.rs", &format!("fn split() {{\n{split}}}\n"));
    d
}

#[test]
fn settled_conventions_carry_evidence_and_exceptions() {
    let d = sample();
    let style = learn(d.path(), &Options::default()).unwrap();
    assert_eq!(style.files_scanned, 18);
    let get = |id: &str| {
        style
            .conventions
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("{id} missing: {style:#?}"))
    };

    let docs = get("rust.public-docs");
    assert_eq!(docs.way, "documented");
    assert_eq!(docs.total, 16);
    assert_eq!(docs.strength, Strength::Strong);
    assert!(!docs.examples.is_empty() && !docs.exceptions.is_empty());
    assert!(
        docs.exceptions
            .iter()
            .all(|s| s.file.starts_with("src/odd"))
    );

    let panics = get("rust.panics");
    assert_eq!(panics.way, "expect");
    // The unwraps inside test modules are not library code.
    assert_eq!(panics.total, 16);

    let tests = get("rust.test-placement");
    assert_eq!(tests.way, "inline");
    assert_eq!(get("rust.test-names").way, "descriptive");
    assert_eq!(get("rust.fallible").way, "named");
    assert_eq!(get("rust.logging").way, "tracing");
}

#[test]
fn a_split_codebase_becomes_a_question_not_a_rule() {
    let d = sample();
    let style = learn(d.path(), &Options::default()).unwrap();
    let fmt = style
        .conventions
        .iter()
        .find(|c| c.id == "rust.format-args")
        .unwrap();
    // 14 inline (logging) + 5 inline + 2 positional (println) + 5 positional.
    assert_eq!(fmt.total, 26);
    assert_eq!(fmt.strength, Strength::Leaning);
    assert!(style.questions().count() <= 1);
    // Nothing below 70% is ever settled.
    for c in &style.conventions {
        if c.share < 0.7 {
            assert_eq!(c.strength, Strength::Question, "{c:#?}");
        }
        if c.strength == Strength::Strong {
            assert!(c.share >= 0.85 && c.total >= 12, "{c:#?}");
        }
    }
}

#[test]
fn other_languages_are_listed_not_guessed() {
    let d = sample();
    for i in 0..6 {
        write(d.path(), &format!("web/c{i}.ts"), "export const a = 1;\n");
    }
    let style = learn(d.path(), &Options::default()).unwrap();
    assert_eq!(style.languages.get("TypeScript"), Some(&6));
    assert!(
        style
            .notes
            .iter()
            .any(|n| n.contains("TypeScript (6 files)"))
    );
    assert_eq!(style.covered, vec!["Rust".to_string()]);
}

#[test]
fn a_program_crate_does_not_set_library_conventions() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "tool/src/main.rs", "fn main() {}\n");
    for i in 0..10 {
        write(
            d.path(),
            &format!("tool/src/c{i}.rs"),
            "pub fn run() { println!(\"hi\"); let a = b.unwrap(); }\n",
        );
    }
    let style = learn(d.path(), &Options::default()).unwrap();
    assert!(
        !style
            .conventions
            .iter()
            .any(|c| c.id == "rust.logging" || c.id == "rust.panics"),
        "{style:#?}"
    );
}
