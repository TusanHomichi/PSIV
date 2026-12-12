//! Regression controls and CLI coverage for the source-level float guard
//! (`psiv-check float`).

mod common;

use psiv_check::float_guard::{CRATES, Violation, examples, float_sites, report, scan};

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
    assert_eq!(
        found.len(),
        CRATES.len() * 4 * expected_per_file,
        "{code}: {found:?}"
    );
}

#[test]
fn retail_crates_and_cli_pass_float_guard() {
    assert_eq!(CRATES, ["psiv-core", "psiv-data", "psiv-runtime"]);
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
fn scans_unit_integration_and_doctest_negative_controls() {
    let repo = common::Repo::plain("float-all-contexts");
    let mut expected = Vec::new();
    for crate_name in CRATES {
        for (dir, stem, source, token) in [
            (
                "src",
                "lib",
                "#[test]\nfn expected() { let x = 1.5; }",
                "1.5",
            ),
            (
                "tests",
                "new",
                "#[test]\nfn expected() { let x = 2 as f64; }",
                "f64",
            ),
            (
                "src",
                "docs",
                "/// ```rust\n/// let x = 1e3;\n/// ```",
                "1e3",
            ),
        ] {
            let rel = format!("rust/{crate_name}/{dir}/{stem}.rs");
            repo.write(&rel, source);
            expected.push(format!("{rel}:2: float syntax {token}"));
        }
    }
    let mut actual = report(&repo.root).expect("report succeeds").problems;
    expected.sort();
    actual.sort();
    assert_eq!(actual, expected);
}

#[test]
fn doc_fences_and_block_docs() {
    let repo = common::Repo::plain("float-doc-fences");
    for crate_name in CRATES {
        repo.write(&format!("rust/{crate_name}/src/lib.rs"), "");
    }
    let target = format!("rust/{}/src/lib.rs", CRATES[0]);
    repo.write(
        &target,
        "/// ```text\n\
         /// 1.5 f64\n\
         /// ```\n\
         /// prose 1.5\n\
         /**\n\
          * ```rust\n\
          * let x = 1.5;\n\
          * ```\n\
          */\n",
    );
    let found = scan(&repo.root).expect("scan succeeds");
    assert_eq!(
        found,
        vec![Violation {
            path: target,
            line: 7,
            token: "1.5".to_owned(),
        }]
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
    assert_contexts(
        "macro-receiver-dot",
        "macro_rules! value { ($a:ident . $x:literal) => { $x }; }\n\
         let x = value!(receiver . 1.5);",
        1,
    );
    assert_contexts("macro-tuple", "assert_eq!((pair.0).1, 0);", 0);
    assert_contexts(
        "tuple-chains",
        "let x = (pair.0.1, (pair).0.1, values[0].0.1);",
        0,
    );
}

#[test]
fn attribute_literals_and_tuple_receivers() {
    for marker in ["#", "#!"] {
        for attribute in ["value", "r#value", "helper"] {
            for literal in ["1.5", "1e3", "1_f64"] {
                assert_contexts(
                    "attr-lit",
                    &format!("{marker}[{attribute}(receiver . {literal})] fn item() {{}}"),
                    1,
                );
            }
        }
    }
    for keyword in [
        "return", "let", "if", "match", "loop", "true", "async", "gen",
    ] {
        assert_contexts("kw-dot", &format!("fn item() {{ {keyword} . 1.5; }}"), 1);
    }
    assert_contexts("block-tuple", "let value = { ((1, 2), 3) }.0.1;", 0);
    assert_contexts("self-tuple", "let value = self.0.1;", 0);
    assert_contexts("raw-ident-tuple", "let value = r#type.0.1;", 0);
    assert_contexts(
        "attr-paren-tuple",
        "#[value((receiver.0).1)] fn item() {}",
        0,
    );
}

#[test]
fn rustdoc_forms_and_attributes() {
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
                assert_eq!(
                    doc_sites(&source),
                    vec![(2, "1.5".to_owned())],
                    "{prefix:?} {fence:?} {code:?}"
                );
                let block = format!("/**\n * {fence}\n * {code}\n * {close}\n */");
                assert_eq!(
                    doc_sites(&block),
                    vec![(3, "1.5".to_owned())],
                    "block {fence:?} {code:?}"
                );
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
}

#[test]
fn real_doc_boundaries_and_locations() {
    assert_eq!(
        doc_sites("/**\n * ```rust\n * /* nested */\n * let x = 1.5;\n * ```\n */"),
        vec![(4, "1.5".to_owned())]
    );
    assert_eq!(
        doc_sites("/**\n * ```rust\n * let x = 1.5;\n */"),
        vec![(3, "1.5".to_owned())]
    );
    for prefix in ["/**", "/*!"] {
        let nested =
            format!("{prefix}\n```rust\n/* nested /* comment */ */\nlet x = 1.5;\n```\n*/");
        assert_eq!(doc_sites(&nested), vec![(4, "1.5".to_owned())], "{prefix}");
    }
    let fake = line_doc("let x = 1.5;", "```rust", "```", "/// ");
    for container in [
        format!("r###\"{fake}\"###"),
        format!("/*\n{fake}\n*/"),
        format!("/*\n/**\n{fake}\n*/\n*/"),
    ] {
        assert!(doc_sites(&container).is_empty(), "{container}");
    }
    for attr in [
        "#[doc = r\"```rust\nlet x = 1.5;\n```\"]",
        "#![doc = r###\"```rust\nlet x = 1.5;\n```\"###]",
        r#"#[doc = "```rust\nlet x = 1.5;\n```"]"#,
        r#"#[doc = "```rust\nlet x = 1\u{2e}5;\n```"]"#,
    ] {
        assert_eq!(doc_sites(attr).len(), 1, "{attr}");
    }
    // Escaped newlines in a cooked attribute map to its physical source line.
    assert_eq!(
        doc_sites(r#"#[doc = "```rust\nlet x = 1.5;\n```"]"#),
        vec![(1, "1.5".to_owned())]
    );
    assert_eq!(
        doc_sites(r#"#[doc = "```rust\nlet x = 1\u{2e}5;\n```"]"#),
        vec![(1, "1.5".to_owned())]
    );
}

#[test]
fn independent_examples_and_items() {
    for malformed in ["/*", "\"unterminated", "r#\"unterminated"] {
        let first = line_doc(malformed, "```compile_fail", "```", "/// ");
        let second = line_doc("let x = 1.5;", "```rust", "```", "/// ");
        assert_eq!(
            doc_sites(&format!("{first}\n{second}")),
            vec![(5, "1.5".to_owned())],
            "{malformed}"
        );
        assert_eq!(
            doc_sites(&format!("{first}\nfn first() {{}}\n{second}")),
            vec![(6, "1.5".to_owned())],
            "{malformed}"
        );
    }
    // An unclosed fence ends at the documented item, never the following one.
    let first = "/// ```text\n/// some text\nfn first() {}\n";
    assert_eq!(
        doc_sites(&format!(
            "{first}{}",
            line_doc("let x = 1.5;", "```rust", "```", "/// ")
        )),
        vec![(5, "1.5".to_owned())]
    );
    // A shorter fence cannot close the surrounding non-Rust block.
    assert!(doc_sites(&line_doc("```\nf64 1.5", "````text", "````", "/// ")).is_empty());
}

#[test]
fn mixed_documentation_forms() {
    for middle in ["/** let x = 1.5; */", r#"#[doc = "let x = 1.5;"]"#] {
        let source = format!("/// ```rust\n{middle}\n/// ```\nfn item() {{}}");
        assert_eq!(doc_sites(&source), vec![(2, "1.5".to_owned())], "{middle}");
    }
    assert_eq!(
        doc_sites("/// ```rust\n/**/\n/// let x = 1.5;\n/* ordinary */\n/// ```\nfn item() {}"),
        vec![(3, "1.5".to_owned())]
    );
    assert_eq!(
        doc_sites("//! ```rust\n/*! let x = 1.5; */\n//! ```"),
        vec![(2, "1.5".to_owned())]
    );
    assert_eq!(
        doc_sites("/// ```text\nfn first() {}\n/** ```rust\nlet x = 1.5;\n``` */\nfn second() {}"),
        vec![(4, "1.5".to_owned())]
    );
}

#[test]
fn commonmark_containers_and_info_strings() {
    for (rows, expected_line) in [
        (&["> ```rust", "> let x = 1.5;", "> ```"][..], 2),
        (&["- ```rust", "  let x = 1.5;", "  ```"][..], 2),
        (
            &[
                "- outer",
                "  - inner",
                "",
                "    > ~~~~rust",
                "    > let x = 1.5;",
                "    > ~~~~",
            ][..],
            5,
        ),
        (&["> prose", ">", ">     let x = 1.5;"][..], 3),
    ] {
        let source = rows
            .iter()
            .map(|row| format!("/// {row}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            doc_sites(&source),
            vec![(expected_line, "1.5".to_owned())],
            "{rows:?}"
        );
    }
    for info in [
        "{class=example}",
        "{.example}",
        "{class=\"hello world\"}",
        "rust,{class=\"custom, text\"}",
        "\"rust\",{.example}",
        "no_run,{class=\"example, custom\"}",
    ] {
        let doc = line_doc("let x = 1.5;", &format!("```{info}"), "```", "/// ");
        assert_eq!(doc_sites(&doc), vec![(2, "1.5".to_owned())], "{info}");
    }
    for info in [
        "custom,{class=rust}",
        "custom,rust",
        "custom,{.rust}",
        "\"not rust\" {.\"hello everyone\"}",
        "text,{class=rust}",
    ] {
        let doc = line_doc("let x = 1.5;", &format!("```{info}"), "```", "/// ");
        assert!(doc_sites(&doc).is_empty(), "{info}");
    }
}

#[test]
fn conditional_literal_doc_attributes() {
    for spelling in ["cfg_attr", "r#cfg_attr"] {
        for doc in ["doc", "r#doc"] {
            for marker in ["#", "#!"] {
                let source = format!(
                    r####"{marker}[{spelling}(all(), allow(dead_code), {doc} = "```rust\nlet x = 1.5;\n```", cfg_attr(any(), doc = r"```rust
let y = 2f64;
```"))]"####
                );
                assert_eq!(
                    doc_sites(&source),
                    vec![(1, "1.5".to_owned()), (2, "2f64".to_owned())],
                    "{source}"
                );
            }
        }
    }
    let mixed = "/// ```rust\n#[cfg_attr(all(), doc = \"let x = 1.5;\")]\n/// ```\nfn item() {}";
    assert_eq!(doc_sites(mixed), vec![(2, "1.5".to_owned())]);
    assert!(
        doc_sites(r#"#[cfg_attr(all(), deprecated(note = "```rust\nlet x = 1.5;\n```"))]"#)
            .is_empty()
    );
}

#[test]
fn conditional_docs_cannot_hide_other_branches() {
    let hidden = "#[cfg_attr(any(), doc = \"```text\")]\n\
                  #[doc = \"```rust\\nlet x = 1.5;\\n```\"]\n\
                  fn item() {}";
    assert_eq!(doc_sites(hidden), vec![(2, "1.5".to_owned())]);

    // Same predicates select all their fragments together. Fences assembled
    // across attributes must not be split into independent examples.
    let correlated_rust = "#[cfg_attr(feature = \"a\", doc = \"```rust\")]\n\
                           #[cfg_attr(feature = \"a\", doc = \"let x = 1.5;\")]\n\
                           #[cfg_attr(feature = \"a\", doc = \"```\")]\n\
                           fn item() {}";
    assert_eq!(doc_sites(correlated_rust), vec![(2, "1.5".to_owned())]);

    let nested_cfg = "#[cfg_attr(all(), cfg_attr(any(), doc = \"```text\"))]\n\
                      /// ```rust\n\
                      /// let x = 1.5;\n\
                      /// ```\n\
                      fn item() {}";
    assert_eq!(doc_sites(nested_cfg), vec![(3, "1.5".to_owned())]);

    // A compile_fail string in one conditional example cannot consume the
    // independent unconditional example that follows it.
    let compile_fail = concat!(
        r#"#[cfg_attr(all(), doc = "```compile_fail\n\"open\n```")]"#,
        "\n/// ```rust\n/// let x = 1.5;\n/// ```\nfn item() {}",
    );
    assert_eq!(doc_sites(compile_fail), vec![(3, "1.5".to_owned())]);

    // Correlated non-Rust fragments must remain excluded in both branches.
    let correlated_text = "#[cfg_attr(feature = \"a\", doc = \"```text\")]\n\
                           #[cfg_attr(feature = \"a\", doc = \"f64 1.5\")]\n\
                           #[cfg_attr(feature = \"a\", doc = \"```\")]\n\
                           fn item() {}";
    assert!(doc_sites(correlated_text).is_empty());
}

#[test]
fn conditional_doc_complexity_fails_closed() {
    let overflow = (0..9)
        .map(|i| format!(r#"#[cfg_attr(feature = "f{i}", doc = "prose")]"#))
        .collect::<Vec<_>>()
        .join("\n")
        + "\nfn item() {}";
    let err = examples(&overflow).expect_err("exceeds 256 alternatives");
    assert!(
        err.contains("256 conditional documentation alternatives"),
        "{err}"
    );
}

#[test]
fn rustdoc_info_comments_and_tag_order() {
    for info in [
        "no_run (demonstration)",
        "rust (a custom demonstration)",
        "rust (\"custom\"),{class=\"text\"}",
        "(custom),rust",
        "text,no_run,rust",
        "rust,text,compile_fail",
        "\"rust\" (text)",
    ] {
        let doc = line_doc("let x = 1.5;", &format!("```{info}"), "```", "/// ");
        assert_eq!(doc_sites(&doc), vec![(2, "1.5".to_owned())], "{info}");
    }
    for info in [
        "text (a rust demonstration)",
        "custom (rust),no_run",
        "rust,text,no_run",
        "\"not rust\" (rust custom)",
        "custom,{class=rust} (no_run)",
    ] {
        let doc = line_doc("let x = 1.5;", &format!("```{info}"), "```", "/// ");
        assert!(doc_sites(&doc).is_empty(), "{info}");
    }
}
