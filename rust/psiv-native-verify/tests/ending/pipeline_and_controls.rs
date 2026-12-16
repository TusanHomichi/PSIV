//! Hermetic end-to-end pipeline and negative-control tests for
//! `psiv-native-verify ending` (`#887`), covering both `staff` and `credits`
//! contracts with zero Python, zero ROM, zero real Godot, and zero real Xvfb.
//!
//! Exercises driver failure, receipt integrity and phase-specific controls
//! for both scenes through the shared Rust runner.

#[cfg(target_os = "linux")]
mod exit_leaks_cancel;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use psiv_native_verify::certification::{
    CertifyFlags, CompareBackend, DisplayMode, ExitLeakBackend, GitProvenance,
    collect_git_provenance,
};
#[cfg(target_os = "linux")]
use psiv_native_verify::certification::{XvfbConfig, build_xvfb_config_with_trampoline};
use psiv_native_verify::ending::{
    EndingError, EndingRunConfig, EndingScene, default_receipt_dir, run_ending_with_plan,
};
use psiv_native_verify::godot::{GodotEnv, VERSION_FILE, resolve};
use psiv_native_verify::run_root::RUN_ROOT_PACK;
use psiv_native_verify::sha256;
use serde_json::{Value, json};

#[cfg(target_os = "linux")]
use crate::replay::process::read_pid_file;
use crate::run_root_common::{Checkout, sorted_names};
#[cfg(target_os = "linux")]
use crate::signal_helpers::assert_dead_soon;
#[cfg(target_os = "linux")]
use crate::{BIN, setup_fake_xvfb_simple};
use crate::{
    CREDITS_DRIVER_TEXT, EndingFixture, STAFF_DRIVER_TEXT, SyntheticPair, sh_single_quote,
    solid_retail_png, synthetic_credits_captures, synthetic_credits_pairs, synthetic_credits_plan,
    synthetic_staff_captures, synthetic_staff_pairs, synthetic_staff_plan, write_executable,
};

pub(crate) fn write_oracle_and_capture_fixtures(dir: &Path, pairs: &[SyntheticPair]) -> PathBuf {
    let fixtures = dir.join("png-fixtures");
    fs::create_dir_all(&fixtures).expect("create png fixtures");
    for pair in pairs {
        fs::write(
            fixtures.join(format!("frame_{}.png", pair.frame)),
            &pair.png,
        )
        .expect("write oracle fixture");
        fs::write(fixtures.join(format!("{}.png", pair.label)), &pair.png)
            .expect("write capture fixture");
    }
    fixtures
}

pub(crate) fn setup_fake_oracle_copying(dir: &Path, fixtures: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-oracle-copy");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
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
             IFS=\"$old_ifs\"\n\
             echo 'fake-oracle-ok'\n",
            fx = sh_single_quote(&fixtures.to_string_lossy()),
        ),
    );
    bin
}

pub(crate) struct FakeGodotOpts<'a> {
    pub(crate) fixtures: &'a Path,
    pub(crate) captures_json: &'a Value,
    pub(crate) output_env: &'a str,
    pub(crate) argv_log: Option<&'a Path>,
    pub(crate) env_log: Option<&'a Path>,
    pub(crate) driver_copy: Option<&'a Path>,
    pub(crate) extra_body: &'a str,
    pub(crate) exit_code: i32,
}

pub(crate) fn setup_fake_ending_godot(dir: &Path, name: &str, opts: &FakeGodotOpts<'_>) -> PathBuf {
    let captures_src = dir.join(format!("{name}-captures.json"));
    fs::write(
        &captures_src,
        serde_json::to_string_pretty(opts.captures_json).expect("encode captures"),
    )
    .expect("write captures fixture");

    let argv_snippet = opts.argv_log.map_or_else(String::new, |p| {
        format!(
            "printf '%s\\n' \"$*\" > {}\n",
            sh_single_quote(&p.to_string_lossy())
        )
    });
    let env_snippet = opts.env_log.map_or_else(String::new, |p| {
        format!("env | sort > {}\n", sh_single_quote(&p.to_string_lossy()))
    });
    let driver_snippet = opts.driver_copy.map_or_else(String::new, |p| {
        format!(
            "cp \"$script_path\" {}\n",
            sh_single_quote(&p.to_string_lossy())
        )
    });

    let bin = dir.join(format!("bin/{name}"));
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             if [ \"${{1:-}}\" = '--version' ]; then\n\
               echo '4.7.1.stable.official'\n\
               exit 0\n\
             fi\n\
             {argv_snippet}\
             {env_snippet}\
             godot_log=''\n\
             script_path=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --log-file) godot_log=\"$2\"; shift 2 ;;\n\
                 --script) script_path=\"$2\"; shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             {driver_snippet}\
             out_dir=\"${{{output_env}}}\"\n\
             for png in {fx}/*.png; do\n\
               base=\"$(basename \"$png\")\"\n\
               case \"$base\" in\n\
                 frame_*.png) ;;\n\
                 *) cp \"$png\" \"$out_dir/$base\" ;;\n\
               esac\n\
             done\n\
             cp {cap} \"$out_dir/captures.json\"\n\
             if [ -n \"$godot_log\" ]; then\n\
               echo 'fake-godot-clean-exit' > \"$godot_log\"\n\
             fi\n\
             {extra}\n\
             echo 'fake-godot-stdout-ok'\n\
             exit {code}\n",
            output_env = opts.output_env,
            fx = sh_single_quote(&opts.fixtures.to_string_lossy()),
            cap = sh_single_quote(&captures_src.to_string_lossy()),
            extra = opts.extra_body,
            code = opts.exit_code,
        ),
    );
    bin
}

pub(crate) fn resolve_fake_godot(
    repo_root: &Path,
    godot_bin: &Path,
) -> psiv_native_verify::godot::GodotExecutable {
    let mut env = BTreeMap::new();
    env.insert(
        "PSIV_GODOT".to_owned(),
        godot_bin.to_string_lossy().into_owned(),
    );
    resolve(&GodotEnv::from_map(env), &repo_root.join(VERSION_FILE)).expect("resolve fake godot")
}

fn assert_only_ending_psiv_env(env_text: &str, output_env: &str) {
    let psiv_keys: BTreeSet<&str> = env_text
        .lines()
        .filter_map(|line| line.split_once('=').map(|(key, _)| key))
        .filter(|key| key.starts_with("PSIV_"))
        .collect();
    assert_eq!(
        psiv_keys,
        BTreeSet::from([
            "PSIV_DEBUG_EVENT",
            "PSIV_DEBUG_ROUTE",
            "PSIV_DEBUG_SCENE_TICKS",
            "PSIV_RUNTIME_PACK",
            "PSIV_SAVE_DIR",
            output_env,
        ]),
        "inherited PSIV_* keys leaked into Godot env: {psiv_keys:?}"
    );
}

#[test]
fn default_receipt_dir_matches_legacy_ending_layout() {
    let when = UNIX_EPOCH + Duration::from_secs(1_772_247_845); // 2026-02-28T03:04:05Z
    let root = Path::new("/repo");
    assert_eq!(
        default_receipt_dir(root, EndingScene::Staff, when),
        PathBuf::from("/repo/build/ending-staff/20260228T030405Z")
    );
    assert_eq!(
        default_receipt_dir(root, EndingScene::Credits, when),
        PathBuf::from("/repo/build/ending-credits/20260228T030405Z")
    );
}

#[test]
fn git_provenance_handles_non_git_clean_and_dirty_trees() {
    let non_git = psiv_testkit::scratch_dir("ending-prov-nogit");
    let missing = collect_git_provenance(non_git.path());
    assert_eq!(missing.candidate_sha, None);
    assert_eq!(missing.short_sha, "nogit");
    assert_eq!(missing.dirty, None);
    assert!(missing.dirty_paths.is_empty());
    assert!(missing.git_error.is_some());

    let checkout = Checkout::new("ending-prov-git");
    checkout.git(&["config", "user.email", "test@example.invalid"]);
    checkout.git(&["config", "user.name", "test"]);
    checkout.git(&["config", "commit.gpgsign", "false"]);
    fs::write(checkout.source.join("README.md"), "# fixture\n").expect("write README.md");
    checkout.git(&["add", "-A"]);
    checkout.git(&["commit", "-q", "-m", "init"]);

    let head = checkout.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let short = checkout
        .git(&["rev-parse", "--short", "HEAD"])
        .trim()
        .to_owned();
    assert_eq!(
        collect_git_provenance(&checkout.source),
        GitProvenance {
            candidate_sha: Some(head.clone()),
            short_sha: short.clone(),
            dirty: Some(false),
            dirty_paths: Vec::new(),
            git_error: None,
        }
    );

    fs::write(checkout.source.join("scratch.txt"), "dirty\n").expect("write scratch.txt");
    assert_eq!(
        collect_git_provenance(&checkout.source),
        GitProvenance {
            candidate_sha: Some(head),
            short_sha: short,
            dirty: Some(true),
            dirty_paths: vec!["?? scratch.txt".to_owned()],
            git_error: None,
        }
    );
}

#[test]
fn healthy_staff_and_credits_runs_verify_pins_env_argv_receipt_and_cleanup() {
    for scene in [EndingScene::Staff, EndingScene::Credits] {
        let fixture = EndingFixture::new(&format!("ending-healthy-{}", scene.as_str()));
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
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
        #[cfg(target_os = "linux")]
        let xvfb_pid_file = fixture.checkout.dir.join("xvfb.pid");
        #[cfg(target_os = "linux")]
        let fake_xvfb = setup_fake_xvfb_simple(&fixture.checkout.dir, 63, Some(&xvfb_pid_file));

        let argv_log = fixture.checkout.dir.join("godot-argv.log");
        let env_log = fixture.checkout.dir.join("godot-env.log");
        let driver_copy = fixture.checkout.dir.join("driver-copy");

        // Mutate the working tree driver mid-run to prove Godot ran the frozen snapshot.
        let source_driver = fixture.checkout.source.join(scene.driver());
        let mutate_snippet = format!(
            "printf '# mutated mid-run\\n' > {}\n",
            sh_single_quote(&source_driver.to_string_lossy())
        );

        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "fake-godot",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: scene.output_env(),
                argv_log: Some(&argv_log),
                env_log: Some(&env_log),
                driver_copy: Some(&driver_copy),
                extra_body: &mutate_snippet,
                exit_code: 0,
            },
        );
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);

        let mut inherited = BTreeMap::new();
        inherited.insert(
            "PATH".to_owned(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned()),
        );
        inherited.insert("PSIV_DEBUG_SHOT".to_owned(), "/bad/shot.png".to_owned());
        inherited.insert("PSIV_DEBUG_CUSTOM".to_owned(), "leak".to_owned());
        inherited.insert("PSIV_LOAD_SLOT".to_owned(), "2".to_owned());
        inherited.insert(
            "PSIV_SETTINGS".to_owned(),
            "/tmp/user-settings.json".to_owned(),
        );
        inherited.insert("PSIV_AUTOSTART".to_owned(), "must-be-stripped".to_owned());
        inherited.insert("PSIV_RETAIL_PACE".to_owned(), "1".to_owned());
        inherited.insert(
            "PSIV_HEAVY_LOCK_HELD".to_owned(),
            "/stale/heavy.lock".to_owned(),
        );
        inherited.insert("PSIV_CUSTOM_LEAK".to_owned(), "must-be-stripped".to_owned());
        inherited.insert("XAUTHORITY".to_owned(), "/tmp/stale-xauth".to_owned());
        inherited.insert("PSIV_STAFF_OUTPUT".to_owned(), "/stale/staff".to_owned());
        inherited.insert(
            "PSIV_CREDITS_OUTPUT".to_owned(),
            "/stale/credits".to_owned(),
        );

        let flags = CertifyFlags::bundled().expect("bundled certify flags");
        #[cfg(target_os = "linux")]
        let display_mode = DisplayMode::xvfb_with(build_xvfb_config_with_trampoline(
            &flags,
            &fake_xvfb,
            Path::new(BIN),
        ));
        #[cfg(not(target_os = "linux"))]
        let display_mode = DisplayMode::configured(":63");
        let receipt_dir = fixture.checkout.dir.join("receipt");
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .expect("config")
            .with_flags(flags.clone())
            .with_display(display_mode)
            .with_oracle_host(&fake_oracle)
            .with_inherited_env(inherited);
        #[cfg(target_os = "linux")]
        let config = config.with_pdeathsig_self_exe(BIN);

        let provenance = collect_git_provenance(&fixture.checkout.source);
        let outcome = run_ending_with_plan(&plan, &receipt_dir, provenance, &config)
            .expect("healthy ending run must pass");

        // 1. Receipt and comparisons files published atomically with exact contract fields.
        assert!(outcome.comparisons_path.is_file());
        assert!(outcome.receipt_path.is_file());
        let receipt: Value =
            serde_json::from_str(&fs::read_to_string(&outcome.receipt_path).unwrap()).unwrap();
        assert_eq!(receipt, outcome.receipt);
        assert_eq!(receipt["pass"], json!(true));
        assert_eq!(receipt["region"], json!(plan.region));
        assert_eq!(receipt["results"].as_array().unwrap().len(), pairs.len());
        for (row, pair) in receipt["results"].as_array().unwrap().iter().zip(&pairs) {
            assert_eq!(row["label"], json!(pair.label));
            assert_eq!(row["oracle_frame"], json!(pair.frame));
            assert_eq!(row["oracle_sha256"], json!(pair.digest));
            assert_eq!(row["capture_sha256"], json!(pair.digest));
            assert_eq!(row["rmse"], json!("0.000000"));
            assert!(!row["comparison"].as_str().unwrap().is_empty());
        }
        let control = &receipt[plan.control_key];
        let control_rmse: f64 = control["rmse"].as_str().unwrap().parse().unwrap();
        assert!(control_rmse.is_finite() && control_rmse > 0.0);
        assert!(!control["comparison"].as_str().unwrap().is_empty());

        // 2. All 5 source inputs hashed in receipt.
        let inputs_obj = receipt["inputs"].as_object().unwrap();
        assert_eq!(inputs_obj.len(), 5);
        for &rel in plan.inputs {
            let expected = sha256(&fs::read(fixture.checkout.source.join(rel)).unwrap());
            assert_eq!(inputs_obj[rel], json!(expected));
        }
        assert!(receipt["run_root"].is_object());
        assert_eq!(
            receipt["run_root"]["library_sha256"],
            json!(fixture.library_sha256)
        );
        assert!(receipt["git"].is_object());
        assert!(receipt["elapsed_s"].as_f64().is_some());

        // 3. Environment neutralization and Godot argv.
        let env_text = fs::read_to_string(&env_log).expect("read godot-env.log");
        assert_only_ending_psiv_env(&env_text, scene.output_env());
        assert!(!env_text.contains("XAUTHORITY="));
        assert!(env_text.contains("PSIV_DEBUG_EVENT=0x8021\n"));
        assert!(env_text.contains("PSIV_DEBUG_ROUTE=1\n"));
        assert!(env_text.contains("PSIV_DEBUG_SCENE_TICKS=1\n"));
        assert!(env_text.contains("LIBGL_ALWAYS_SOFTWARE=1\n"));
        assert!(env_text.contains("DISPLAY=:63\n"));
        assert!(env_text.contains(&format!(
            "{}={}\n",
            scene.output_env(),
            receipt_dir.display()
        )));
        assert!(env_text.contains(&format!(
            "PSIV_SAVE_DIR={}\n",
            receipt_dir.join("saves").display()
        )));
        assert!(env_text.contains(&format!(
            "PSIV_RUNTIME_PACK={}\n",
            receipt_dir.join("run-root").join(RUN_ROOT_PACK).display()
        )));

        let argv_text = fs::read_to_string(&argv_log).expect("read godot-argv.log");
        assert!(argv_text.contains(&format!("--quit-after {}", scene.quit_after())));
        for flag in &flags.godot_flags {
            assert!(
                argv_text.contains(flag),
                "missing flag {flag} in {argv_text}"
            );
        }

        // 4. Frozen driver ran original bytes despite mid-run mutation.
        let expected_driver = match scene {
            EndingScene::Staff => STAFF_DRIVER_TEXT,
            EndingScene::Credits => CREDITS_DRIVER_TEXT,
        };
        assert_eq!(fs::read_to_string(&driver_copy).unwrap(), expected_driver);

        // 5. Run root, frozen driver dir, and Xvfb cleaned up.
        assert_eq!(
            sorted_names(&receipt_dir.join("run-root")),
            vec!["run-root.json".to_owned()],
            "run-root must be released leaving only run-root.json"
        );
        assert!(!receipt_dir.join(".driver").exists());
        #[cfg(target_os = "linux")]
        {
            assert!(receipt_dir.join("xvfb.log").is_file());
            assert_dead_soon(read_pid_file(&xvfb_pid_file), "fake xvfb");
        }
        #[cfg(not(target_os = "linux"))]
        assert!(!receipt_dir.join("xvfb.log").exists());
        assert!(receipt_dir.join("oracle.log").is_file());
        assert!(receipt_dir.join("native.log").is_file());
        assert!(receipt_dir.join("godot.log").is_file());
    }
}

#[test]
fn configured_display_mode_skips_xvfb_and_passes_display_to_godot() {
    let fixture = EndingFixture::new("ending-configured-display");
    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let captures = synthetic_staff_captures(&pairs);
    let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
    let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
    let env_log = fixture.checkout.dir.join("godot-env.log");

    let fake_godot = setup_fake_ending_godot(
        &fixture.checkout.dir,
        "fake-godot-disp",
        &FakeGodotOpts {
            fixtures: &png_fixtures,
            captures_json: &captures,
            output_env: "PSIV_STAFF_OUTPUT",
            argv_log: None,
            env_log: Some(&env_log),
            driver_copy: None,
            extra_body: "",
            exit_code: 0,
        },
    );
    let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
    let receipt_dir = fixture.checkout.dir.join("receipt");
    let config = EndingRunConfig::new(&fixture.checkout.source, godot)
        .expect("config")
        .with_inherited_env(crate::fixture_env())
        .with_display(DisplayMode::configured(":91"))
        .with_oracle_host(&fake_oracle);

    let provenance = collect_git_provenance(&fixture.checkout.source);
    let outcome = run_ending_with_plan(&plan, &receipt_dir, provenance, &config)
        .expect("configured display run should pass");
    assert_eq!(outcome.receipt["pass"], json!(true));
    assert!(!receipt_dir.join("xvfb.log").exists());
    assert!(
        fs::read_to_string(&env_log)
            .unwrap()
            .contains("DISPLAY=:91\n")
    );
}

#[test]
fn negative_controls_fail_closed_for_rmse_control_leaks_tampering_timeout_and_symlinks() {
    // 1. Non-zero RMSE on a pair fails and writes comparisons.json without receipt.json.
    {
        let fixture = EndingFixture::new("ending-neg-nonzero-rmse");
        let pairs = synthetic_staff_pairs();
        let plan = synthetic_staff_plan(&pairs);
        let captures = synthetic_staff_captures(&pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        // Corrupt the "fall" capture PNG so RMSE > 0 inside the crop region.
        fs::write(
            png_fixtures.join("fall.png"),
            solid_retail_png([145, 140, 140]),
        )
        .unwrap();
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "godot-bad-rmse",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: "PSIV_STAFF_OUTPUT",
                argv_log: None,
                env_log: None,
                driver_copy: None,
                extra_body: "",
                exit_code: 0,
            },
        );
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
        let receipt_dir = fixture.checkout.dir.join("receipt");
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .unwrap()
            .with_inherited_env(crate::fixture_env())
            .with_display(DisplayMode::configured(":92"))
            .with_oracle_host(&fake_oracle);
        let err = run_ending_with_plan(
            &plan,
            &receipt_dir,
            collect_git_provenance(&fixture.checkout.source),
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(err, EndingError::Runtime(ref m) if m.contains("not an exact match")),
            "{err}"
        );
        assert!(receipt_dir.join("comparisons.json").is_file());
        assert!(!receipt_dir.join("receipt.json").exists());
    }

    // 2. Negative control NOT rejected (zero RMSE between control_label and control_frame) fails.
    {
        let fixture = EndingFixture::new("ending-neg-control-zero");
        let mut pairs = synthetic_staff_pairs();
        // Make "fall" (frame 42525) identical to "cleared" (white) so negative control RMSE == 0.
        pairs[1].png = pairs[5].png.clone();
        pairs[1].digest = pairs[5].digest.clone();
        let plan = synthetic_staff_plan(&pairs);
        let captures = synthetic_staff_captures(&pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "godot-zero-ctrl",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: "PSIV_STAFF_OUTPUT",
                argv_log: None,
                env_log: None,
                driver_copy: None,
                extra_body: "",
                exit_code: 0,
            },
        );
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
        let receipt_dir = fixture.checkout.dir.join("receipt");
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .unwrap()
            .with_inherited_env(crate::fixture_env())
            .with_display(DisplayMode::configured(":92"))
            .with_oracle_host(&fake_oracle);
        let err = run_ending_with_plan(
            &plan,
            &receipt_dir,
            collect_git_provenance(&fixture.checkout.source),
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(err, EndingError::Runtime(ref m) if m.contains("negative control was not rejected")),
            "{err}"
        );
        assert!(!receipt_dir.join("receipt.json").exists());
    }

    // 3. Godot exit leak in godot.log fails both in-process and via external --exit-leaks-bin.
    for use_external in [false, true] {
        let fixture = EndingFixture::new(&format!("ending-neg-leaks-{use_external}"));
        let pairs = synthetic_staff_pairs();
        let plan = synthetic_staff_plan(&pairs);
        let captures = synthetic_staff_captures(&pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
        let leak_body = "echo '1 ObjectDB instance was leaked at exit.' >> \"$godot_log\"\n";
        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "godot-leak",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: "PSIV_STAFF_OUTPUT",
                argv_log: None,
                env_log: None,
                driver_copy: None,
                extra_body: leak_body,
                exit_code: 0,
            },
        );
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
        let backend = if use_external {
            let fake_leaks = fixture.checkout.dir.join("bin/fake-leaks");
            write_executable(
                &fake_leaks,
                "#!/bin/sh\necho '1 ObjectDB instance was leaked at exit.'\nexit 1\n",
            );
            ExitLeakBackend::Command(fake_leaks)
        } else {
            ExitLeakBackend::InProcess
        };
        let receipt_dir = fixture.checkout.dir.join("receipt");
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .unwrap()
            .with_inherited_env(crate::fixture_env())
            .with_display(DisplayMode::configured(":92"))
            .with_oracle_host(&fake_oracle)
            .with_exit_leaks(backend);
        let err = run_ending_with_plan(
            &plan,
            &receipt_dir,
            collect_git_provenance(&fixture.checkout.source),
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(err, EndingError::Runtime(ref m) if m.contains("exit leaks")),
            "{err}"
        );
        assert!(!receipt_dir.join("receipt.json").exists());
    }

    // 4. Recheck both the oracle frames and the directory that owns the reports.
    // Moving the subdirectories back leaves the original oracle handle valid.
    for (name, tamper, expected) in [
        (
            "oracle-tamper",
            "printf 'tampered' > \"$out_dir/oracle/frame_42525.png\"\n",
            "hash",
        ),
        (
            "changed-output",
            r#"
mv "$out_dir" "$out_dir.moved"
mkdir "$out_dir"
mv "$out_dir.moved"/* "$out_dir/"
printf 'unrelated' > "$out_dir/comparisons.json"
"#,
            "ending receipt directory changed",
        ),
    ] {
        let fixture = EndingFixture::new(&format!("ending-neg-{name}"));
        let pairs = synthetic_staff_pairs();
        let plan = synthetic_staff_plan(&pairs);
        let captures = synthetic_staff_captures(&pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "godot-tamper",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: "PSIV_STAFF_OUTPUT",
                argv_log: None,
                env_log: None,
                driver_copy: None,
                extra_body: tamper,
                exit_code: 0,
            },
        );
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
        let receipt_dir = fixture.checkout.dir.join("receipt");
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .unwrap()
            .with_inherited_env(crate::fixture_env())
            .with_display(DisplayMode::configured(":92"))
            .with_oracle_host(&fake_oracle);
        let err = run_ending_with_plan(
            &plan,
            &receipt_dir,
            collect_git_provenance(&fixture.checkout.source),
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(err, EndingError::Runtime(ref m) if m.contains(expected)),
            "{name}: {err}"
        );
        if name == "changed-output" {
            assert_eq!(
                fs::read_to_string(receipt_dir.join("comparisons.json")).unwrap(),
                "unrelated",
                "a substituted output directory must never receive the comparisons"
            );
        }
        assert!(!receipt_dir.join("receipt.json").exists());
    }

    // 5. External --compare-bin that mutates capture PNG or exits non-zero fails closed.
    for (label, script) in [
        (
            "mutate",
            "#!/bin/sh\nshift 2\nprintf changed > \"$1\"\necho 'rmse=0.000000'\n",
        ),
        ("nonzero", "#!/bin/sh\necho 'rmse=0.000000'\nexit 9\n"),
    ] {
        let fixture = EndingFixture::new(&format!("ending-neg-compare-{label}"));
        let pairs = synthetic_staff_pairs();
        let plan = synthetic_staff_plan(&pairs);
        let captures = synthetic_staff_captures(&pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "godot-ext-cmp",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: "PSIV_STAFF_OUTPUT",
                argv_log: None,
                env_log: None,
                driver_copy: None,
                extra_body: "",
                exit_code: 0,
            },
        );
        let fake_cmp = fixture.checkout.dir.join("bin/fake-compare");
        write_executable(&fake_cmp, script);
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
        let receipt_dir = fixture.checkout.dir.join("receipt");
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .unwrap()
            .with_inherited_env(crate::fixture_env())
            .with_display(DisplayMode::configured(":92"))
            .with_oracle_host(&fake_oracle)
            .with_compare(CompareBackend::Command(fake_cmp));
        let err = run_ending_with_plan(
            &plan,
            &receipt_dir,
            collect_git_provenance(&fixture.checkout.source),
            &config,
        )
        .unwrap_err();
        assert!(matches!(err, EndingError::Runtime(_)), "{label}: {err}");
        assert!(!receipt_dir.join("receipt.json").exists());
    }

    // 6. Symlink capture PNG is refused.
    {
        let fixture = EndingFixture::new("ending-neg-symlink-capture");
        let pairs = synthetic_staff_pairs();
        let plan = synthetic_staff_plan(&pairs);
        let captures = synthetic_staff_captures(&pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
        let symlink_body = "rm -f \"$out_dir/before.png\" && ln -s \"$out_dir/oracle/frame_42503.png\" \"$out_dir/before.png\"\n";
        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "godot-symlink",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: "PSIV_STAFF_OUTPUT",
                argv_log: None,
                env_log: None,
                driver_copy: None,
                extra_body: symlink_body,
                exit_code: 0,
            },
        );
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
        let receipt_dir = fixture.checkout.dir.join("receipt");
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .unwrap()
            .with_inherited_env(crate::fixture_env())
            .with_display(DisplayMode::configured(":92"))
            .with_oracle_host(&fake_oracle);
        let err = run_ending_with_plan(
            &plan,
            &receipt_dir,
            collect_git_provenance(&fixture.checkout.source),
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(err, EndingError::Runtime(ref m) if m.contains("symbolic link")),
            "{err}"
        );
    }

    // 7. Godot timeout terminates process group, cleans up Xvfb & run-root, and fails.
    {
        let fixture = EndingFixture::new("ending-neg-timeout");
        let pairs = synthetic_staff_pairs();
        let plan = synthetic_staff_plan(&pairs);
        let captures = synthetic_staff_captures(&pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);
        #[cfg(target_os = "linux")]
        let xvfb_pid_file = fixture.checkout.dir.join("xvfb.pid");
        #[cfg(target_os = "linux")]
        let fake_xvfb = setup_fake_xvfb_simple(&fixture.checkout.dir, 64, Some(&xvfb_pid_file));
        let hang_body = "trap '' TERM\nwhile true; do sleep 1; done\n";
        let fake_godot = setup_fake_ending_godot(
            &fixture.checkout.dir,
            "godot-hang",
            &FakeGodotOpts {
                fixtures: &png_fixtures,
                captures_json: &captures,
                output_env: "PSIV_STAFF_OUTPUT",
                argv_log: None,
                env_log: None,
                driver_copy: None,
                extra_body: hang_body,
                exit_code: 0,
            },
        );
        let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
        #[cfg(target_os = "linux")]
        let display_mode = {
            let flags = CertifyFlags::bundled().unwrap();
            DisplayMode::xvfb_with(XvfbConfig::from_flags(&flags).with_program(&fake_xvfb))
        };
        #[cfg(not(target_os = "linux"))]
        let display_mode = DisplayMode::configured(":64");
        let receipt_dir = fixture.checkout.dir.join("receipt");
        let config = EndingRunConfig::new(&fixture.checkout.source, godot)
            .unwrap()
            .with_inherited_env(crate::fixture_env())
            .with_display(display_mode)
            .with_oracle_host(&fake_oracle)
            .with_native_timeout(Duration::from_millis(250))
            .with_timeout_grace(Duration::from_millis(150));
        let err = run_ending_with_plan(
            &plan,
            &receipt_dir,
            collect_git_provenance(&fixture.checkout.source),
            &config,
        )
        .unwrap_err();
        assert!(
            matches!(err, EndingError::Runtime(ref m) if m.contains("124") && m.contains("timed out")),
            "{err}"
        );
        #[cfg(target_os = "linux")]
        assert_dead_soon(read_pid_file(&xvfb_pid_file), "timed-out fake xvfb");
        assert_eq!(
            sorted_names(&receipt_dir.join("run-root")),
            vec!["run-root.json".to_owned()]
        );
        assert!(!receipt_dir.join(".driver").exists());
        assert!(!receipt_dir.join("receipt.json").exists());
    }
}
