//! AST-based production input audit for `psiv-pack`, `psiv-native-verify`
//! and their non-dev workspace dependencies (PSIV #887, #888).
//!
//! Replaces the ad hoc regexes (`strip_cfg_test`, `production_files`,
//! `find_unkeyed_embeds`) with `syn::parse_file`, `syn::visit::Visit`, and
//! `proc_macro2::TokenTree` (dev-only dependencies already in `Cargo.lock`,
//! zero runtime/build dependencies, no nested builds or unbounded Cargo).
//!
//! # Design choices
//!
//! - **Typed Rust parsing**: `syn::parse_file` + `LitStr::value` handle
//!   comments, doc comments, raw strings, escaped/multiline string literals,
//!   lifetimes, char literals, and Rust 2024 syntax without regexes.
//! - **3-valued `cfg` evaluation**: `test` is `False` in production builds;
//!   `all`/`any`/`not`, `cfg(true)`/`cfg(false)`, and `cfg_attr` propagate
//!   `True`/`False`/`Unknown`. Only nodes proven `False` are skipped; unknown
//!   predicates (target OS, features, `any(test, unix)`) remain included.
//! - **rustc module resolution**: follows file and directory modules, inline
//!   `mod` nesting, `#[path = "..."]` (respecting `mod-rs` vs `non-mod-rs` base
//!   directories on both external and inline modules), `#[cfg_attr(..., path)]`,
//!   and `include!`. Every reached production module is also checked against
//!   the keyed trees.
//! - **Macro token trees**: `Visit::visit_token_stream` walks unparsed macro
//!   bodies, attributes (`#[doc = include_str!(...)]`, `#[cfg_attr(...)]`),
//!   and `Verbatim` nodes for `include_str!`, `include_bytes!`, and `include!`,
//!   skipping bare/`core::`/`std::` `stringify!`.
//! - **Fail-closed**: dynamic/unknown embed arguments (e.g. `env!("OUT_DIR")`,
//!   custom macros, metavariables like `$p`), unresolved embed targets,
//!   unresolved production modules, dynamic `#[path]`, and unparseable `.rs`
//!   files are reported as findings and never silently pass.
//!
//! # Limitations
//!
//! - Does not expand macros or proc-macros: an embed or `mod` synthesized only
//!   by token pasting or a proc-macro without literal embed tokens in source is
//!   not seen, and a production `macro_rules!` body containing `include_str!($p)`
//!   is conservatively flagged as dynamic even if uninvoked.
//! - Inside unparsed macro token trees (`foo!(...)`), nested `#[cfg(test)]`
//!   attributes are not evaluated as AST guards (conservative fail-closed);
//!   `#[cfg(test)]` on the macro invocation itself is honored.
//! - Scans `build.rs` source statically without executing build scripts.
//! - Evaluates `test`, `true`, `false`, and boolean combinators (`all`, `any`,
//!   `not`); target/feature predicates stay `Unknown` (fail-closed).

#[path = "production_embeds/audit.rs"]
mod audit;
#[path = "production_embeds/cfg.rs"]
mod cfg;

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_gate::local_inputs::ENTRIES;
use psiv_testkit::{repo_root, scratch_dir};
use serde_json::Value;

use self::audit::{find_unkeyed_embeds, find_unkeyed_embeds_from_targets, production_targets_for};

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn production_targets(root: &Path, package: &str) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let output = Command::new("cargo")
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--format-version",
            "1",
            "--no-deps",
            "--manifest-path",
            "rust/Cargo.toml",
        ])
        .current_dir(root)
        .output()
        .expect("cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut packages: HashMap<PathBuf, &Value> = HashMap::new();
    for pkg in metadata["packages"].as_array().unwrap() {
        let manifest = PathBuf::from(pkg["manifest_path"].as_str().unwrap());
        let dir = fs::canonicalize(manifest.parent().unwrap()).unwrap();
        packages.insert(dir, pkg);
    }

    let start = fs::canonicalize(root.join("rust").join(package)).unwrap();
    let mut pending = vec![start.clone()];
    let mut reached = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if !reached.insert(path.clone()) {
            continue;
        }
        for dep in packages[&path]["dependencies"].as_array().unwrap() {
            if dep["kind"].as_str() == Some("dev") {
                continue;
            }
            if let Some(dep_path) = dep["path"].as_str() {
                pending.push(fs::canonicalize(dep_path).unwrap());
            }
        }
    }

    reached
        .into_iter()
        .map(|dir| {
            let roots = production_targets_for(packages[&dir], dir == start);
            (dir, roots)
        })
        .collect()
}

#[test]
fn verifier_manifest_matches_production_modules_and_embeds() {
    let root = repo_root();
    let targets = production_targets(&root, "psiv-native-verify");
    let manifest =
        fs::read_to_string(root.join("rust/psiv-native-verify/build-inputs.txt")).unwrap();
    let keys: Vec<_> = manifest.lines().collect();
    let (mut expected, findings) = audit::production_inputs(&root, &targets, &keys);
    // The only generated file is the output of the verifier's own build
    // script. Every source used to construct it must be in the manifest.
    let generated = r#"concat!(env!("OUT_DIR"), "/identity.json")"#.parse().unwrap();
    assert_eq!(
        findings,
        [format!(
            "rust/psiv-native-verify/src/identity.rs: dynamic include_str!({})",
            cfg::preview_tokens(&generated)
        )]
    );
    expected
        .extend(["rust/Cargo.toml", "rust/Cargo.lock", "rust-toolchain.toml"].map(String::from));
    let actual: BTreeSet<_> = keys.into_iter().map(String::from).collect();
    assert_eq!(
        expected.symmetric_difference(&actual).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "update build-inputs.txt for the verifier's production dependency graph"
    );
}

#[test]
fn embed_every_embedded_file_is_keyed() {
    let root = repo_root();
    let pack = ENTRIES.iter().find(|e| e.name == "runtime-pack").unwrap();
    let root_canon = fs::canonicalize(&root).unwrap();
    let crate_targets = production_targets(&root, "psiv-pack");
    let crates: Vec<String> = crate_targets
        .iter()
        .map(|(p, _)| {
            p.strip_prefix(&root_canon)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    let expected_crates: Vec<String> = pack
        .trees
        .iter()
        .copied()
        .filter(|t| t.starts_with("rust/") && !t.ends_with(".toml") && !t.ends_with(".lock"))
        .map(str::to_owned)
        .collect();
    assert_eq!(crates, expected_crates);
    assert_eq!(
        find_unkeyed_embeds_from_targets(&root, &crate_targets, pack.trees),
        Vec::<String>::new()
    );
    assert_eq!(
        find_unkeyed_embeds(&root, &crates, pack.trees),
        Vec::<String>::new()
    );
}

#[test]
fn embed_negative_control_unkeyed_embed_is_named() {
    let dir = scratch_dir("li-embed-neg");
    let root = dir.path();
    write_file(root, "docs/a.md", "x\n");
    write_file(
        root,
        "rust/psiv-pack/src/lib.rs",
        "const A: &str = include_str!(\"../../../docs/a.md\");\n\
         const B: &[u8] = include_bytes!(\n    \"lib.rs\");\n\
         #[cfg(test)]\nmod tests {\n\
             const T: &str = include_str!(\"../../../docs/a.md\");\n}\n",
    );

    assert_eq!(
        find_unkeyed_embeds(root, &["rust/psiv-pack".to_owned()], &["rust/psiv-pack"]),
        vec!["rust/psiv-pack/src/lib.rs: ../../../docs/a.md"]
    );
}

#[test]
fn embed_multiline_raw_escaped_macro_and_comment_near_pairs() {
    let dir = scratch_dir("li-embed-forms");
    let root = dir.path();
    for doc in [
        "docs/multiline.md",
        "docs/raw.md",
        "docs/escaped.md",
        "docs/in_vec.md",
        "docs/in_macro.md",
        "docs/doc_attr.md",
        "docs/cfg_doc.md",
        "docs/concat.md",
        "docs/manifest.md",
        "docs/unkeyed.rs",
        "docs/decoy.md",
    ] {
        write_file(root, doc, "const _X: u8 = 0;\n");
    }
    write_file(
        root,
        "rust/psiv-pack/src/lib.rs",
        r####"
//! include_str!("../../../docs/decoy.md")
/// include_str!("../../../docs/decoy.md")
// include_str!("../../../docs/decoy.md")
/* outer /* include_str!("../../../docs/decoy.md") */ */

const STR_DECOY: &str = "include_str!(\"../../../docs/decoy.md\")";
const RAW_DECOY: &str = r#"include_str!("../../../docs/decoy.md")"#;
const BYTE_DECOY: &[u8] = b"include_bytes!(\"../../../docs/decoy.md\")";
const RAW_BYTE_DECOY: &[u8] = br#"include_bytes!("../../../docs/decoy.md")"#;
const STRINGIFY_DECOY: &str = stringify!(include_str!("../../../docs/decoy.md"));
const CORE_STRINGIFY_DECOY: &str = core::stringify!(include_str!("../../../docs/decoy.md"));
const KEYED_MANIFEST: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs"));

const MULTILINE: &str = include_str!(
    /* comment inside arg */
    "../../../docs/multiline.md",
);
const RAW: &[u8] = include_bytes!(r#"../../../docs/raw.md"#);
const ESCAPED: &str = include_str!("../../../docs/\x65\
    scaped.md");
const CONCAT: &str = include_str!(concat!("../../../docs/", "concat.md"));
const MANIFEST_UNKEYED: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/manifest.md"));

#[doc = include_str!("../../../docs/doc_attr.md")]
#[cfg_attr(unix, doc = include_str!("../../../docs/cfg_doc.md"))]
pub fn f() -> Vec<&'static str> {
    let _ = format!("include_str!(\"../../../docs/decoy.md\")");
    vec![include_str!("../../../docs/in_vec.md")]
}

macro_rules! wrap_lit {
    () => {
        ::core::include_bytes!["../../../docs/in_macro.md"]
    };
}

include!("../../../docs/unkeyed.rs");
"####,
    );

    let found = find_unkeyed_embeds(root, &["rust/psiv-pack".to_owned()], &["rust/psiv-pack"]);
    let manifest_target = fs::canonicalize(root.join("rust/psiv-pack"))
        .unwrap()
        .to_string_lossy()
        .into_owned()
        + "/../../docs/manifest.md";
    let mut expected = vec![
        "rust/psiv-pack/src/lib.rs: ../../../docs/cfg_doc.md".to_owned(),
        "rust/psiv-pack/src/lib.rs: ../../../docs/concat.md".to_owned(),
        "rust/psiv-pack/src/lib.rs: ../../../docs/doc_attr.md".to_owned(),
        "rust/psiv-pack/src/lib.rs: ../../../docs/escaped.md".to_owned(),
        "rust/psiv-pack/src/lib.rs: ../../../docs/in_macro.md".to_owned(),
        "rust/psiv-pack/src/lib.rs: ../../../docs/in_vec.md".to_owned(),
        "rust/psiv-pack/src/lib.rs: ../../../docs/multiline.md".to_owned(),
        "rust/psiv-pack/src/lib.rs: ../../../docs/raw.md".to_owned(),
        "rust/psiv-pack/src/lib.rs: ../../../docs/unkeyed.rs".to_owned(),
        format!("rust/psiv-pack/src/lib.rs: {manifest_target}"),
    ];
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn embed_cfg_test_gating_and_production_cfg_near_pairs() {
    let dir = scratch_dir("li-embed-cfg");
    let root = dir.path();
    for doc in [
        "docs/test_only.md",
        "docs/not_test.md",
        "docs/any_prod.md",
        "docs/unix_prod.md",
    ] {
        write_file(root, doc, "x\n");
    }
    write_file(
        root,
        "rust/psiv-pack/src/external_tests.rs",
        "const T: &str = include_str!(\"../../../docs/test_only.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/file_inner_cfg.rs",
        "#![cfg(test)]\nconst T: &str = include_str!(\"../../../docs/test_only.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/lib.rs",
        r#"
#[cfg(test)]
mod inline_tests {
    // A literal brace would have ended the old regex scanner prematurely.
    const BRACE: &str = "}";
    const T: &str = include_str!("../../../docs/test_only.md");
}

#[cfg(test)]
mod external_tests;

mod inline_inner_cfg {
    #![cfg(test)]
    const T: &str = include_str!("../../../docs/test_only.md");
}

mod file_inner_cfg;

#[cfg(all(test, unix))]
const ALL_TEST: &str = include_str!("../../../docs/test_only.md");

#[cfg_attr(test, doc = include_str!("../../../docs/test_only.md"))]
pub fn expr_cfg() -> [&'static str; 0] {
    #[cfg(test)]
    let _ = vec![include_str!("../../../docs/test_only.md")];
    [
        #[cfg(test)]
        include_str!("../../../docs/test_only.md"),
    ]
}

#[cfg(not(test))]
mod prod_only {
    const P: &str = include_str!("../../../docs/not_test.md");
}

#[cfg(any(test, unix))]
const ANY_PROD: &str = include_str!("../../../docs/any_prod.md");

#[cfg(unix)]
const UNIX_PROD: &str = include_str!("../../../docs/unix_prod.md");
"#,
    );

    assert_eq!(
        find_unkeyed_embeds(root, &["rust/psiv-pack".to_owned()], &["rust/psiv-pack"]),
        vec![
            "rust/psiv-pack/src/lib.rs: ../../../docs/any_prod.md",
            "rust/psiv-pack/src/lib.rs: ../../../docs/not_test.md",
            "rust/psiv-pack/src/lib.rs: ../../../docs/unix_prod.md",
        ]
    );
}

#[test]
fn embed_modules_external_inline_nested_path_include_and_build_rs() {
    let dir = scratch_dir("li-embed-mods");
    let root = dir.path();
    for doc in [
        "docs/sub_leaf.md",
        "docs/dir_sibling.md",
        "docs/inline_nested.md",
        "docs/outer_helper.md",
        "docs/outer_deep.md",
        "docs/renamed_child.md",
        "docs/from_include.md",
        "docs/from_build.md",
        "docs/unused.md",
    ] {
        write_file(root, doc, "x\n");
    }
    write_file(root, "docs/outside_mod.rs", "pub const OUTSIDE: u8 = 1;\n");
    write_file(
        root,
        "rust/psiv-pack/src/lib.rs",
        r#"
// mod ignored;
const M: &str = "mod ignored;";

mod sub;
mod dir;
mod inline {
    mod nested;
}
mod outer;
#[path = "custom_dir"]
mod renamed {
    mod child;
}
#[path = "../../../docs/outside_mod.rs"]
mod outside;
#[cfg_attr(test, path = "test_only_pathed.rs")]
mod pathed_cfg;
include!("included_frag.rs");
"#,
    );
    write_file(root, "rust/psiv-pack/src/sub.rs", "mod leaf;\n");
    write_file(
        root,
        "rust/psiv-pack/src/sub/leaf.rs",
        "const A: &str = include_str!(\"../../../../docs/sub_leaf.md\");\n",
    );
    write_file(root, "rust/psiv-pack/src/dir/mod.rs", "mod sibling;\n");
    write_file(
        root,
        "rust/psiv-pack/src/dir/sibling.rs",
        "const A: &str = include_str!(\"../../../../docs/dir_sibling.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/inline/nested.rs",
        "const A: &str = include_str!(\"../../../../docs/inline_nested.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/outer.rs",
        "#[path = \"outer_helper.rs\"]\n\
         mod helper;\n\
         mod inner {\n\
             #[path = \"deep.rs\"]\n\
             mod deep;\n\
         }\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/outer_helper.rs",
        "const A: &str = include_str!(\"../../../docs/outer_helper.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/outer/inner/deep.rs",
        "const A: &str = include_str!(\"../../../../../docs/outer_deep.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/custom_dir/child.rs",
        "const A: &str = include_str!(\"../../../../docs/renamed_child.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/pathed_cfg.rs",
        "pub const CLEAN: u8 = 1;\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/test_only_pathed.rs",
        "const T: &str = include_str!(\"../../../docs/unused.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/ignored.rs",
        "const T: &str = include_str!(\"../../../docs/unused.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/src/included_frag.rs",
        "const INC: &str = include_str!(\"../../../docs/from_include.md\");\n",
    );
    write_file(
        root,
        "rust/psiv-pack/build.rs",
        "const B: &str = include_str!(\"../../docs/from_build.md\");\nfn main() {}\n",
    );

    assert_eq!(
        find_unkeyed_embeds(root, &["rust/psiv-pack".to_owned()], &["rust/psiv-pack"]),
        vec![
            "rust/psiv-pack/build.rs: ../../docs/from_build.md",
            "rust/psiv-pack/src/custom_dir/child.rs: ../../../../docs/renamed_child.md",
            "rust/psiv-pack/src/dir/sibling.rs: ../../../../docs/dir_sibling.md",
            "rust/psiv-pack/src/included_frag.rs: ../../../docs/from_include.md",
            "rust/psiv-pack/src/inline/nested.rs: ../../../../docs/inline_nested.md",
            "rust/psiv-pack/src/lib.rs: unkeyed module outside (../../../docs/outside_mod.rs)",
            "rust/psiv-pack/src/outer/inner/deep.rs: ../../../../../docs/outer_deep.md",
            "rust/psiv-pack/src/outer_helper.rs: ../../../docs/outer_helper.md",
            "rust/psiv-pack/src/sub/leaf.rs: ../../../../docs/sub_leaf.md",
        ]
    );
}

#[test]
fn embed_unknown_dynamic_unresolved_and_malformed_fail_closed() {
    let dir = scratch_dir("li-embed-fail-closed");
    let root = dir.path();
    write_file(
        root,
        "rust/psiv-pack/src/lib.rs",
        r#"
const OUT_DIR_EMBED: &str = include_str!(concat!(env!("OUT_DIR"), "/generated.txt"));
const MACRO_EMBED: &[u8] = include_bytes!(compute_path!());
const IDENT_EMBED: &str = include_str!(dynamic_path);
const MISSING_EMBED: &str = include_str!("does_not_exist.txt");

macro_rules! wrap_dyn {
    ($p:expr) => {
        include_str!($p)
    };
}

#[path = concat!("dyn", ".rs")]
mod dyn_mod;
mod missing_mod;
mod broken_mod;
"#,
    );
    write_file(root, "rust/psiv-pack/src/broken_mod.rs", "fn broken( {\n");

    let found = find_unkeyed_embeds(root, &["rust/psiv-pack".to_owned()], &["rust/psiv-pack"]);
    assert_eq!(found.len(), 8, "unexpected findings: {found:#?}");
    assert!(
        found
            .iter()
            .any(|f| f.contains("dynamic include_str!(concat")),
        "expected OUT_DIR dynamic embed finding, got {found:#?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f.contains("dynamic include_bytes!(compute_path")),
        "expected macro dynamic embed finding, got {found:#?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f.contains("dynamic include_str!(dynamic_path)")),
        "expected ident dynamic embed finding, got {found:#?}"
    );
    assert!(
        found.iter().any(|f| {
            f.contains("dynamic include_str!($ p)") || f.contains("dynamic include_str!($p)")
        }),
        "expected macro_rules metavariable dynamic embed finding, got {found:#?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f == "rust/psiv-pack/src/lib.rs: does_not_exist.txt (unresolved)"),
        "expected unresolved embed finding, got {found:#?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f == "rust/psiv-pack/src/lib.rs: dynamic #[path] on mod dyn_mod"),
        "expected dynamic #[path] finding, got {found:#?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f == "rust/psiv-pack/src/lib.rs: unresolved module missing_mod"),
        "expected unresolved module finding, got {found:#?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f.starts_with("rust/psiv-pack/src/broken_mod.rs: unparseable source")),
        "expected unparseable source finding, got {found:#?}"
    );
}

#[test]
fn embed_conditional_path_missing_and_present_paired_controls() {
    // Paired positive controls: existing conditional targets (with or without
    // a default module) and a test-only conditional path whose target is absent.
    let clean = scratch_dir("li-embed-cond-path-ok");
    let clean_root = clean.path();
    write_file(
        clean_root,
        "rust/psiv-pack/src/lib.rs",
        r#"
#[cfg_attr(unix, path = "ok_unix.rs")]
mod ok_with_default;

#[cfg_attr(unix, path = "pair_unix.rs")]
#[cfg_attr(windows, path = "pair_win.rs")]
mod ok_pair_no_default;

#[cfg_attr(test, path = "missing_test_only.rs")]
mod test_only_missing_path;
"#,
    );
    for file in [
        "rust/psiv-pack/src/ok_unix.rs",
        "rust/psiv-pack/src/ok_with_default.rs",
        "rust/psiv-pack/src/pair_unix.rs",
        "rust/psiv-pack/src/pair_win.rs",
        "rust/psiv-pack/src/test_only_missing_path.rs",
    ] {
        write_file(clean_root, file, "pub const OK: u8 = 1;\n");
    }
    assert_eq!(
        find_unkeyed_embeds(
            clean_root,
            &["rust/psiv-pack".to_owned()],
            &["rust/psiv-pack"]
        ),
        Vec::<String>::new()
    );

    // Paired negative controls: missing conditional `#[path]` is reported even
    // when the default module or another conditional/unconditional target exists,
    // while still auditing existing default and conditional targets.
    let bad = scratch_dir("li-embed-cond-path-bad");
    let bad_root = bad.path();
    write_file(bad_root, "docs/default_embed.md", "x\n");
    write_file(bad_root, "docs/cond_embed.md", "x\n");
    write_file(
        bad_root,
        "rust/psiv-pack/src/lib.rs",
        r#"
#[cfg_attr(unix, path = "missing_unix.rs")]
mod with_default;

#[cfg_attr(unix, path = "present_unix.rs")]
#[cfg_attr(windows, path = "missing_win.rs")]
mod partial_pair;

#[cfg_attr(unix, path = "missing_alt.rs")]
mod missing_and_unkeyed;

#[cfg_attr(not(test), path = "prod_base.rs")]
#[cfg_attr(unix, path = "missing_extra.rs")]
mod combined_paths;

#[cfg_attr(unix, path = "unkeyed_cond.rs")]
mod clean_default;
"#,
    );
    for file in [
        "rust/psiv-pack/src/with_default.rs",
        "rust/psiv-pack/src/present_unix.rs",
        "rust/psiv-pack/src/prod_base.rs",
        "rust/psiv-pack/src/clean_default.rs",
    ] {
        write_file(bad_root, file, "pub const OK: u8 = 1;\n");
    }
    write_file(
        bad_root,
        "rust/psiv-pack/src/missing_and_unkeyed.rs",
        "const E: &str = include_str!(\"../../../docs/default_embed.md\");\n",
    );
    write_file(
        bad_root,
        "rust/psiv-pack/src/unkeyed_cond.rs",
        "const E: &str = include_str!(\"../../../docs/cond_embed.md\");\n",
    );

    assert_eq!(
        find_unkeyed_embeds(
            bad_root,
            &["rust/psiv-pack".to_owned()],
            &["rust/psiv-pack"]
        ),
        vec![
            "rust/psiv-pack/src/lib.rs: unresolved module combined_paths (missing_extra.rs)",
            "rust/psiv-pack/src/lib.rs: unresolved module missing_and_unkeyed (missing_alt.rs)",
            "rust/psiv-pack/src/lib.rs: unresolved module partial_pair (missing_win.rs)",
            "rust/psiv-pack/src/lib.rs: unresolved module with_default (missing_unix.rs)",
            "rust/psiv-pack/src/missing_and_unkeyed.rs: ../../../docs/default_embed.md",
            "rust/psiv-pack/src/unkeyed_cond.rs: ../../../docs/cond_embed.md",
        ]
    );
}
