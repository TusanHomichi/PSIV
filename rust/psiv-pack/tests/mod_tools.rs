//! Zero-ROM CLI integration tests for Wave 4A mod tools & pack self-check:
//! - `psiv-pack mod init` (templates, `--requires`, `--total-conversion`, `--entry-map`,
//!   `--entry-spawn`, `--example`, `--schemas-dir`, `.vscode/settings.json`)
//! - `psiv-pack mod check --strict`
//! - `psiv-pack mod map-export` / `psiv-pack mod map-import`
//! - `psiv-pack verify <pack-dir>` (positive + negative controls on `packs/sandbox`)

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-pack")
}

fn sandbox_pack() -> PathBuf {
    psiv_testkit::sandbox_pack()
}

fn run_psiv_pack<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    Command::new(bin())
        .args(args)
        .output()
        .expect("spawn psiv-pack")
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

#[test]
fn mod_init_templates_vscode_schemas_and_example_pass_strict_check() {
    let pack = sandbox_pack();
    let scratch = psiv_testkit::scratch_dir("mod-tools-init");

    // 1. Prerequisite mod so we can test `--requires`.
    let base_mod = scratch.join("core-lib");
    let out = run_psiv_pack([
        "mod",
        "init",
        base_mod.to_str().unwrap(),
        "--id",
        "core-lib",
        "--name",
        "Core Lib",
    ]);
    assert!(
        out.status.success(),
        "init core-lib failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(base_mod.join("scenes").is_dir());
    assert!(base_mod.join(".vscode/settings.json").is_file());

    // 2. Full-featured mod init with `--requires`, `--entry-map`, `--entry-spawn`,
    //    `--example`, and `--schemas-dir`.
    let schemas_dir = scratch.join("schemas");
    fs::create_dir_all(&schemas_dir).unwrap();
    fs::write(schemas_dir.join("mod.schema.json"), "{}\n").unwrap();

    let campaign_mod = scratch.join("mods/starlight");
    let out = run_psiv_pack([
        "mod",
        "init",
        campaign_mod.to_str().unwrap(),
        "--id",
        "starlight",
        "--name",
        "Starlight Campaign",
        "--version",
        "0.2.0",
        "--author",
        "Fieldmouse",
        "--requires",
        "core-lib",
        "--entry-map",
        "0x010",
        "--entry-spawn",
        "0",
        "--example",
        "--schemas-dir",
        schemas_dir.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "init starlight failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(campaign_mod.join("mod.json")).unwrap()).unwrap();
    assert_eq!(manifest["id"], "starlight");
    assert_eq!(manifest["requires"], json!({"core-lib": "*"}));
    assert_eq!(manifest["kind"], "overlay");
    assert_eq!(manifest["game"]["psiv"]["entry_map"], 16);
    assert_eq!(manifest["game"]["psiv"]["entry_spawn"], 0);

    let expected_schemas = ["..", "..", "schemas"].join("/");
    let vscode: Value = serde_json::from_str(
        &fs::read_to_string(campaign_mod.join(".vscode/settings.json")).unwrap(),
    )
    .unwrap();
    let schemas = vscode["json.schemas"].as_array().unwrap();
    assert!(schemas.iter().any(|e| {
        e["fileMatch"] == json!(["/mod.json"])
            && e["url"] == json!(format!("{expected_schemas}/mod.schema.json"))
    }));
    assert!(schemas.iter().any(|e| {
        e["fileMatch"] == json!(["/patches/maps/*.json"])
            && e["url"] == json!(format!("{expected_schemas}/patches/map.schema.json"))
    }));
    assert!(schemas.iter().any(|e| {
        e["fileMatch"] == json!(["/scenes/*.json"])
            && e["url"] == json!(format!("{expected_schemas}/scene.schema.json"))
    }));

    assert!(campaign_mod.join("scenes/welcome.script").is_file());
    assert!(campaign_mod.join("patches/battle/enemies.json").is_file());

    // 3. `psiv-pack mod check --strict` passes on both mods together.
    let check = run_psiv_pack([
        "mod",
        "check",
        "--strict",
        pack.to_str().unwrap(),
        base_mod.to_str().unwrap(),
        campaign_mod.to_str().unwrap(),
    ]);
    assert!(
        check.status.success(),
        "mod check --strict failed: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let stdout = String::from_utf8_lossy(&check.stdout);
    assert!(stdout.contains("ok: 2 mod(s)"), "{stdout}");
    assert!(stdout.contains("1 mod scene(s)"), "{stdout}");

    // 4. `--total-conversion` writes `kind: total_conversion`, a root that must
    //    carry the whole game: a folder of edits alone is refused.
    let tc_mod = scratch.join("mods/standalone-tc");
    let tc_init = run_psiv_pack([
        "mod",
        "init",
        tc_mod.to_str().unwrap(),
        "--id",
        "standalone-tc",
        "--total-conversion",
        "--entry-map",
        "0x010",
        "--entry-spawn",
        "0",
    ]);
    assert!(
        tc_init.status.success(),
        "init standalone-tc failed: {}",
        String::from_utf8_lossy(&tc_init.stderr)
    );
    let tc_manifest: Value =
        serde_json::from_str(&fs::read_to_string(tc_mod.join("mod.json")).unwrap()).unwrap();
    assert_eq!(tc_manifest["kind"], "total_conversion");
    assert_eq!(tc_manifest["game"]["psiv"]["entry_map"], 16);
    assert_eq!(tc_manifest["game"]["psiv"]["entry_spawn"], 0);

    let tc_check = run_psiv_pack([
        "mod",
        "check",
        "--strict",
        pack.to_str().unwrap(),
        tc_mod.to_str().unwrap(),
    ]);
    assert!(!tc_check.status.success(), "incomplete TC must be rejected");
    let tc_err = String::from_utf8_lossy(&tc_check.stderr);
    assert!(tc_err.contains("manifest.json"), "{tc_err}");
}

#[test]
fn mod_check_strict_fails_on_shareability_warning_while_default_warns_only() {
    let pack = sandbox_pack();
    let scratch = psiv_testkit::scratch_dir("mod-tools-strict");
    let mod_dir = scratch.join("leaked-base-png");

    let init = run_psiv_pack([
        "mod",
        "init",
        mod_dir.to_str().unwrap(),
        "--id",
        "leaked-base-png",
    ]);
    assert!(init.status.success());

    // Copy an unmodified base PNG into `assets/` to trigger `IdenticalBaseAsset` warning.
    fs::create_dir_all(mod_dir.join("assets/maps")).unwrap();
    fs::copy(
        pack.join("maps/010_SandboxTown.png"),
        mod_dir.join("assets/maps/010_SandboxTown.png"),
    )
    .unwrap();

    // Default `mod check` warns on stderr and exits 0.
    let lenient = run_psiv_pack([
        "mod",
        "check",
        pack.to_str().unwrap(),
        mod_dir.to_str().unwrap(),
    ]);
    assert!(
        lenient.status.success(),
        "default check should exit 0 on warning: {}",
        String::from_utf8_lossy(&lenient.stderr)
    );
    let lenient_stderr = String::from_utf8_lossy(&lenient.stderr);
    assert!(lenient_stderr.contains("warning:"), "{lenient_stderr}");

    // Trailing `--strict` exits non-zero.
    let strict_after = run_psiv_pack([
        "mod",
        "check",
        pack.to_str().unwrap(),
        mod_dir.to_str().unwrap(),
        "--strict",
    ]);
    assert!(!strict_after.status.success(), "strict check must fail");
    let strict_stderr = String::from_utf8_lossy(&strict_after.stderr);
    assert!(
        strict_stderr.contains("strict check failed"),
        "{strict_stderr}"
    );

    // Leading `--strict` (position-independent) also exits non-zero.
    let strict_before = run_psiv_pack([
        "mod",
        "check",
        "--strict",
        pack.to_str().unwrap(),
        mod_dir.to_str().unwrap(),
    ]);
    assert!(!strict_before.status.success());
}

#[test]
fn mod_map_export_and_import_cli_round_trip_with_half_cell_npc_and_strict_check() {
    let pack = sandbox_pack();
    let scratch = psiv_testkit::scratch_dir("mod-tools-tiled-cli");
    let tmj_path = scratch.join("010_SandboxTown.tmj");
    let mod_dir = scratch.join("tiled-cli-mod");

    let init = run_psiv_pack([
        "mod",
        "init",
        mod_dir.to_str().unwrap(),
        "--id",
        "tiled-cli-mod",
    ]);
    assert!(init.status.success());

    // 1. Export SandboxTown to `.tmj`.
    let export = run_psiv_pack([
        "mod",
        "map-export",
        pack.to_str().unwrap(),
        "0x010",
        tmj_path.to_str().unwrap(),
    ]);
    assert!(
        export.status.success(),
        "map-export failed: {}",
        String::from_utf8_lossy(&export.stderr)
    );
    assert!(tmj_path.is_file());

    // 2. Importing unmodified `.tmj` writes no patch.
    let noop_import = run_psiv_pack([
        "mod",
        "map-import",
        pack.to_str().unwrap(),
        tmj_path.to_str().unwrap(),
        mod_dir.to_str().unwrap(),
    ]);
    assert!(
        noop_import.status.success(),
        "noop map-import failed: {}",
        String::from_utf8_lossy(&noop_import.stderr)
    );
    assert!(
        String::from_utf8_lossy(&noop_import.stdout).contains("no changes"),
        "{}",
        String::from_utf8_lossy(&noop_import.stdout)
    );
    assert!(!mod_dir.join("patches/maps/010_SandboxTown.json").exists());

    // 3. Edit the exported `.tmj`: change one collision cell to water (GID 10 = code 9)
    //    and shift NPC 0 to 8px half-cell (136, 72).
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&tmj_path).unwrap()).unwrap();
    let width = doc["width"].as_u64().unwrap() as usize;
    for layer in doc["layers"].as_array_mut().unwrap() {
        match layer["name"].as_str() {
            Some("collision") => {
                let data = layer["data"].as_array_mut().unwrap();
                data[4 * width + 4] = json!(10); // GID 10 -> collision code 9 (Water)
            }
            Some("npcs") => {
                let npc0 = &mut layer["objects"].as_array_mut().unwrap()[0];
                npc0["x"] = json!(136);
                npc0["y"] = json!(72);
            }
            _ => {}
        }
    }
    fs::write(&tmj_path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

    // 4. Import edited `.tmj` -> sparse patch written, passes `mod check --strict`.
    let import = run_psiv_pack([
        "mod",
        "map-import",
        pack.to_str().unwrap(),
        tmj_path.to_str().unwrap(),
        mod_dir.to_str().unwrap(),
    ]);
    assert!(
        import.status.success(),
        "map-import failed: {}",
        String::from_utf8_lossy(&import.stderr)
    );
    let patch_path = mod_dir.join("patches/maps/010_SandboxTown.json");
    assert!(patch_path.is_file());
    let patch: Value = serde_json::from_str(&fs::read_to_string(&patch_path).unwrap()).unwrap();
    assert_eq!(patch["collision"]["rows"]["cells"], json!([[4, 4, 9]]));
    assert_eq!(patch["npcs"]["0"]["x_pixels"], json!(136));
    assert_eq!(patch["npcs"]["0"]["y_pixels"], json!(72));

    let check = run_psiv_pack([
        "mod",
        "check",
        "--strict",
        pack.to_str().unwrap(),
        mod_dir.to_str().unwrap(),
    ]);
    assert!(
        check.status.success(),
        "mod check --strict after map-import failed: {}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn verify_passes_on_sandbox_pack_and_fails_on_corrupted_copy() {
    let pack = sandbox_pack();
    let scratch = psiv_testkit::scratch_dir("mod-tools-verify");

    // 1. Positive control: `psiv-pack verify packs/sandbox` passes deterministically.
    let run1 = run_psiv_pack(["verify", pack.to_str().unwrap()]);
    assert!(
        run1.status.success(),
        "verify sandbox failed: {}",
        String::from_utf8_lossy(&run1.stderr)
    );
    let out1 = String::from_utf8_lossy(&run1.stdout);
    assert!(out1.contains("verify ok:"), "{out1}");
    assert!(
        out1.contains(&format!(
            "format_version: {}",
            psiv_data::PACK_FORMAT_VERSION
        )),
        "{out1}"
    );
    assert!(out1.contains("maps:           2"), "{out1}");
    assert!(out1.contains("dialogue_trees: 1"), "{out1}");
    assert!(out1.contains("battle:         2 enemies"), "{out1}");
    assert!(out1.contains("assets_checked:"), "{out1}");
    assert!(out1.contains("digest:"), "{out1}");

    let run2 = run_psiv_pack(["verify", pack.to_str().unwrap()]);
    assert!(run2.status.success());
    assert_eq!(out1, String::from_utf8_lossy(&run2.stdout));

    // 2. Negative control A: truncated/corrupted manifest.json fails non-zero.
    let truncated = scratch.join("truncated-manifest");
    copy_dir_recursive(&pack, &truncated);
    fs::write(truncated.join("manifest.json"), "{\"format_version\": 4,").unwrap();
    let bad_manifest = run_psiv_pack(["verify", truncated.to_str().unwrap()]);
    assert!(
        !bad_manifest.status.success(),
        "truncated manifest must fail verify"
    );

    // 3. Negative control B: unsupported format_version fails non-zero.
    let bad_ver = scratch.join("bad-version");
    copy_dir_recursive(&pack, &bad_ver);
    let mut m: Value =
        serde_json::from_str(&fs::read_to_string(bad_ver.join("manifest.json")).unwrap()).unwrap();
    m["format_version"] = json!(99);
    fs::write(
        bad_ver.join("manifest.json"),
        serde_json::to_string_pretty(&m).unwrap(),
    )
    .unwrap();
    let bad_ver_out = run_psiv_pack(["verify", bad_ver.to_str().unwrap()]);
    assert!(
        !bad_ver_out.status.success(),
        "unsupported format_version must fail verify"
    );

    // 4. Negative control C: missing referenced asset PNG fails non-zero.
    let missing_png = scratch.join("missing-png");
    copy_dir_recursive(&pack, &missing_png);
    fs::remove_file(missing_png.join("maps/010_SandboxTown.png")).unwrap();
    let missing_out = run_psiv_pack(["verify", missing_png.to_str().unwrap()]);
    assert!(
        !missing_out.status.success(),
        "missing referenced asset must fail verify"
    );
    let missing_stderr = String::from_utf8_lossy(&missing_out.stderr);
    assert!(
        missing_stderr.contains("maps/010_SandboxTown.png"),
        "{missing_stderr}"
    );
}
