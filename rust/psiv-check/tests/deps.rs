//! The kit dependency rule, `psiv-check deps`: no `rust/kit-*` crate depends
//! on a `psiv-*` crate.
//!
//! Every case runs the binary in a throwaway Cargo workspace. The negative
//! controls name the offending table and key: a direct path dependency, a
//! dev-dependency through `workspace = true`, a `package =` rename, a
//! build-dependency, a target-specific table, and a path whose key hides the
//! PSIV crate it points at all fail. A kit crate on ordinary crates, a
//! `psiv-*` crate depending on a kit crate, and a member that is not a kit
//! crate however its directory is named all pass; an unreadable member fails
//! closed. The repository's own tree passes.

mod common;

use common::{Repo, own_checkout, run_own};

const WORKSPACE: &str = r#"[workspace]
members = ["kit-pack", "psiv-data", "psiv-testkit"]

[workspace.dependencies]
serde = "1"
kit-pack = { path = "kit-pack" }
psiv-testkit = { path = "psiv-testkit" }
helpers = { path = "psiv-data" }
"#;

const PSIV_DATA: &str =
    "[package]\nname = \"psiv-data\"\n\n[dependencies]\nkit-pack.workspace = true\n";
const PSIV_TESTKIT: &str = "[package]\nname = \"psiv-testkit\"\n";

fn deps_with(workspace: &str, kit_manifest: &str) -> common::Run {
    Repo::new("deps").check(
        &[
            ("rust/Cargo.toml", workspace),
            ("rust/kit-pack/Cargo.toml", kit_manifest),
            ("rust/psiv-data/Cargo.toml", PSIV_DATA),
            ("rust/psiv-testkit/Cargo.toml", PSIV_TESTKIT),
        ],
        &["deps"],
    )
}

fn deps(kit_manifest: &str) -> common::Run {
    deps_with(WORKSPACE, kit_manifest)
}

#[test]
fn the_repository_tree_passes() {
    let Some(root) = own_checkout() else { return };
    let run = run_own(&root, &["deps"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(
        run.has("kit deps: checked 1 kit manifest(s); 0 problem(s)"),
        "a vacuous pass reads no manifest: {}",
        run.out
    );
}

#[test]
fn a_kit_crate_on_ordinary_crates_passes() {
    let run = deps("[package]\nname = \"kit-pack\"\n\n[dependencies]\nserde.workspace = true\n");
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(
        run.has("checked 1 kit manifest(s); 0 problem(s)"),
        "{}",
        run.out
    );
}

#[test]
fn a_direct_path_dependency_fails() {
    let run = deps(
        "[package]\nname = \"kit-pack\"\n\n[dependencies]\npsiv-data = { path = \"../psiv-data\" }\n",
    );
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("rust/kit-pack/Cargo.toml: [dependencies] `psiv-data` is the PSIV crate `psiv-data`; kit crates stay game-independent"),
        "{}",
        run.out
    );
}

#[test]
fn workspace_renamed_build_and_target_dependencies_fail() {
    let run = deps(
        r#"[package]
name = "kit-pack"

[dev-dependencies]
psiv-testkit.workspace = true

[dependencies]
alias = { package = "psiv-runtime", version = "1" }
helpers = { workspace = true }

[build-dependencies]
psiv_core = "1"

[target.'cfg(unix)'.dependencies]
psiv-sound = "1"
"#,
    );
    assert_eq!(run.code, 1, "{}", run.out);
    for expected in [
        "[dev-dependencies] `psiv-testkit` is the PSIV crate `psiv-testkit`",
        "[dependencies] `alias` is the PSIV crate `psiv-runtime`",
        "[dependencies] `helpers` is the PSIV crate `psiv-data`",
        "[build-dependencies] `psiv_core` is the PSIV crate `psiv_core`",
        "[target.cfg(unix).dependencies] `psiv-sound` is the PSIV crate `psiv-sound`",
    ] {
        assert!(run.has(expected), "{expected}\n{}", run.out);
    }
    assert!(run.has("; 5 problem(s)"), "{}", run.out);
}

#[test]
fn a_path_whose_key_hides_the_psiv_crate_fails() {
    let run = deps(
        "[package]\nname = \"kit-pack\"\n\n[dependencies]\nshared = { path = \"../psiv-testkit\" }\n",
    );
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("`shared` is the PSIV crate `psiv-testkit`"),
        "{}",
        run.out
    );
}

#[test]
fn kit_crates_are_found_by_package_name_and_members_fail_closed() {
    // A member whose directory says nothing still counts by its package name.
    let workspace = WORKSPACE.replace("\"kit-pack\"", "\"engine\"");
    let run = Repo::new("deps").check(
        &[
            ("rust/Cargo.toml", &workspace),
            (
                "rust/engine/Cargo.toml",
                "[package]\nname = \"kit-engine\"\n\n[dependencies]\npsiv-data = \"1\"\n",
            ),
            ("rust/psiv-data/Cargo.toml", PSIV_DATA),
            ("rust/psiv-testkit/Cargo.toml", PSIV_TESTKIT),
        ],
        &["deps"],
    );
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("rust/engine/Cargo.toml: [dependencies] `psiv-data`"),
        "{}",
        run.out
    );

    let missing = WORKSPACE.replace("\"psiv-testkit\"]", "\"psiv-testkit\", \"kit-gone\"]");
    let run = deps_with(&missing, "[package]\nname = \"kit-pack\"\n");
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("rust/kit-gone/Cargo.toml: workspace member cannot read"),
        "{}",
        run.out
    );
}
