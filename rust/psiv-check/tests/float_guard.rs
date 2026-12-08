//! Regression controls and CLI coverage for the source-level float guard
//! (`psiv-check float` / `psiv-check float --json`).

mod common;

use std::io::Write as _;
use std::process::{Command, Stdio};

use psiv_check::float_guard::{CRATES, examples, float_sites, scan};

fn doc_sites(source: &str) -> Vec<(usize, String)> {
    examples(source)
        .expect("doc example scan succeeds")
        .into_iter()
        .flat_map(|example| {
            float_sites(&example.source)
                .into_iter()
                .map(move |(line, token)| (example.lines[line - 1], token))
        })
        .collect()
}

fn line_doc(code: &str, fence: &str, close: &str, prefix: &str) -> String {
    std::iter::once(fence)
        .chain(code.lines())
        .chain(std::iter::once(close))
        .map(|row| format!("{prefix}{row}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_contexts(repo_label: &str, code: &str, expected_per_file: usize) {
    let repo = common::Repo::plain(repo_label);
    let unit = format!("#[test]\nfn test() {{\n{code}\n}}");
    let docs = format!(
        "{}\nfn documented() {{}}",
        line_doc(code, "```rust", "```", "/// ")
    );
    for crate_name in CRATES {
        for (dir, stem, body) in [
            ("src", "lib", code),
            ("src", "unit", &unit),
            ("tests", "integration", &unit),
            ("src", "docs", &docs),
        ] {
            let rel = format!("rust/{crate_name}/{dir}/{stem}.rs");
            repo.write(&rel, body);
        }
    }
    let found = scan(&repo.root).expect("scan succeeds");
    assert_eq!(found.len(), CRATES.len() * 4 * expected_per_file);
}

#[test]
fn retail_crates_and_cli_pass_float_guard() {
    let root = psiv_testkit::repo_root();
    for crate_name in CRATES {
        assert!(
            root.join("rust")
                .join(crate_name)
                .join("src/lib.rs")
                .is_file()
        );
    }
    assert!(scan(&root).expect("scan succeeds").is_empty());
    let Some(checkout) = common::own_checkout() else {
        return;
    };
    let run = common::run_own(&checkout, &["float"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(
        run.has("float guard: 3 crate(s), 0 problem(s)"),
        "{}",
        run.out
    );
}

#[test]
fn negative_controls_catch_all_float_token_forms() {
    for token in [
        "f32", "f64", "1.5", "1.", "1e-3", "1E+3", "1_f32", "1f64", "1.0_f64",
    ] {
        let code = format!("let expected = 3 as {token};");
        assert!(!float_sites(&code).is_empty(), "{token}");
    }
    assert!(
        float_sites(
            "// 1.5 and f32\n/* nested /* f64 */ 1.0 */\nlet text = r###\"1.5 f64\"###;\n\
             let text = \"escaped \\\" f32\";\nlet ch = 'x'; let borrow = &'a value;\n\
             let x = (pair.0.1, 0..5, 1..=8, 0x1E3, 1.count_ones(), 3_u32);"
        )
        .is_empty()
    );
}

#[test]
fn cli_float_and_all_fail_on_violation_or_incomplete_crates() {
    let bad_repo = common::Repo::new("float-bad");
    for crate_name in CRATES {
        bad_repo.write(&format!("rust/{crate_name}/src/lib.rs"), "");
    }
    let leak = format!("rust/{}/{}/{}.rs", CRATES[0], "src", "leak");
    bad_repo.write(&leak, "pub fn f() -> f32 { 1.5 }\n");
    bad_repo.add();
    for args in [&["float"][..], &["all"][..]] {
        let run = bad_repo.run(args);
        assert_eq!(run.code, 1, "{args:?}: {}", run.out);
        assert!(run.has(&format!("{leak}:1: float syntax")), "{}", run.out);
    }

    let missing_repo = common::Repo::new("float-missing");
    missing_repo.write("rust/psiv-core/src/lib.rs", "");
    missing_repo.add();
    for args in [&["float"][..], &["all"][..]] {
        let run = missing_repo.run(args);
        assert_eq!(run.code, 2, "{args:?}: {}", run.out);
        assert!(run.has("missing "), "{}", run.out);
    }
}

#[test]
fn strings_ranges_and_dotted_macro_literals_keep_token_boundaries() {
    for prefix in ["", "b", "c"] {
        for contents in ["float f64 1.5", "float \\\n f32 1.5", "quote \\\" f64"] {
            let code = format!("let s = {prefix}\"{contents}\";");
            assert_contexts("str-clean", &code, 0);
            assert_contexts(
                "str-dirty",
                &format!("{code} let x = 1.5; let end = \"end\";"),
                1,
            );
        }
    }
    for prefix in ["r", "br", "cr"] {
        for hashes in ["", "#", "###"] {
            let contents = if hashes.is_empty() {
                "f64 1.5".to_owned()
            } else {
                format!("f64 \" 1.5 \"{}", &hashes[..hashes.len() - 1])
            };
            let code = format!("let s = {prefix}{hashes}\"{contents}\"{hashes};");
            assert_contexts("raw-clean", &code, 0);
            assert_contexts(
                "raw-dirty",
                &format!("{code} let x = 1.5; let end = \"end\";"),
                1,
            );
        }
    }
    for op in ["..", "..="] {
        for lit in ["1.5", "1e3", "1e-3", "1_f64", "1f32"] {
            assert_contexts("range-dirty", &format!("let bound = {op}{lit};"), 1);
        }
    }
    assert_contexts(
        "range-clean",
        "let ints = (0..5, ..8, ..=9, pair.0.1, pair . 0 . 1, 1.count_ones(), 0x1E3, 0b1_0, 0o77);",
        0,
    );
    let macro_def = "macro_rules! value { (. $x:literal) => { $x }; }\n";
    for lit in ["1.5", "1e3", "1f64", "1_f32"] {
        assert_contexts(
            "macro-dot",
            &format!("{macro_def}let x = value!(. {lit});"),
            1,
        );
    }
    assert_contexts("macro-pat", "macro_rules! value { () => { . 1.5 }; }", 1);
    assert_contexts("macro-tuple", "assert_eq!((pair.0).1, 0);", 0);
}

#[test]
fn rustdoc_forms_containers_and_conditional_attrs() {
    for prefix in ["/// ", "//! "] {
        for (fence, close) in [
            ("```", "```"),
            ("~~~~rust", "~~~~"),
            ("````rust", "````"),
            ("  ```rust", "  ```"),
            ("```edition2024", "```"),
            ("```no_run,edition2024", "```"),
            ("```compile_fail,E0308", "```"),
            ("```ignore-x86_64", "```"),
        ] {
            for code in ["let x = 1.5;", "# let x = 1.5;"] {
                let source = line_doc(code, fence, close, prefix);
                assert_eq!(doc_sites(&source), vec![(2, "1.5".to_owned())]);
                let block = format!("/**\n * {fence}\n * {code}\n * {close}\n */");
                assert_eq!(doc_sites(&block), vec![(3, "1.5".to_owned())]);
            }
        }
    }
    assert_eq!(
        doc_sites("/// prose\n///\n///     let x = 1.5;"),
        vec![(3, "1.5".to_owned())]
    );
    assert_eq!(
        doc_sites("/**\n * prose\n *\n *     let x = 1.5;\n */"),
        vec![(4, "1.5".to_owned())]
    );
    for lang in ["text", "python", "json", "sh"] {
        let fenced = line_doc("f64 1.5", &format!("~~~{lang}"), "~~~", "/// ");
        assert!(doc_sites(&fenced).is_empty(), "{lang}");
    }
    assert!(doc_sites("/**\n * ```rust\n * let x = 1.5;\n */").len() == 1);
    for attr in [
        "#[doc = r\"```rust\nlet x = 1.5;\n```\"]",
        "#![doc = r###\"```rust\nlet x = 1.5;\n```\"###]",
        r#"#[doc = "```rust\nlet x = 1.5;\n```"]"#,
    ] {
        assert_eq!(doc_sites(attr).len(), 1, "{attr}");
    }
    let cond = r####"#[cfg_attr(all(), allow(dead_code), doc = "```rust\nlet x = 1.5;\n```", cfg_attr(any(), doc = r"```rust
let y = 2f64;
```"))]"####;
    assert_eq!(
        doc_sites(cond),
        vec![(1, "1.5".to_owned()), (2, "2f64".to_owned())]
    );
    let overflow = (0..9)
        .map(|i| format!(r#"#[cfg_attr(feature = "f{i}", doc = "prose")]"#))
        .collect::<Vec<_>>()
        .join("\n")
        + "\nfn item() {}";
    let err = examples(&overflow).err().expect("exceeds 256 alternatives");
    assert!(
        err.contains("256 conditional documentation alternatives"),
        "{err}"
    );
    for info in [
        "no_run (demonstration)",
        "rust (a custom demonstration)",
        "rust,text,compile_fail",
    ] {
        let doc = line_doc("let x = 1.5;", &format!("```{info}"), "```", "/// ");
        assert_eq!(doc_sites(&doc), vec![(2, "1.5".to_owned())], "{info}");
    }
    for info in ["text (a rust demonstration)", "rust,text,no_run"] {
        let doc = line_doc("let x = 1.5;", &format!("```{info}"), "```", "/// ");
        assert!(doc_sites(&doc).is_empty(), "{info}");
    }
}

#[test]
fn cli_json_bridge_serves_requests_and_rejects_bad_input() {
    fn invoke(payload: &str) -> common::Run {
        let mut child = Command::new(env!("CARGO_BIN_EXE_psiv-check"))
            .args(["float", "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn psiv-check");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap().into()
    }

    let ok = invoke(r#"{"operation":"float","source":"let x = 1.5;"}"#);
    assert_eq!(ok.code, 0, "{}", ok.out);
    assert_eq!(ok.out.trim(), r#"[[1,"1.5"]]"#);

    let root = psiv_testkit::repo_root();
    let scan_ok = invoke(&serde_json::json!({"operation":"scan","root":root}).to_string());
    assert_eq!(scan_ok.code, 0, "{}", scan_ok.out);
    assert_eq!(scan_ok.out.trim(), "[]");

    for bad in ["{", r#"{"operation":"bogus"}"#] {
        let failed = invoke(bad);
        assert_eq!(failed.code, 2, "{bad}: {}", failed.out);
        assert!(failed.has("float guard:"), "{}", failed.out);
    }
}
