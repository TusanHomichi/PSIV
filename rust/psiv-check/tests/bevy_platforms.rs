//! Native Bevy checks must follow the local crates that the separate
//! workspace actually resolves, including transitive path dependencies.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use serde::Deserialize;
use yaml_rust2::{Yaml, YamlLoader};

const WORKFLOW: &str = ".github/workflows/bevy-platforms.yml";

#[derive(Deserialize)]
struct Lockfile {
    package: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    source: Option<String>,
}

fn read(path: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

fn strings(sequence: &Yaml) -> BTreeSet<&str> {
    sequence
        .as_vec()
        .expect("a workflow sequence")
        .iter()
        .map(|item| item.as_str().expect("a string entry"))
        .collect()
}

#[test]
fn native_bevy_checks_run_on_both_desktops_for_every_local_package() {
    let workflows = YamlLoader::load_from_str(&read(WORKFLOW)).unwrap();
    let [workflow] = &workflows[..] else {
        panic!("expected one workflow")
    };
    let job = &workflow["jobs"]["bevy"];
    let platforms = strings(&job["strategy"]["matrix"]["os"]);
    for runner in ["macos-latest", "windows-latest"] {
        assert!(platforms.contains(runner), "missing {runner}");
    }
    assert_eq!(job["runs-on"].as_str(), Some("${{ matrix.os }}"));
    assert_ne!(job["continue-on-error"].as_bool(), Some(true));
    assert!(
        job["steps"].as_vec().unwrap().iter().any(|step| {
            step["run"].as_str()
                == Some("cargo test --locked --manifest-path bevy/Cargo.toml --workspace")
                && step["continue-on-error"].as_bool() != Some(true)
        }),
        "the desktop jobs must run the locked Bevy workspace tests"
    );

    let events = &workflow["on"];
    let paths = strings(&events["pull_request"]["paths"]);
    assert_eq!(paths, strings(&events["push"]["paths"]));
    assert!(strings(&events["push"]["branches"]).contains("main"));
    for input in [
        WORKFLOW,
        "bevy/**",
        "packs/sandbox/**",
        "rust/Cargo.toml",
        "rust-toolchain.toml",
        "oracle/fixtures/battle_animation_remainder.json",
        ".gitattributes",
    ] {
        assert!(paths.contains(input), "missing trigger for {input}");
    }
    let lock: Lockfile = toml::from_str(&read("bevy/Cargo.lock")).unwrap();
    let workspace: toml::Table = toml::from_str(&read("rust/Cargo.toml")).unwrap();
    let manifest: toml::Table = toml::from_str(&read("bevy/Cargo.toml")).unwrap();
    let preview = manifest["package"]["name"].as_str().unwrap();
    // A member used only by the standalone preview need not have an
    // entry under workspace.dependencies. Resolve it by its package name.
    let members = workspace["workspace"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| {
            let path = member.as_str().unwrap();
            let manifest: toml::Table =
                toml::from_str(&read(&format!("rust/{path}/Cargo.toml"))).unwrap();
            (
                manifest["package"]["name"].as_str().unwrap().to_owned(),
                path,
            )
        })
        .collect::<BTreeMap<_, _>>();
    for package in lock.package {
        if package.source.is_none() && package.name != preview {
            let path = members
                .get(&package.name)
                .unwrap_or_else(|| panic!("missing local Rust workspace member {}", package.name));
            let trigger = format!("rust/{path}/**");
            assert!(
                paths.contains(trigger.as_str()),
                "missing trigger for {trigger}"
            );
        }
    }
}
