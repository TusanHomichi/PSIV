//! Override precedence, source-install target resolution, and verifier freshness.

use crate::support::{
    ENV_NATIVE, ENV_ORACLE, ENV_SCENE, Fixture, MANIFEST, NATIVE, ORACLE, SCENE,
    assert_identity_requests, assert_mapping, assert_no_cargo, assert_no_hold_or_build,
    assert_refused, identity_for, write_file, write_identity_script, write_marker_script,
};
use std::fs;
use std::path::{Path, PathBuf};

const PRODUCTION_MANIFEST: &str = include_str!("../../../psiv-native-verify/build-inputs.txt");

fn run_with_target(fixture: &Fixture, target: &str, args: &[&str]) -> std::process::Output {
    fixture
        .command(args)
        .env("CARGO_TARGET_DIR", target)
        .output()
        .expect("run psiv-gate helpers")
}

#[test]
fn packaged_overrides_map_only_selected_keys_absolutely_without_sources_cargo_or_holds() {
    let fixture = Fixture::new("helpers-resolution-overrides");
    let empty_root = fixture.base.join("empty packaged root");
    fs::create_dir_all(&empty_root).unwrap();
    let packaged = fixture.base.join("packaged helpers with spaces");
    fs::create_dir_all(&packaged).unwrap();
    let invoke_marker = fixture.base.join("override was executed");
    let native = write_marker_script(&packaged.join(NATIVE), &invoke_marker);
    let scene = write_marker_script(&packaged.join(SCENE), &invoke_marker);
    let oracle = write_marker_script(&packaged.join(ORACLE), &invoke_marker);

    let args = [
        "--root",
        empty_root.to_str().unwrap(),
        "--check",
        NATIVE,
        SCENE,
        ORACLE,
    ];
    let output = fixture
        .command(&args)
        .env(ENV_NATIVE, &native)
        .env(ENV_SCENE, &scene)
        .env(ENV_ORACLE, &oracle)
        .output()
        .unwrap();
    assert_mapping(
        &output,
        &[
            (ENV_NATIVE, native.as_path()),
            (ENV_SCENE, scene.as_path()),
            (ENV_ORACLE, oracle.as_path()),
        ],
    );
    assert_no_cargo(&fixture);
    assert!(!fixture.lock.exists());
    assert!(!empty_root.join("build").exists());
    assert!(!invoke_marker.exists(), "packaged override was executed");

    let relative = Path::new("packaged relative/psiv-oracle");
    let relative_marker = fixture.base.join("relative override was executed");
    let relative_oracle = write_marker_script(&fixture.caller.join(relative), &relative_marker);
    let second = fixture
        .command(&["--root", fixture.root_arg(), "--check", ORACLE, SCENE])
        .env(ENV_SCENE, &scene)
        .env(ENV_ORACLE, relative)
        .output()
        .unwrap();
    assert_mapping(
        &second,
        &[
            (ENV_SCENE, scene.as_path()),
            (ENV_ORACLE, relative_oracle.as_path()),
        ],
    );
    assert_no_cargo(&fixture);
    assert!(!fixture.lock.exists());
    assert!(!fixture.root.join("build").exists());
    assert!(!invoke_marker.exists());
    assert!(!relative_marker.exists());
}

#[test]
fn verifier_freshness_checks_helper_target_debug_release_then_workspace_debug_release() {
    let fixture = Fixture::new("helpers-resolution-order");
    let workspace = fixture.default_workspace();
    let candidates = [
        workspace.join("rust-helpers/debug").join(NATIVE),
        workspace.join("rust-helpers/release").join(NATIVE),
        workspace.join("debug").join(NATIVE),
        workspace.join("release").join(NATIVE),
    ];
    let logs: Vec<_> = (0..candidates.len())
        .map(|index| fixture.logs.join(format!("candidate {index}.log")))
        .collect();
    for (candidate, log) in candidates.iter().zip(&logs) {
        fixture.write_current_identity(candidate, log);
    }

    for (index, expected) in candidates.iter().enumerate() {
        let output = fixture.helpers(&["--check"], &[NATIVE]);
        assert_mapping(&output, &[(ENV_NATIVE, expected.as_path())]);
        assert_no_hold_or_build(&fixture);
        assert_identity_requests(&logs[index], 1);
        for later in &logs[index + 1..] {
            assert_identity_requests(later, 0);
        }
        fs::remove_file(expected).unwrap();
    }

    let missing = fixture.helpers(&["--check"], &[NATIVE]);
    assert_refused(&missing, "no verifier candidate remains");
    assert_no_hold_or_build(&fixture);
}

#[test]
fn stale_earlier_candidate_is_skipped_for_a_later_current_candidate() {
    let fixture = Fixture::new("helpers-resolution-skip");
    let workspace = fixture.default_workspace();
    let stale = workspace.join("rust-helpers/debug").join(NATIVE);
    let stale_log = fixture.logs.join("stale candidate.log");
    write_identity_script(&stale, &stale_log, r#"{"stale":true}"#, 0);
    let current = workspace.join("rust-helpers/release").join(NATIVE);
    let current_log = fixture.logs.join("current candidate.log");
    fixture.write_current_identity(&current, &current_log);

    let output = fixture.helpers(&[], &[NATIVE]);
    assert_mapping(&output, &[(ENV_NATIVE, current.as_path())]);
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&stale_log, 1);
    assert_identity_requests(&current_log, 1);
}

#[test]
fn changing_a_listed_input_invalidates_the_verifier_for_check() {
    let fixture = Fixture::new("helpers-resolution-input-change");
    let workspace = fixture.default_workspace();
    let candidate = workspace.join("rust-helpers/debug").join(NATIVE);
    let request_log = fixture.logs.join("input change request.log");
    fixture.write_current_identity(&candidate, &request_log);

    let fresh = fixture.helpers(&["--check"], &[NATIVE]);
    assert_mapping(&fresh, &[(ENV_NATIVE, candidate.as_path())]);
    crate::support::assert_identity_requests(&request_log, 1);

    let input = fixture.root.join("rust/psiv-compare/Cargo.toml");
    let mut contents = fs::read(&input).unwrap();
    contents.extend_from_slice(b"\n# changed\n");
    fs::write(&input, contents).unwrap();

    let stale = fixture.helpers(&["--check"], &[NATIVE]);
    assert_refused(&stale, "changed listed input");
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&request_log, 2);
}

#[test]
fn cargo_target_dir_is_caller_relative_and_space_safe_for_candidates() {
    let fixture = Fixture::new("helpers-resolution-target");
    let relative_target = "custom target dir with spaces";
    let caller_workspace = fixture.caller.join(relative_target);
    let caller_candidate = caller_workspace.join("release").join(NATIVE);
    let caller_log = fixture.logs.join("caller target request.log");
    fixture.write_current_identity(&caller_candidate, &caller_log);
    let root_decoy = fixture
        .root
        .join(relative_target)
        .join("release")
        .join(NATIVE);
    let decoy_log = fixture.logs.join("root target decoy request.log");
    fixture.write_current_identity(&root_decoy, &decoy_log);

    let output = run_with_target(
        &fixture,
        relative_target,
        &["--root", fixture.root_arg(), "--check", NATIVE],
    );
    assert_mapping(&output, &[(ENV_NATIVE, caller_candidate.as_path())]);
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&caller_log, 1);
    assert_identity_requests(&decoy_log, 0);
}

#[test]
fn native_target_config_reuses_checked_products_without_scanning_foreign_directories() {
    for helper_target in [true, false] {
        let f = Fixture::new("helpers-native-config");
        let workspace = f.default_workspace();
        let base = if helper_target {
            f.helper_target(&workspace)
        } else {
            workspace
        };
        let product = base
            .join(env!("PSIV_GATE_TARGET"))
            .join("release")
            .join(NATIVE);
        let unexpected = f.logs.join("unrelated invoked");
        for subdir in ["unrelated", "another-target"] {
            write_marker_script(&base.join(subdir).join("release").join(NATIVE), &unexpected);
        }
        let escaping_target = Path::new("..").join("escape");
        let call = || {
            f.command(&["--root", f.root_arg(), "--check", NATIVE])
                .env("CARGO_BUILD_TARGET", &escaping_target)
                .output()
                .unwrap()
        };
        write_marker_script(
            &base.join(&escaping_target).join("release").join(NATIVE),
            &unexpected,
        );
        assert_refused(&call(), "unrelated and escaping products");
        f.write_current_identity(&product, &f.logs.join("native"));
        assert_mapping(
            &f.helpers(&["--check"], &[NATIVE]),
            &[(ENV_NATIVE, &product)],
        );
        assert!(!unexpected.exists());
        assert_no_cargo(&f);
        assert!(!f.lock.exists());
    }
}

fn install_production_manifest(fixture: &Fixture, request_log: &Path) -> (Vec<String>, PathBuf) {
    let names: Vec<String> = PRODUCTION_MANIFEST.lines().map(str::to_owned).collect();
    assert!(
        names.windows(2).all(|pair| pair[0] < pair[1]),
        "production build manifest must be sorted and unique"
    );
    assert!(
        names.iter().any(|name| name == MANIFEST),
        "production build manifest must list itself"
    );
    write_file(&fixture.root.join(MANIFEST), PRODUCTION_MANIFEST.as_bytes());
    for name in &names {
        if name != MANIFEST {
            write_file(
                &fixture.root.join(name),
                format!("synthetic production contents for {name}\n").as_bytes(),
            );
        }
    }
    let expected = identity_for(&fixture.root, &names);
    let response = serde_json::to_string(&expected).expect("serialize production identity");
    let candidate = fixture
        .default_workspace()
        .join("rust-helpers/debug")
        .join(NATIVE);
    write_identity_script(&candidate, request_log, &response, 0);
    (names, candidate)
}

#[test]
fn launcher_uses_the_verified_build_manifest() {
    // The production_embeds suite checks this file against the production
    // module graph; here the actual manifest bytes drive helpers --check.
    let fixture = Fixture::new("helpers-resolution-production-manifest");
    let request_log = fixture.logs.join("production manifest request.log");
    let (_, candidate) = install_production_manifest(&fixture, &request_log);

    let output = fixture.helpers(&["--check"], &[NATIVE]);
    assert_mapping(&output, &[(ENV_NATIVE, candidate.as_path())]);
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&request_log, 1);
}

#[test]
fn linked_dependency_changes_invalidate_cached_helper_and_irrelevant_files_do_not() {
    let fixture = Fixture::new("helpers-resolution-production-inputs");
    let request_log = fixture.logs.join("production inputs request.log");
    let (manifest_names, candidate) = install_production_manifest(&fixture, &request_log);

    let mutated_inputs = [
        "rust/psiv-gate/src/supervise.rs",
        "rust/psiv-gate/Cargo.toml",
        "rust/psiv-compare/src/lib.rs",
        "rust/psiv-compare/Cargo.toml",
        "rust/psiv-exit-leaks/src/lib.rs",
        "rust/psiv-exit-leaks/Cargo.toml",
        "rust/psiv-oracle/src/host_binary/launch.rs",
        "rust/psiv-oracle/Cargo.toml",
        "rust/psiv-pack/src/png.rs",
        "rust/psiv-pack/Cargo.toml",
        "rust/psiv-core/src/replay/mod.rs",
        "rust/psiv-core/Cargo.toml",
        "rust/psiv-data/src/lib.rs",
        "rust/psiv-data/Cargo.toml",
        "rust/psiv-runtime/src/lib.rs",
        "rust/psiv-runtime/Cargo.toml",
        "tools/certify_flags.json",
        "oracle/fixtures/battle_animation_remainder.json",
    ];
    for mutated in mutated_inputs {
        assert!(
            manifest_names.iter().any(|name| name == mutated),
            "production build manifest no longer lists linked input {mutated}"
        );
    }
    let ignored_inputs: [(&str, &[u8]); 19] = [
        ("rust/psiv-gate/src/main.rs", b"changed bin"),
        ("rust/psiv-gate/src/gate.rs", b"changed gate"),
        ("rust/psiv-gate/src/lock_cli/mod.rs", b"changed lock cli"),
        ("rust/psiv-gate/commands.json", b"{}"),
        ("rust/psiv-compare/src/main.rs", b"changed bin"),
        (
            "rust/psiv-compare/src/bin/psiv-scene-loads.rs",
            b"changed bin",
        ),
        ("rust/psiv-compare/src/tests.rs", b"changed test"),
        ("rust/psiv-exit-leaks/src/main.rs", b"changed bin"),
        ("rust/psiv-oracle/src/main.rs", b"changed bin"),
        ("rust/psiv-pack/src/main.rs", b"changed bin"),
        ("rust/psiv-native-verify/src/tests.rs", b"changed test"),
        ("rust/psiv-testkit/src/lib.rs", b"changed dev dep"),
        ("rust/psiv-godot/src/lib.rs", b"changed unlinked crate"),
        ("Phantasy Star IV (USA).md", b"\x80\xffprivate rom bytes"),
        ("runtime-pack/manifest.json", b"\x80\xffprivate pack"),
        ("reference/ps4disasm/ps4.asm", b"private disasm"),
        ("saves/slot_1.sram", b"\x80\xffprivate save"),
        ("oracle/frames/frame_1.png", b"\x89PNG\x00\xff"),
        (
            "oracle/fixtures/battle_animation_art/enemy.png",
            b"\x89PNG\x00\xff",
        ),
    ];
    for (ignored, _) in ignored_inputs {
        assert!(
            !manifest_names.iter().any(|name| name == ignored),
            "ignored path {ignored} is listed in the production build manifest"
        );
    }

    let good = fixture.helpers(&["--check"], &[NATIVE]);
    assert_mapping(&good, &[(ENV_NATIVE, candidate.as_path())]);
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&request_log, 1);

    for (index, mutated) in mutated_inputs.iter().enumerate() {
        let target = fixture.root.join(mutated);
        let original = fs::read(&target)
            .unwrap_or_else(|error| panic!("read production input {mutated}: {error}"));
        write_file(
            &target,
            format!("mutated synthetic contents for {mutated}\n").as_bytes(),
        );
        let output = fixture.helpers(&["--check"], &[NATIVE]);
        let stderr = assert_refused(&output, mutated);
        assert!(
            stderr.contains("missing or stale"),
            "{mutated}: expected freshness refusal, got {stderr}"
        );
        assert_no_hold_or_build(&fixture);
        assert_identity_requests(&request_log, index + 2);
        write_file(&target, &original);
    }

    let restored = fixture.helpers(&["--check"], &[NATIVE]);
    assert_mapping(&restored, &[(ENV_NATIVE, candidate.as_path())]);
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&request_log, mutated_inputs.len() + 2);

    for (ignored, payload) in ignored_inputs {
        let path = fixture.root.join(ignored);
        write_file(&path, payload);
        assert_eq!(
            fs::read(&path)
                .unwrap_or_else(|error| panic!("read ignored input {ignored}: {error}"))
                .as_slice(),
            payload,
            "{ignored}: synthetic payload was not written"
        );
    }
    let irrelevant = fixture.helpers(&["--check"], &[NATIVE]);
    assert_mapping(&irrelevant, &[(ENV_NATIVE, candidate.as_path())]);
    assert_no_hold_or_build(&fixture);
    assert_identity_requests(&request_log, mutated_inputs.len() + 3);
}
