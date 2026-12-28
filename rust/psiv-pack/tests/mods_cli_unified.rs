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

#[test]
fn mod_cli_strict_args_json_errors_bounded_manifest_and_scaffold_round_trips() {
    let scratch = psiv_testkit::scratch_dir("psiv-pack-mods-cli-strict");
    let sandbox = psiv_testkit::sandbox_pack();
    let sandbox_s = sandbox.to_str().unwrap();

    // 1. Scaffold -> validate round trip for BOTH overlay AND total_conversion.
    let overlay_dir = scratch.join("rt-overlay");
    let ov_scaf = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "scaffold",
            overlay_dir.to_str().unwrap(),
            "--id",
            "rt-overlay",
            "--kind",
            "overlay",
            "--base",
            "sandbox",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(ov_scaf.status.success(), "{:?}", ov_scaf);
    let ov_val = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "validate",
            "--root",
            sandbox_s,
            "--pack",
            overlay_dir.to_str().unwrap(),
            "--strict",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        ov_val.status.success(),
        "scaffolded overlay must validate cleanly: {}",
        String::from_utf8_lossy(&ov_val.stdout)
    );

    let tc_dir = scratch.join("rt-tc");
    let tc_scaf = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "scaffold",
            tc_dir.to_str().unwrap(),
            "--id",
            "rt-tc",
            "--kind",
            "total_conversion",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        tc_scaf.status.success(),
        "TC scaffold failed: {}",
        String::from_utf8_lossy(&tc_scaf.stdout)
    );
    let tc_scaf_json: Value = serde_json::from_slice(&tc_scaf.stdout).expect("TC scaffold JSON");
    assert_eq!(tc_scaf_json["ok"], true);
    let reported_files: Vec<String> = tc_scaf_json["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    let mut disk_files = Vec::new();
    fn walk_files(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk_files(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push(rel);
            }
        }
    }
    walk_files(&tc_dir, &tc_dir, &mut disk_files);
    disk_files.sort();
    assert_eq!(
        reported_files, disk_files,
        "TC scaffold report must list every generated file on disk"
    );
    let tc_val = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "validate",
            "--root",
            tc_dir.to_str().unwrap(),
            "--strict",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        tc_val.status.success(),
        "scaffolded total_conversion must validate cleanly as a standalone root: {}",
        String::from_utf8_lossy(&tc_val.stdout)
    );

    // 2. Oversized mod.json (>1 MiB) fails closed via BoundedPackSource in CLI validate.
    let huge_pack = scratch.join("huge-manifest-cli");
    fs::create_dir_all(&huge_pack).unwrap();
    fs::write(
        huge_pack.join("mod.json"),
        vec![b' '; psiv_data::mods::MAX_MANIFEST_BYTES + 64],
    )
    .unwrap();
    let huge_out = Command::new(psiv_pack_bin())
        .args([
            "mod",
            "validate",
            "--root",
            sandbox_s,
            "--pack",
            huge_pack.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(huge_out.status.code(), Some(1));
    let huge_json: Value = serde_json::from_slice(&huge_out.stdout).expect("JSON on stdout");
    assert_eq!(huge_json["ok"], false);
    assert!(
        huge_json["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e.as_str().is_some_and(|s| s.contains("exceeds maximum"))),
        "{huge_json}"
    );

    // 3. Strict CLI parsing errors ALWAYS emit valid JSON on stdout with exit 1 when --json is set.
    let bad_invocations: &[&[&str]] = &[
        &["mod", "validate", "--json"],
        &[
            "mod", "validate", "--root", sandbox_s, "--root", sandbox_s, "--json",
        ],
        &["mod", "validate", "--root", sandbox_s, "--pack", "--json"],
        &[
            "mod",
            "validate",
            "--root",
            sandbox_s,
            "--pack",
            overlay_dir.to_str().unwrap(),
            "--mods-dir",
            scratch.to_str().unwrap(),
            "--json",
        ],
    ];
    for args in bad_invocations {
        let out = Command::new(psiv_pack_bin()).args(*args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(1),
            "args {args:?} should fail with exit 1"
        );
        let parsed: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
            panic!(
                "expected valid JSON on stdout for {args:?}, got err={err} stdout={:?}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        assert_eq!(parsed["ok"], false, "args {args:?}: {parsed}");
    }

    // 4. Unknown or missing `psiv-pack mod` subcommand with `--json` emits JSON on stdout and exits 2.
    for args in [&["mod", "--json"][..], &["mod", "bogus", "--json"][..]] {
        let out = Command::new(psiv_pack_bin()).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "args {args:?}");
        let parsed: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
            panic!(
                "expected valid JSON on stdout for {args:?}, err={err} stdout={:?}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        assert_eq!(parsed["ok"], false, "{parsed}");
    }

    // 5. Non-UTF-8 OS args never panic (exit 2 with JSON on stdout when `mod` + `--json`).
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        let bad_utf8 = OsString::from_vec(vec![0xFF, 0xFE]);
        let out = Command::new(psiv_pack_bin())
            .arg("mod")
            .arg("validate")
            .arg("--json")
            .arg(&bad_utf8)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "non-UTF-8 arg must exit 2, never panic (101)"
        );
        let parsed: Value =
            serde_json::from_slice(&out.stdout).expect("non-UTF-8 error JSON on stdout");
        assert_eq!(parsed["ok"], false);
        assert!(parsed["error"].as_str().unwrap().contains("non-UTF-8"));
    }
}
