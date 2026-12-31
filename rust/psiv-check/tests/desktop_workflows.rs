//! Invariants for the desktop and release GitHub Actions workflows so runner
//! caches, cancellation, pinned action hashes, and release path scopes stay
//! aligned with the workspace graph.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use yaml_rust2::{Yaml, YamlLoader};

const PLATFORMS_WORKFLOW: &str = ".github/workflows/platforms.yml";
const BEVY_PLATFORMS_WORKFLOW: &str = ".github/workflows/bevy-platforms.yml";
const RELEASE_WORKFLOW: &str = ".github/workflows/release.yml";

fn read(path: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

fn load_workflow(path: &str) -> Yaml {
    let docs = YamlLoader::load_from_str(&read(path))
        .unwrap_or_else(|e| panic!("invalid YAML in {path}: {e}"));
    let [doc] = &docs[..] else {
        panic!("expected a single YAML document in {path}");
    };
    doc.clone()
}

fn string_set(node: &Yaml, context: &str) -> BTreeSet<String> {
    node.as_vec()
        .unwrap_or_else(|| panic!("{context}: expected a YAML sequence"))
        .iter()
        .map(|item| {
            item.as_str()
                .unwrap_or_else(|| panic!("{context}: expected string item"))
                .to_owned()
        })
        .collect()
}

fn collect_dep_table_keys(table: &toml::Table, deps: &mut BTreeSet<String>) {
    for section in ["dependencies", "build-dependencies"] {
        if let Some(entries) = table.get(section).and_then(toml::Value::as_table) {
            for (key, value) in entries {
                let pkg = value
                    .as_table()
                    .and_then(|t| t.get("package"))
                    .and_then(toml::Value::as_str)
                    .unwrap_or(key);
                deps.insert(pkg.to_owned());
            }
        }
    }
    if let Some(targets) = table.get("target").and_then(toml::Value::as_table) {
        for cfg in targets.values().filter_map(toml::Value::as_table) {
            collect_dep_table_keys(cfg, deps);
        }
    }
}

fn release_transitive_members() -> (BTreeSet<String>, BTreeSet<String>) {
    let workspace: toml::Table = toml::from_str(&read("rust/Cargo.toml")).unwrap();
    let mut name_to_member = BTreeMap::new();
    let mut deps_by_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for member in workspace["workspace"]["members"].as_array().unwrap() {
        let member_dir = member.as_str().unwrap().to_owned();
        let manifest: toml::Table =
            toml::from_str(&read(&format!("rust/{member_dir}/Cargo.toml"))).unwrap();
        let pkg_name = manifest["package"]["name"].as_str().unwrap().to_owned();
        let mut direct_deps = BTreeSet::new();
        collect_dep_table_keys(&manifest, &mut direct_deps);
        name_to_member.insert(pkg_name.clone(), member_dir);
        deps_by_name.insert(pkg_name, direct_deps);
    }

    let bevy_manifest: toml::Table = toml::from_str(&read("bevy/Cargo.toml")).unwrap();
    let bevy_pkg_name = bevy_manifest["package"]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut bevy_deps = BTreeSet::new();
    collect_dep_table_keys(&bevy_manifest, &mut bevy_deps);
    deps_by_name.insert(bevy_pkg_name.clone(), bevy_deps);

    let mut visited = BTreeSet::new();
    let mut stack: Vec<String> = [bevy_pkg_name.as_str(), "psiv-pack", "psiv-release"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    while let Some(name) = stack.pop() {
        if !visited.insert(name.clone()) {
            continue;
        }
        if let Some(deps) = deps_by_name.get(&name) {
            for dep in deps {
                if name_to_member.contains_key(dep) && !visited.contains(dep) {
                    stack.push(dep.clone());
                }
            }
        }
    }

    let mut included = BTreeSet::new();
    let mut excluded = BTreeSet::new();
    for (name, member_dir) in name_to_member {
        if visited.contains(&name) {
            included.insert(member_dir);
        } else {
            excluded.insert(member_dir);
        }
    }
    (included, excluded)
}

fn find_step<'a>(job: &'a Yaml, uses_prefix: &str, context: &str) -> &'a Yaml {
    job["steps"]
        .as_vec()
        .unwrap_or_else(|| panic!("{context}: missing steps"))
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|u| u.starts_with(uses_prefix))
        })
        .unwrap_or_else(|| panic!("{context}: missing step using {uses_prefix}"))
}

#[test]
fn release_workflow_scopes_rust_triggers_and_caches_non_tag_builds() {
    let workflow = load_workflow(RELEASE_WORKFLOW);
    let paths = string_set(&workflow["on"]["pull_request"]["paths"], RELEASE_WORKFLOW);

    assert!(
        !paths.contains("rust/**"),
        "{RELEASE_WORKFLOW} should scope pull_request paths to release crates instead of rust/**"
    );

    let (release_members, non_release_members) = release_transitive_members();
    for member in &release_members {
        let trigger = format!("rust/{member}/**");
        assert!(
            paths.contains(&trigger),
            "{RELEASE_WORKFLOW}: missing pull_request trigger {trigger}"
        );
    }
    for member in &non_release_members {
        let trigger = format!("rust/{member}/**");
        assert!(
            !paths.contains(&trigger),
            "{RELEASE_WORKFLOW}: non-release crate {trigger} should not trigger release CI"
        );
    }

    for required in [
        RELEASE_WORKFLOW,
        "bevy/Cargo.toml",
        "bevy/Cargo.lock",
        "bevy/**",
        "packs/sandbox/**",
        "oracle/fixtures/battle_animation_remainder.json",
        "rust/Cargo.toml",
        "rust/Cargo.lock",
        "rust-toolchain.toml",
        "LICENSE",
        "docs/PLAYING.md",
        ".gitattributes",
    ] {
        assert!(
            paths.contains(required),
            "{RELEASE_WORKFLOW}: missing pull_request trigger {required}"
        );
    }

    for forbidden in [
        ".godot-version",
        "godot/export_presets.cfg",
        "godot/field.tscn",
        "godot/project.godot",
        "godot/psiv.gdextension",
        "godot/psiv.gdextension.uid",
        "tools/godot-downloads.json",
        "tools/godot.py",
    ] {
        assert!(
            !paths.contains(forbidden),
            "{RELEASE_WORKFLOW}: Godot trigger {forbidden} should not trigger Bevy release CI"
        );
    }

    let concurrency = &workflow["concurrency"];
    assert_eq!(
        concurrency["cancel-in-progress"].as_str(),
        Some("${{ github.event_name == 'pull_request' }}"),
        "{RELEASE_WORKFLOW}: cancel-in-progress must only cancel pull_request runs"
    );
    let group = concurrency["group"].as_str().unwrap_or("");
    assert!(
        group.contains("github.event.pull_request.number") && group.contains("github.ref"),
        "{RELEASE_WORKFLOW}: concurrency.group must distinguish PRs from tags/refs: {group}"
    );

    for job_name in ["build", "notices", "package"] {
        let job = &workflow["jobs"][job_name];
        assert_eq!(
            job["env"]["CARGO_INCREMENTAL"].as_str(),
            Some("0"),
            "{RELEASE_WORKFLOW} job `{job_name}` must set CARGO_INCREMENTAL=0"
        );
    }

    let expected_matrix = [
        ("linux", "ubuntu-22.04"),
        ("windows", "windows-latest"),
        ("macos", "macos-15"),
    ];
    for job_name in ["build", "package"] {
        let include = workflow["jobs"][job_name]["strategy"]["matrix"]["include"]
            .as_vec()
            .unwrap_or_else(|| {
                panic!("{RELEASE_WORKFLOW} job `{job_name}`: missing matrix.include")
            });
        let actual: Vec<_> = include
            .iter()
            .map(|row| {
                (
                    row["platform"].as_str().expect("matrix platform string"),
                    row["os"].as_str().expect("matrix os string"),
                )
            })
            .collect();
        assert_eq!(
            actual, expected_matrix,
            "{RELEASE_WORKFLOW} job `{job_name}` must keep build/package runners aligned and pin macos-15"
        );
    }
    assert_eq!(
        workflow["jobs"]["notices"]["runs-on"].as_str(),
        Some("ubuntu-22.04"),
        "{RELEASE_WORKFLOW} job `notices` must match the Linux build runner"
    );

    let build_cache = find_step(
        &workflow["jobs"]["build"],
        "actions/cache@",
        "release build",
    );
    assert_eq!(build_cache["if"].as_str(), Some("github.ref_type != 'tag'"));
    let build_key = build_cache["with"]["key"].as_str().unwrap_or("");
    let expected_build_key = "release-build-${{ matrix.platform }}-${{ matrix.os }}-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('bevy/Cargo.lock', 'rust/Cargo.lock', 'rust-toolchain.toml') }}";
    assert_eq!(build_key, expected_build_key);
    let build_path = build_cache["with"]["path"].as_str().unwrap_or("");
    assert!(
        build_path.contains("bevy/target")
            && build_path.contains("rust/target")
            && build_path.contains("~/.cargo/registry/cache"),
        "unexpected release build cache path: {build_path}"
    );

    for (job_name, expected_key) in [
        (
            "notices",
            build_key
                .replace("${{ matrix.platform }}", "linux")
                .replace("${{ matrix.os }}", "ubuntu-22.04"),
        ),
        ("package", build_key.to_owned()),
    ] {
        let restore = find_step(
            &workflow["jobs"][job_name],
            "actions/cache/restore@",
            job_name,
        );
        assert_eq!(restore["if"].as_str(), Some("github.ref_type != 'tag'"));
        assert_eq!(
            restore["with"]["key"].as_str(),
            Some(expected_key.as_str()),
            "unexpected restore key for {job_name}"
        );
        let path = restore["with"]["path"].as_str().unwrap_or("");
        assert!(
            path.contains("bevy/target")
                && path.contains("rust/target")
                && path.contains("~/.cargo/registry/cache"),
            "unexpected restore path for {job_name}: {path}"
        );
    }
}

#[test]
fn desktop_platform_workflows_cancel_superseded_runs_and_cache_builds() {
    let specs = [
        (
            PLATFORMS_WORKFLOW,
            "rust",
            "platforms",
            "PSIV (portabilité)/rust/Cargo.lock",
            "PSIV (portabilité)/rust/target",
        ),
        (
            BEVY_PLATFORMS_WORKFLOW,
            "bevy",
            "bevy-platforms",
            "PSIV (portabilité)/bevy/Cargo.lock",
            "PSIV (portabilité)/bevy/target",
        ),
    ];

    for (path, job_name, prefix, lockfile, target_dir) in specs {
        let workflow = load_workflow(path);
        let concurrency = &workflow["concurrency"];
        assert_eq!(
            concurrency["cancel-in-progress"].as_bool(),
            Some(true),
            "{path}: concurrency.cancel-in-progress must be true"
        );
        let group = concurrency["group"].as_str().unwrap_or("");
        assert!(
            group.contains("github.event.pull_request.number") && group.contains("github.ref"),
            "{path}: concurrency.group must distinguish PRs from main pushes: {group}"
        );

        let job = &workflow["jobs"][job_name];
        let runners = string_set(&job["strategy"]["matrix"]["os"], path);
        assert!(
            runners.contains("macos-15") && runners.contains("windows-latest"),
            "{path}: job `{job_name}` must run on macos-15 and windows-latest, got {runners:?}"
        );
        assert!(
            !runners.contains("macos-latest"),
            "{path}: job `{job_name}` must pin macos-15 instead of macos-latest"
        );
        let timeout = job["timeout-minutes"]
            .as_i64()
            .unwrap_or_else(|| panic!("{path}: job `{job_name}` must set timeout-minutes"));
        assert!(
            (1..=60).contains(&timeout),
            "{path}: timeout-minutes must be in 1..=60, got {timeout}"
        );
        assert_eq!(job["env"]["CARGO_INCREMENTAL"].as_str(), Some("0"));
        assert_eq!(job["env"]["CARGO_PROFILE_TEST_DEBUG"].as_str(), Some("0"));

        let cache = find_step(job, "actions/cache@", path);
        let expected_key = format!(
            "{prefix}-${{{{ matrix.os }}}}-${{{{ runner.os }}}}-${{{{ runner.arch }}}}-${{{{ hashFiles('{lockfile}', 'PSIV (portabilité)/rust-toolchain.toml') }}}}"
        );
        assert_eq!(
            cache["with"]["key"].as_str(),
            Some(expected_key.as_str()),
            "{path}: unexpected cache key"
        );
        let cache_path = cache["with"]["path"].as_str().unwrap_or("");
        assert!(
            cache_path.contains("~/.cargo/registry/cache") && cache_path.contains(target_dir),
            "{path}: cache path must include registry cache and `{target_dir}`: {cache_path}"
        );
    }
}

#[test]
fn desktop_workflows_pin_every_action_to_a_commit_hash() {
    for path in [
        PLATFORMS_WORKFLOW,
        BEVY_PLATFORMS_WORKFLOW,
        RELEASE_WORKFLOW,
    ] {
        let workflow = load_workflow(path);
        let jobs = workflow["jobs"]
            .as_hash()
            .unwrap_or_else(|| panic!("{path}: missing jobs map"));
        for (job_key, job) in jobs {
            let job_name = job_key.as_str().unwrap_or("<unknown>");
            let steps = job["steps"]
                .as_vec()
                .unwrap_or_else(|| panic!("{path} job `{job_name}`: missing steps"));
            for step in steps {
                let Some(uses) = step["uses"].as_str() else {
                    continue;
                };
                let Some((_, sha)) = uses.split_once('@') else {
                    panic!("{path} job `{job_name}` uses unpinned action `{uses}`");
                };
                assert!(
                    sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                    "{path} job `{job_name}` action `{uses}` is not pinned to a 40-char lowercase SHA"
                );
            }
        }
    }
}
