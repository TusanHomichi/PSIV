//! Check the shared info-string cases against both the pinned Rustdoc and the float guard.
use psiv_check::float_guard::{examples, float_sites};
use serde::Deserialize;
use std::{fs, process::Command};

#[derive(Deserialize)]
struct Case {
    info: String,
    rust: bool,
}

#[test]
fn float_guard_matches_rustdoc_info_fixture() {
    let cases: Vec<Case> = serde_json::from_str(include_str!("rustdoc_info.json")).unwrap();
    for case in cases {
        let source = format!("/// ```{}\n/// let x = 1.5;\n/// ```", case.info);
        let found: Vec<(usize, String)> = examples(&source)
            .expect("doc example scan succeeds")
            .into_iter()
            .flat_map(|example| {
                float_sites(&example.source)
                    .into_iter()
                    .map(move |(line, token)| (example.lines[line - 1], token))
            })
            .collect();
        let expected = if case.rust {
            vec![(2, "1.5".to_owned())]
        } else {
            Vec::new()
        };
        assert_eq!(found, expected, "info {:?}", case.info);
    }
}

#[test]
fn info_string_fixture_agrees_with_rustdoc() {
    let cases: Vec<Case> = serde_json::from_str(include_str!("rustdoc_info.json")).unwrap();
    let root = psiv_testkit::scratch_dir("float-rustdoc");
    let source = root.join("examples").with_extension("rs");
    let mut text = String::new();
    for (index, case) in cases.iter().enumerate() {
        text.push_str(&format!(
            "/// ```{}\n/// let x = 1.5;\n/// ```\npub fn case_{index:03}() {{}}\n\n",
            case.info
        ));
    }
    fs::write(&source, text).unwrap();
    let output = Command::new(std::env::var_os("RUSTDOC").unwrap_or_else(|| "rustdoc".into()))
        .args(["--test", "--edition", "2024"])
        .arg(&source)
        .arg("--test-args=--list")
        .output()
        .unwrap();
    // This directory was freshly created for this test; no repository inputs.
    assert!(
        output.status.success(),
        "Rustdoc failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listed = String::from_utf8(output.stdout).unwrap();
    for (index, case) in cases.iter().enumerate() {
        let name = format!("case_{index:03} (line ");
        assert_eq!(
            listed.contains(&name),
            case.rust,
            "info {:?}; Rustdoc listing:\n{listed}",
            case.info
        );
    }
}
