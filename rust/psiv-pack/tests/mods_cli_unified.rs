//! Integration tests for unified `psiv-pack mod <inspect|validate|scaffold>`
//! subcommands built on `kit-ui::cli`.

use std::fs;
use std::process::Command;

use psiv_data::mods::init_mod_dir;
use serde_json::{Value, json};

fn psiv_pack_bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-pack")
}

#[test]
fn mod_inspect_validate_and_scaffold_emit_consistent_json_and_surface_warnings() {
    let scratch = psiv_testkit::scratch_dir("psiv-pack-mods-cli");
    let sandbox = psiv_testkit::sandbox_pack();

    // 1. Scaffold a new starter mod with --json.
    let scaffold_dir = scratch.join("starter-mod");
    let out = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "scaffold",
            scaffold_dir.to_str().unwrap(),
            "--id",
            "starter-mod",
            "--name",
            "Starter Mod",
            "--base",
            "psiv-sandbox",
            "--schemas",
            "docs/schemas",
            "--json",
        ])
        .output()
        .expect("run psiv-pack mod scaffold");
    assert!(
        out.status.success(),
        "scaffold failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let scaffold_json: Value = serde_json::from_slice(&out.stdout).expect("valid scaffold JSON");
    assert_eq!(scaffold_json["ok"], true);
    assert_eq!(scaffold_json["id"], "starter-mod");
    assert!(scaffold_dir.join("mod.json").is_file());
    assert!(scaffold_dir.join(".vscode/settings.json").is_file());

    // Refusing overwrite emits JSON on stdout with exit code 1.
    let dup = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "scaffold",
            scaffold_dir.to_str().unwrap(),
            "--id",
            "starter-mod",
            "--json",
        ])
        .output()
        .expect("run duplicate scaffold");
    assert_eq!(dup.status.code(), Some(1));
    let dup_json: Value = serde_json::from_slice(&dup.stdout).expect("error JSON on stdout");
    assert_eq!(dup_json["ok"], false);
    assert!(dup_json["error"].as_str().is_some());

    // 2. Inspect and validate a presentation mod with a rejected shader warning.
    let bad_shader_mod = scratch.join("shader-warn");
    init_mod_dir(
        &bad_shader_mod,
        &json!({
            "schema_version": 1,
            "id": "shader-warn",
            "name": "Shader Warn",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    fs::create_dir_all(bad_shader_mod.join("assets/shaders")).unwrap();
    fs::write(
        bad_shader_mod.join("assets/shaders/post.crt.wgsl"),
        "@compute @workgroup_size(1) fn cs_main() {}",
    )
    .unwrap();

    let inspect_out = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "inspect",
            "--root",
            sandbox.to_str().unwrap(),
            "--pack",
            bad_shader_mod.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run mod inspect");
    assert!(
        inspect_out.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect_out.stdout)
    );
    let inspect_json: Value = serde_json::from_slice(&inspect_out.stdout).expect("inspect JSON");
    assert_eq!(inspect_json["ready"], true);
    // Presentation-only shader overlay preserves the sandbox root's save scope
    // rather than isolating into a modded save profile.
    assert_eq!(inspect_json["save_scope"], "sandbox");
    assert!(inspect_json["stack_fingerprint"].as_str().is_some());
    assert!(
        !inspect_json["warnings"].as_array().unwrap().is_empty(),
        "shader rejection warning must surface in inspect JSON: {inspect_json}"
    );

    // Non-strict validate passes with warnings surfaced; --strict fails with exit 1 and JSON on stdout.
    let val_nonstrict = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "validate",
            "--root",
            sandbox.to_str().unwrap(),
            "--pack",
            bad_shader_mod.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run mod validate");
    assert!(val_nonstrict.status.success());
    let val_json: Value = serde_json::from_slice(&val_nonstrict.stdout).expect("validate JSON");
    assert_eq!(val_json["ok"], true);
    assert!(!val_json["warnings"].as_array().unwrap().is_empty());

    let val_strict = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "validate",
            "--root",
            sandbox.to_str().unwrap(),
            "--pack",
            bad_shader_mod.to_str().unwrap(),
            "--strict",
            "--json",
        ])
        .output()
        .expect("run mod validate --strict");
    assert_eq!(val_strict.status.code(), Some(1));
    let strict_json: Value = serde_json::from_slice(&val_strict.stdout).expect("strict JSON");
    assert_eq!(strict_json["ok"], false);

    // Missing explicit --pack fails with JSON on stdout and exit 1.
    let missing_pack = scratch.join("does-not-exist");
    let bad_pack = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "validate",
            "--root",
            sandbox.to_str().unwrap(),
            "--pack",
            missing_pack.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run mod validate missing pack");
    assert_eq!(bad_pack.status.code(), Some(1));
    let bad_json: Value = serde_json::from_slice(&bad_pack.stdout).expect("missing pack JSON");
    assert_eq!(bad_json["ok"], false);
    assert!(!bad_json["errors"].as_array().unwrap().is_empty());
}
