//! The kit dependency rule, `psiv-check deps`: no `kit-*` crate under `rust/`
//! depends on a `psiv-*` crate.
//!
//! Every case runs the binary in a throwaway repository. The negative
//! controls name the offending manifest line: a direct dependency, a
//! dev-dependency through `workspace = true`, and a `package =` rename all
//! fail; a kit crate on ordinary crates, and a `psiv-*` crate depending on a
//! kit crate, pass. The repository's own tree passes.

mod common;

use common::{Repo, own_checkout, run_own};

const WORKSPACE: &str = "[workspace]\nmembers = [\"kit-pack\", \"psiv-data\"]\n\n\
[workspace.dependencies]\nserde = \"1\"\nkit-pack = { path = \"kit-pack\" }\n\
psiv-testkit = { path = \"psiv-testkit\" }\n";

fn deps(kit_manifest: &str) -> common::Run {
    Repo::new("deps").check(
        &[
            ("rust/Cargo.toml", WORKSPACE),
            ("rust/kit-pack/Cargo.toml", kit_manifest),
            (
                "rust/psiv-data/Cargo.toml",
                "[package]\nname = \"psiv-data\"\n\n[dependencies]\nkit-pack.workspace = true\n",
            ),
        ],
        &["deps"],
    )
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
fn a_direct_psiv_dependency_fails() {
    let run = deps(
        "[package]\nname = \"kit-pack\"\n\n[dependencies]\npsiv-data = { path = \"../psiv-data\" }\n",
    );
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("rust/kit-pack/Cargo.toml:5: kit crates stay game-independent: `psiv-data` depends on the PSIV crate `psiv-data`"),
        "{}",
        run.out
    );
}

#[test]
fn a_workspace_dev_dependency_and_a_rename_fail() {
    let run = deps(
        "[package]\nname = \"kit-pack\"\n\n[dev-dependencies]\npsiv-testkit.workspace = true\n\
         helpers = { package = \"psiv-runtime\", version = \"1\" }\n",
    );
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("`psiv-testkit` depends on the PSIV crate `psiv-testkit`"),
        "{}",
        run.out
    );
    assert!(
        run.has("`helpers` depends on the PSIV crate `psiv-runtime`"),
        "{}",
        run.out
    );
    assert!(run.has("; 2 problem(s)"), "{}", run.out);
}
