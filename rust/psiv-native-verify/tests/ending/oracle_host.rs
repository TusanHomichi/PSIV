#![cfg(unix)]
//! Synthetic no-Cargo, no-Python, no-CLI-bridge tests for `psiv-native-verify
//! ending`'s direct `psiv_oracle::host_binary` integration (`#887`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

#[cfg(target_os = "linux")]
use psiv_native_verify::certification::build_xvfb_config_with_trampoline;
use psiv_native_verify::certification::{
    CertifyFlags, DisplayMode, ORACLE_HOST_ENV, collect_git_provenance,
};
use psiv_native_verify::ending::{EndingError, EndingRunConfig, EndingScene, run_ending_with_plan};
use psiv_oracle::host_binary::{DEFAULT_BINARY_REL, NO_REBUILD_ENV, source_fingerprint};
use serde_json::json;

use crate::pipeline_and_controls::{
    FakeGodotOpts, resolve_fake_godot, setup_fake_ending_godot, write_oracle_and_capture_fixtures,
};
#[cfg(target_os = "linux")]
use crate::signal_helpers::assert_lock_released;
#[cfg(target_os = "linux")]
use crate::{BIN, setup_fake_xvfb_simple};
use crate::{
    EndingFixture, sh_single_quote, synthetic_credits_captures, synthetic_credits_pairs,
    synthetic_credits_plan, synthetic_staff_captures, synthetic_staff_pairs, synthetic_staff_plan,
    write_executable,
};

#[path = "../support/oracle_tools.rs"]
mod oracle_tools;
use oracle_tools::{
    assert_no_forbidden_tools, guarded_path, install_forbidden_tool_traps,
    populate_synthetic_host_sources,
};

fn install_fresh_copying_host(
    repo_root: &Path,
    build_id: &str,
    fixtures: &Path,
    args_log: &Path,
) -> PathBuf {
    let binary = repo_root.join(DEFAULT_BINARY_REL);
    write_executable(
        &binary,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             if [ \"${{1:-}}\" = '--build-id' ]; then\n\
               printf '%s\\n' {build_id}\n\
               exit 0\n\
             fi\n\
             printf '%s\\n' \"$*\" >> {log}\n\
             out_dir=''\n\
             frames=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --dump-frames-dir) out_dir=\"$2\"; shift 2 ;;\n\
                 --dump-frames) frames=\"$2\"; shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             old_ifs=\"$IFS\"; IFS=','\n\
             for f in $frames; do\n\
               cp {fx}/frame_${{f}}.png \"$out_dir/frame_${{f}}.png\"\n\
             done\n\
             IFS=\"$old_ifs\"\n",
            build_id = sh_single_quote(build_id),
            log = sh_single_quote(&args_log.to_string_lossy()),
            fx = sh_single_quote(&fixtures.to_string_lossy()),
        ),
    );
    binary
}

fn install_fake_gcc_copying(
    trap_bin: &Path,
    cc_log: &Path,
    fixtures: &Path,
    args_log: &Path,
    exit_code: i32,
) {
    let body = if exit_code == 0 {
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> {cc_log}\n\
             build_id='unknown'\n\
             out=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 -DPSIV_ORACLE_BUILD_ID=*)\n\
                   build_id=${{1#-DPSIV_ORACLE_BUILD_ID=}}\n\
                   build_id=${{build_id#\\\"}}\n\
                   build_id=${{build_id%\\\"}}\n\
                   ;;\n\
                 -o)\n\
                   shift\n\
                   out=$1\n\
                   ;;\n\
               esac\n\
               shift\n\
             done\n\
             cat > \"$out\" <<EOF\n\
#!/bin/sh\n\
set -eu\n\
if [ \"\\${{1:-}}\" = '--build-id' ]; then\n\
  printf '%s\\\\n' '$build_id'\n\
  exit 0\n\
fi\n\
printf '%s\\\\n' \"\\$*\" >> {args_log}\n\
out_dir=''\n\
frames=''\n\
while [ \"\\$#\" -gt 0 ]; do\n\
  case \"\\$1\" in\n\
    --dump-frames-dir) out_dir=\"\\$2\"; shift 2 ;;\n\
    --dump-frames) frames=\"\\$2\"; shift 2 ;;\n\
    *) shift ;;\n\
  esac\n\
done\n\
old_ifs=\"\\$IFS\"; IFS=','\n\
for f in \\$frames; do\n\
  cp {fx}/frame_\\${{f}}.png \"\\$out_dir/frame_\\${{f}}.png\"\n\
done\n\
IFS=\"\\$old_ifs\"\n\
EOF\n\
             chmod +x \"$out\"\n",
            cc_log = sh_single_quote(&cc_log.to_string_lossy()),
            args_log = sh_single_quote(&args_log.to_string_lossy()),
            fx = sh_single_quote(&fixtures.to_string_lossy()),
        )
    } else {
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> {cc_log}\n\
             echo 'synthetic ending gcc failure' >&2\n\
             exit {exit_code}\n",
            cc_log = sh_single_quote(&cc_log.to_string_lossy()),
        )
    };
    write_executable(&trap_bin.join("gcc"), &body);
}

#[test]
fn ending_default_path_uses_psiv_oracle_fresh_and_rebuilds_without_python_or_cargo() {
    for (scene, rebuild) in [(EndingScene::Staff, false), (EndingScene::Credits, true)] {
        let mode = if rebuild { "rebuild" } else { "fresh" };
        let fixture = EndingFixture::new(&format!("ending-oracle-{}-{mode}", scene.as_str()));
        let host_dir = populate_synthetic_host_sources(&fixture.checkout.source);
        let expected_fp = source_fingerprint(&host_dir).expect("source fingerprint");

        let pairs = match scene {
            EndingScene::Staff => synthetic_staff_pairs(),
            EndingScene::Credits => synthetic_credits_pairs(),
        };
        let plan = match scene {
            EndingScene::Staff => synthetic_staff_plan(&pairs),
            EndingScene::Credits => synthetic_credits_plan(&pairs),
        };
        let captures = match scene {
            EndingScene::Staff => synthetic_staff_captures(&pairs),
            EndingScene::Credits => synthetic_credits_captures(&pairs),
        };
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        let (trap_bin, trap_log) = install_forbidden_tool_traps(&fixture.checkout.dir);
        let cc_log = fixture.checkout.dir.join("cc.log");
        let oracle_args_log = fixture.checkout.dir.join("oracle-args.log");

        if rebuild {
            install_fake_gcc_copying(&trap_bin, &cc_log, &png_fixtures, &oracle_args_log, 0);
        } else {
            install_fake_gcc_copying(&trap_bin, &cc_log, &png_fixtures, &oracle_args_log, 1);
            install_fresh_copying_host(
                &fixture.checkout.source,
                expected_fp.as_str(),
                &png_fixtures,
                &oracle_args_log,
            );
        }

        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "fake-godot",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: scene.output_env(),
                argv_log: None,
                env_log: None,
                driver_copy: None,
                extra_body: "",
                exit_code: 0,
            },
        );
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
        let flags = CertifyFlags::bundled().expect("bundled flags");
        #[cfg(target_os = "linux")]
        let display_mode = {
            let fake_xvfb = setup_fake_xvfb_simple(&fixture.checkout.dir, 66, None);
            DisplayMode::xvfb_with(build_xvfb_config_with_trampoline(
                &flags,
                &fake_xvfb,
                Path::new(BIN),
            ))
        };
        #[cfg(not(target_os = "linux"))]
        let display_mode = DisplayMode::configured(":66");

        let mut inherited = BTreeMap::new();
        inherited.insert("PATH".to_owned(), guarded_path(&trap_bin));

        // No `.with_oracle_host(...)` override: exercises direct psiv-oracle API.
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .expect("config")
            .with_flags(flags)
            .with_display(display_mode)
            .with_inherited_env(inherited);
        #[cfg(target_os = "linux")]
        let config = config.with_pdeathsig_self_exe(BIN);

        let receipt_dir = fixture.checkout.dir.join("receipt");
        let provenance = collect_git_provenance(&fixture.checkout.source);
        let outcome = run_ending_with_plan(&plan, &receipt_dir, provenance, &config)
            .expect("ending default psiv-oracle path must pass");

        assert_eq!(outcome.receipt["pass"], json!(true));
        assert_no_forbidden_tools(&trap_log);
        if rebuild {
            assert!(
                fs::read_to_string(&cc_log)
                    .expect("read cc log")
                    .contains(&format!("-DPSIV_ORACLE_BUILD_ID=\"{expected_fp}\""))
            );
            assert!(fixture.checkout.source.join(DEFAULT_BINARY_REL).is_file());
        } else {
            assert!(
                !cc_log.exists(),
                "fresh host binary must not invoke compiler"
            );
        }
        let args_text = fs::read_to_string(&oracle_args_log).expect("read oracle args");
        assert!(args_text.contains(plan.tape), "{args_text}");
        assert!(
            args_text.contains("--ram-patch 7200:FFFFECA8:8021"),
            "{args_text}"
        );
        assert!(
            args_text.contains("--ram-patch 7200:FFFFEC20:000C"),
            "{args_text}"
        );
    }
}

#[test]
fn ending_deliberate_failing_controls_and_cli_default_path_without_python_or_cargo() {
    // 1. CLI default path with fresh host invokes typed EndingVerifyFrameDump
    // without Python, Cargo, or psiv-oracle CLI subprocesses.
    let fixture = EndingFixture::new("ending-oracle-cli-controls");
    let host_dir = populate_synthetic_host_sources(&fixture.checkout.source);
    let expected_fp = source_fingerprint(&host_dir).expect("fingerprint");
    let (trap_bin, trap_log) = install_forbidden_tool_traps(&fixture.checkout.dir);
    let cc_log = fixture.checkout.dir.join("cc.log");
    let oracle_args_log = fixture.checkout.dir.join("oracle-args.log");
    let godot_called = fixture.checkout.dir.join("godot-called");

    let godot_probe = fixture.checkout.dir.join("bin/godot-probe");
    write_executable(
        &godot_probe,
        &format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = '--version' ]; then echo '4.7.1.stable.official'; exit 0; fi\n\
             touch {}\n\
             exit 0\n",
            sh_single_quote(&godot_called.to_string_lossy()),
        ),
    );

    let binary = fixture.checkout.source.join(DEFAULT_BINARY_REL);
    write_executable(
        &binary,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             if [ \"${{1:-}}\" = '--build-id' ]; then printf '%s\\n' {}; exit 0; fi\n\
             printf '%s\\n' \"$*\" >> {}\n\
             out_dir=''\n\
             frames=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --dump-frames-dir) out_dir=\"$2\"; shift 2 ;;\n\
                 --dump-frames) frames=\"$2\"; shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             old_ifs=\"$IFS\"; IFS=','\n\
             for f in $frames; do\n\
               printf 'wrong-bytes-%s' \"$f\" > \"$out_dir/frame_${{f}}.png\"\n\
             done\n\
             IFS=\"$old_ifs\"\n",
            sh_single_quote(expected_fp.as_str()),
            sh_single_quote(&oracle_args_log.to_string_lossy()),
        ),
    );

    let receipt_cli = fixture.checkout.dir.join("receipt-cli-default");
    let mut cmd = fixture.base_command("staff");
    cmd.args(["--no-build", "--receipt-dir", receipt_cli.to_str().unwrap()])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &godot_probe)
        .env_remove(NO_REBUILD_ENV)
        .stdin(Stdio::null());
    let out = cmd.output().expect("run ending staff cli default path");
    assert_eq!(
        out.status.code(),
        Some(1),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_no_forbidden_tools(&trap_log);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("oracle identity changed"),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !godot_called.exists(),
        "oracle pin mismatch must fail before Godot"
    );
    let logged = fs::read_to_string(&oracle_args_log).expect("read oracle args");
    assert!(
        logged.contains("oracle/tapes/47_ending_staff.tape"),
        "{logged}"
    );
    assert!(logged.contains("--out /dev/null"), "{logged}");
    assert!(
        logged.contains("--ram-patch 7200:FFFFECA8:8021"),
        "{logged}"
    );
    assert!(
        logged.contains("--ram-patch 7200:FFFFEC20:000C"),
        "{logged}"
    );
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);

    // 2. Deliberate failing control: stale/missing host with PSIV_ORACLE_NO_REBUILD=1
    // refuses cleanly before Godot starts and never compiles.
    fs::remove_file(&binary).expect("remove synthetic host");
    install_fake_gcc_copying(
        &trap_bin,
        &cc_log,
        &fixture.checkout.dir,
        &oracle_args_log,
        0,
    );
    let receipt_no_rebuild = fixture.checkout.dir.join("receipt-no-rebuild");
    let mut cmd_refuse = fixture.base_command("staff");
    cmd_refuse
        .args([
            "--no-build",
            "--receipt-dir",
            receipt_no_rebuild.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &godot_probe)
        .env(NO_REBUILD_ENV, "1")
        .stdin(Stdio::null());
    let out_refuse = cmd_refuse.output().expect("run ending no-rebuild refusal");
    assert_eq!(out_refuse.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    assert!(
        !cc_log.exists(),
        "PSIV_ORACLE_NO_REBUILD=1 must not invoke gcc"
    );
    assert!(!binary.exists());
    assert!(!godot_called.exists());
    assert!(!receipt_no_rebuild.join("receipt.json").exists());
    assert!(!receipt_no_rebuild.join(".driver").exists());
    let stderr_refuse = String::from_utf8_lossy(&out_refuse.stderr);
    assert!(
        stderr_refuse.contains(expected_fp.as_str())
            && stderr_refuse.contains("PSIV_ORACLE_NO_REBUILD"),
        "expected stale host refusal: {stderr_refuse}"
    );
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);

    // 3. Deliberate failing control: failing compiler reports error cleanly and
    // leaves no binary installed.
    install_fake_gcc_copying(
        &trap_bin,
        &cc_log,
        &fixture.checkout.dir,
        &oracle_args_log,
        1,
    );
    let receipt_cc_fail = fixture.checkout.dir.join("receipt-cc-fail");
    let mut cmd_cc_fail = fixture.base_command("credits");
    cmd_cc_fail
        .args([
            "--no-build",
            "--receipt-dir",
            receipt_cc_fail.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &godot_probe)
        .env_remove(NO_REBUILD_ENV)
        .stdin(Stdio::null());
    let out_cc_fail = cmd_cc_fail.output().expect("run ending failing gcc");
    assert_eq!(out_cc_fail.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    assert!(cc_log.exists());
    assert!(!binary.exists());
    assert!(!godot_called.exists());
    assert!(!receipt_cc_fail.join("receipt.json").exists());
    let stderr_cc = String::from_utf8_lossy(&out_cc_fail.stderr);
    assert!(
        stderr_cc.contains("synthetic ending gcc failure") || stderr_cc.contains("failed"),
        "expected compile failure diagnostic: {stderr_cc}"
    );
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);

    // 4. Deliberate failing control: missing oracle/host dir refuses cleanly via
    // library API, while explicit PSIV_ORACLE_HOST override still bypasses it.
    fs::remove_dir_all(&host_dir).expect("remove oracle/host");
    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let godot = resolve_fake_godot(&fixture.checkout.source, &godot_probe);
    let mut inherited = BTreeMap::new();
    inherited.insert("PATH".to_owned(), guarded_path(&trap_bin));
    let config = EndingRunConfig::new(&fixture.checkout.source, godot)
        .expect("config")
        .with_display(DisplayMode::configured(":88"))
        .with_inherited_env(inherited);
    let receipt_missing_dir = fixture.checkout.dir.join("receipt-missing-host-dir");
    let err = run_ending_with_plan(
        &plan,
        &receipt_missing_dir,
        collect_git_provenance(&fixture.checkout.source),
        &config,
    )
    .expect_err("missing oracle/host must fail");
    assert!(matches!(err, EndingError::Runtime(_)), "{err:?}");
    assert!(
        err.to_string().contains("oracle/host"),
        "expected missing host dir error: {err}"
    );
    assert_no_forbidden_tools(&trap_log);

    // Explicit PSIV_ORACLE_HOST still overrides even when oracle/host is absent
    // and PSIV_ORACLE_NO_REBUILD=1.
    let override_log = fixture.checkout.dir.join("override-ending.log");
    let override_host = fixture.checkout.dir.join("bin/override-ending-host");
    write_executable(
        &override_host,
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> {}\n\
             exit 7\n",
            sh_single_quote(&override_log.to_string_lossy()),
        ),
    );
    let receipt_override = fixture.checkout.dir.join("receipt-override");
    let mut cmd_override = fixture.base_command("staff");
    cmd_override
        .args([
            "--no-build",
            "--receipt-dir",
            receipt_override.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &godot_probe)
        .env(ORACLE_HOST_ENV, &override_host)
        .env(NO_REBUILD_ENV, "1")
        .stdin(Stdio::null());
    let out_override = cmd_override.output().expect("run ending override");
    assert_eq!(out_override.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    assert!(
        fs::read_to_string(&override_log)
            .expect("override log")
            .contains("--dump-frames"),
        "explicit PSIV_ORACLE_HOST override must execute even with oracle/host missing"
    );
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);
}
