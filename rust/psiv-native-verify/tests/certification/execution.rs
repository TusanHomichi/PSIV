#![cfg(unix)]
//! End-to-end hermetic tests for native certification execution (`#887`).
//!
//! Exercises real run-root creation, real Godot executable resolution, real
//! PNG comparison (`psiv-compare`), real exit-leak scanning (`psiv-exit-leaks`),
//! environment neutralization, fresh save isolation, scaled and fixed timeouts,
//! oracle regeneration, and failure controls using synthetic fake executables
//! and synthetic PNG fixtures.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

#[cfg(target_os = "linux")]
use psiv_native_verify::certification::XvfbConfig;
use psiv_native_verify::certification::{
    CertificationPlan, CertifyFlags, CompareBackend, DisplayMode, ExecutionConfig, ExecutionError,
    ExitLeakBackend, LaunchRequest, LaunchTimeout, OracleBackend, Pair, QUIT_MARGIN, Recipe,
    Region, SINGLE_SHOT_ENV_KEYS, STRIPPED_INHERITED_ENV_KEYS, TIMEOUT_EXIT_CODE,
    capture_launch_group, capture_timeout_s, compare_capture, execute_plan, scan_exit_leaks,
};
use psiv_native_verify::godot::{GodotEnv, GodotExecutable, VERSION_FILE, resolve};
use psiv_native_verify::run_root::{RunRoot, create_run_root};
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use serde_json::Value;

use crate::env_of;
use crate::run_root_common::Checkout;

const RETAIL_W: u32 = 320;
const RETAIL_H: u32 = 224;

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create executable parent");
    }
    fs::write(path, body).expect("write executable");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

fn solid_retail_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((RETAIL_W * RETAIL_H * 3) as usize);
    for _ in 0..(RETAIL_W * RETAIL_H) {
        pixels.extend_from_slice(&rgb);
    }
    encode_rgb(RETAIL_W, RETAIL_H, &pixels).expect("encode retail PNG")
}

fn retail_png_with_pixel(base: [u8; 3], x: u32, y: u32, accent: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((RETAIL_W * RETAIL_H * 3) as usize);
    for row in 0..RETAIL_H {
        for col in 0..RETAIL_W {
            if col == x && row == y {
                pixels.extend_from_slice(&accent);
            } else {
                pixels.extend_from_slice(&base);
            }
        }
    }
    encode_rgb(RETAIL_W, RETAIL_H, &pixels).expect("encode retail PNG with pixel")
}

fn setup_fake_godot(dir: &Path, script_body: &str) -> GodotExecutable {
    let version_file = dir.join(VERSION_FILE);
    fs::write(&version_file, "4.7.1\n").expect("write .godot-version");
    let godot_bin = dir.join("bin/fake-godot");
    let body = script_body
        .replace("@INDEX@", psiv_native_verify::run_root::EXTENSION_INDEX)
        .replace("@ENTRY@", psiv_native_verify::run_root::EXTENSION_ENTRY);
    write_executable(&godot_bin, &body);
    let env = GodotEnv::new().with_godot(godot_bin.to_string_lossy().as_ref());
    resolve(&env, &version_file).expect("resolve synthetic Godot via real version probe")
}

fn setup_run_root(checkout: &Checkout, projects: usize) -> RunRoot {
    create_run_root(
        &checkout.dir.join("run-root"),
        &checkout.options().with_projects(projects),
    )
    .expect("create run root")
}

/// Synthetic Godot stand-in:
/// - Handles `--version` with `4.7.1.stable.official.synthetic`
/// - Records launch argv, cwd, save-dir emptiness, and env vars into `$PSIV_SAVE_DIR/probe.env`
/// - Copies fixture PNGs from `$FAKE_SHOT_FIXTURES/<shot-basename>` to each scheduled shot path
///   (unless `$FAKE_GODOT_MODE` selects hang / skip / corrupt / leak-run / leak-godot / fail-exit)
const FAKE_GODOT_SCRIPT: &str = r#"#!/bin/sh
set -eu
if [ "${1:-}" = "--version" ]; then
  echo "4.7.1.stable.official.synthetic"
  exit 0
fi

# The shipped client discovers its extension in this project, not the checkout.
[ -f "@INDEX@" ] && grep -Fxq "@ENTRY@" "@INDEX@" || exit 47

godot_log=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--log-file" ]; then
    godot_log="$arg"
  fi
  prev="$arg"
done

save_count="$(find "$PSIV_SAVE_DIR" -mindepth 1 -maxdepth 1 | wc -l | tr -d ' ')"
{
  printf 'CWD=%s\n' "$PWD"
  printf 'SAVE_COUNT_AT_START=%s\n' "$save_count"
  printf 'DISPLAY=%s\n' "${DISPLAY:-}"
  printf 'LIBGL_ALWAYS_SOFTWARE=%s\n' "${LIBGL_ALWAYS_SOFTWARE:-}"
  printf 'PSIV_DEBUG_SCENE_TICKS=%s\n' "${PSIV_DEBUG_SCENE_TICKS:-}"
  printf 'PSIV_SAVE_DIR=%s\n' "${PSIV_SAVE_DIR:-}"
  printf 'PSIV_DEBUG_SHOT_SCHEDULE=%s\n' "${PSIV_DEBUG_SHOT_SCHEDULE:-}"
  printf 'PSIV_RUNTIME_PACK=%s\n' "${PSIV_RUNTIME_PACK:-}"
  printf 'HOME=%s\n' "${HOME:-}"
  printf 'HAS_XAUTHORITY=%s\n' "${XAUTHORITY+yes}"
  printf 'HAS_PSIV_SETTINGS=%s\n' "${PSIV_SETTINGS+yes}"
  printf 'HAS_PSIV_DEBUG_SHOT=%s\n' "${PSIV_DEBUG_SHOT+yes}"
  printf 'HAS_PSIV_DEBUG_SHOT_FRAME=%s\n' "${PSIV_DEBUG_SHOT_FRAME+yes}"
  printf 'HAS_PSIV_DEBUG_SHOT_LAST=%s\n' "${PSIV_DEBUG_SHOT_LAST+yes}"
  printf 'HAS_PSIV_DEBUG_STATE=%s\n' "${PSIV_DEBUG_STATE+yes}"
  printf 'ARGV=%s\n' "$*"
} > "$PSIV_SAVE_DIR/probe.env"

mode="${FAKE_GODOT_MODE:-normal}"
if [ "$mode" = "hang" ]; then
  sleep 30
  exit 0
fi

if [ -n "$godot_log" ]; then
  mkdir -p "$(dirname "$godot_log")"
  : > "$godot_log"
fi

if [ "$mode" != "skip-shots" ]; then
  sed -n 's/^[[:space:]]*"shot":[[:space:]]*"\([^"]*\)".*/\1/p' "$PSIV_DEBUG_SHOT_SCHEDULE" | while IFS= read -r shot_path; do
    base="$(basename "$shot_path")"
    if [ "$mode" = "corrupt" ]; then
      printf 'not-a-valid-png' > "$shot_path"
    elif [ -f "$FAKE_SHOT_FIXTURES/$base" ]; then
      cp "$FAKE_SHOT_FIXTURES/$base" "$shot_path"
    fi
  done
fi

case "$mode" in
  leak-run)
    echo "WARNING: 2 ObjectDB instances were leaked at exit" >&2
    ;;
  leak-godot)
    echo "ERROR: 1 resources still in use at exit" >> "$godot_log"
    ;;
  fail-exit)
    exit 9
    ;;
esac
exit 0
"#;

fn parse_probe_env(path: &Path) -> BTreeMap<String, String> {
    let text = fs::read_to_string(path).expect("read launch probe.env");
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

#[cfg(unix)]
fn write_expected_frames(root: &std::path::Path, pairs: &[Pair<'_>], png: &[u8]) {
    for pair in pairs {
        let path = root.join(pair.oracle_frame);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, png).unwrap();
    }
}

#[test]
fn end_to_end_execution_groups_shared_envs_checks_regions_and_neutralizes_env() {
    let checkout = Checkout::new("certify-e2e-pass");
    let run_root = setup_run_root(&checkout, 2);
    let godot = setup_fake_godot(&checkout.dir, FAKE_GODOT_SCRIPT);
    let receipt = checkout.dir.join("receipt");
    let fixtures = checkout.dir.join("shot-fixtures");
    fs::create_dir_all(&fixtures).unwrap();

    // Oracle frames on disk (whole-frame and cropped region).
    let base_png = solid_retail_png([16, 48, 96]);
    let outside_region_diff_png = retail_png_with_pixel([16, 48, 96], 0, 0, [255, 0, 0]);
    let inside_region_diff_png = retail_png_with_pixel([16, 48, 96], 20, 20, [255, 255, 0]);
    let base_sha = sha256(&base_png);

    // Pair fixtures:
    // - shared-a (whole frame): exact match
    // - shared-b (cropped region [10, 10, 40, 40]): pixel diff at (0,0) OUTSIDE crop -> exact 0.000000 match!
    // - solo-diff (cropped region [10, 10, 40, 40]): pixel diff at (20,20) INSIDE crop -> fails with nonzero RMSE!
    fs::write(fixtures.join("shared-a-t50.png"), &base_png).unwrap();
    fs::write(fixtures.join("shared-b-t120.png"), &outside_region_diff_png).unwrap();
    fs::write(fixtures.join("solo-diff-t80.png"), &inside_region_diff_png).unwrap();

    let crop_recipe = Recipe {
        name: "CROP_SYNTH",
        tape: "oracle/tapes/36_teleport_windows.tape",
        patches: &[],
        frames: &[200, 300],
        region: Some(Region::new(10, 10, 40, 40)),
    };
    let shared_env: &[(&str, &str)] = &[("PSIV_DEBUG_EVENT", "0x7D")];
    let solo_env: &[(&str, &str)] = &[("PSIV_DEBUG_CAMP", "1")];
    let pairs = vec![
        Pair {
            name: "shared-a",
            env: shared_env,
            tick: 50,
            oracle_frame: "expected/frame_100.png",
            oracle_sha256: &base_sha,
            recipe: None,
        },
        Pair {
            name: "shared-b",
            env: shared_env,
            tick: 120,
            oracle_frame: "expected/frame_200.png",
            oracle_sha256: &base_sha,
            recipe: Some(&crop_recipe),
        },
        Pair {
            name: "solo-diff",
            env: solo_env,
            tick: 80,
            oracle_frame: "expected/frame_300.png",
            oracle_sha256: &base_sha,
            recipe: Some(&crop_recipe),
        },
    ];
    let flags = CertifyFlags::bundled().unwrap();
    write_expected_frames(&checkout.dir, &pairs, &base_png);
    let plan = CertificationPlan::from_pairs(pairs, flags.clone()).unwrap();
    assert_eq!(plan.groups.len(), 2);

    // Caller environment deliberately polluted with stripped keys and caller pack override.
    let mut inherited = env_of(&[
        ("PATH", &std::env::var("PATH").unwrap_or_default()),
        ("HOME", "/caller/home"),
        ("PSIV_RUNTIME_PACK", "/caller/override-pack"),
        ("PSIV_SETTINGS", "/caller/settings.json"),
        ("XAUTHORITY", "/caller/.Xauthority"),
        ("FAKE_SHOT_FIXTURES", fixtures.to_str().unwrap()),
    ]);
    for key in SINGLE_SHOT_ENV_KEYS {
        inherited.insert(key.to_owned(), "/caller/single-shot".to_owned());
    }

    let config = ExecutionConfig::new(&checkout.dir, &receipt, 2, &flags)
        .with_display(DisplayMode::configured_displays([":41", ":42"]))
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_inherited_env(inherited);

    let outcome = execute_plan(&plan, &run_root, &godot, &config).expect("execute synthetic plan");
    assert_eq!(outcome.planned_launches, 2);
    assert_eq!(outcome.executed_launches, 2);
    assert_eq!(outcome.workers, 2);
    assert_eq!(outcome.scheduled_captures, 3);
    assert_eq!(outcome.completed_captures, 3);
    assert!(outcome.interrupted.is_none());
    assert_eq!(outcome.passed_count(), 2);
    assert!(!outcome.all_passed());

    let by_name: BTreeMap<&str, _> = outcome
        .verdicts
        .iter()
        .map(|verdict| (verdict.pair.as_str(), verdict))
        .collect();

    assert!(by_name["shared-a"].pass);
    assert_eq!(by_name["shared-a"].rmse.as_deref(), Some("0.000000"));
    assert_eq!(
        by_name["shared-a"].capture_group.as_deref(),
        Some("shared-a")
    );
    assert_eq!(
        by_name["shared-a"].capture_sha256.as_deref(),
        Some(base_sha.as_str())
    );

    // shared-b shared the same launch as shared-a and passed its crop region.
    assert!(by_name["shared-b"].pass);
    assert_eq!(by_name["shared-b"].rmse.as_deref(), Some("0.000000"));
    assert_eq!(
        by_name["shared-b"].capture_group.as_deref(),
        Some("shared-a")
    );

    // solo-diff failed with nonzero RMSE inside its crop region.
    assert!(!by_name["solo-diff"].pass);
    assert_eq!(
        by_name["solo-diff"].capture_group.as_deref(),
        Some("solo-diff")
    );
    assert_ne!(by_name["solo-diff"].rmse.as_deref(), Some("0.000000"));
    assert!(by_name["solo-diff"].rmse.is_some());

    // Verify environment neutralization, fresh saves, schedule JSON, and isolated CWD.
    let shared_probe = parse_probe_env(&receipt.join("shared-a-saves/probe.env"));
    assert_eq!(shared_probe["SAVE_COUNT_AT_START"], "0");
    assert_eq!(shared_probe["LIBGL_ALWAYS_SOFTWARE"], "1");
    assert_eq!(shared_probe["PSIV_DEBUG_SCENE_TICKS"], "1");
    assert_eq!(
        shared_probe["PSIV_RUNTIME_PACK"],
        run_root.pack().to_string_lossy()
    );
    assert_eq!(
        shared_probe["PSIV_SAVE_DIR"],
        receipt.join("shared-a-saves").to_string_lossy()
    );
    assert_eq!(
        shared_probe["PSIV_DEBUG_SHOT_SCHEDULE"],
        receipt.join("shared-a-schedule.json").to_string_lossy()
    );
    assert_eq!(shared_probe["HOME"], "/caller/home");
    assert!(
        run_root
            .projects
            .iter()
            .any(|project| project.canonicalize().unwrap() == Path::new(&shared_probe["CWD"])),
        "CWD {} must be an isolated run-root project",
        shared_probe["CWD"]
    );
    for stripped_flag in [
        "HAS_XAUTHORITY",
        "HAS_PSIV_SETTINGS",
        "HAS_PSIV_DEBUG_SHOT",
        "HAS_PSIV_DEBUG_SHOT_FRAME",
        "HAS_PSIV_DEBUG_SHOT_LAST",
        "HAS_PSIV_DEBUG_STATE",
    ] {
        assert_eq!(shared_probe[stripped_flag], "", "{stripped_flag} leaked");
    }
    assert_eq!(STRIPPED_INHERITED_ENV_KEYS.len(), 6);

    let schedule: Value =
        serde_json::from_str(&fs::read_to_string(receipt.join("shared-a-schedule.json")).unwrap())
            .unwrap();
    let entries = schedule.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["tick"], 50);
    assert_eq!(entries[1]["tick"], 120);

    run_root.release().unwrap();
}

#[test]
fn each_capture_needs_a_prepared_project_at_launch() {
    let checkout = Checkout::new("certify-project");
    let run_root = setup_run_root(&checkout, 1);
    let godot = setup_fake_godot(&checkout.dir, FAKE_GODOT_SCRIPT);
    let flags = CertifyFlags::bundled().unwrap();
    let plan = CertificationPlan::for_selection(&["title"]).unwrap();
    let env = env_of(&[("FAKE_GODOT_MODE", "skip-shots")]);
    let launch = |name| {
        capture_launch_group(&LaunchRequest {
            group: &plan.groups[0],
            run_root: &run_root,
            godot: &godot,
            flags: &flags,
            receipt: &checkout.dir.join(name),
            display: ":9",
            project: run_root.project(),
            inherited_env: &env,
            timeout: LaunchTimeout::ScaledInProcess,
        })
        .unwrap()
        .godot_exit
    };
    assert_eq!(launch("prepared"), 0);
    fs::remove_file(
        run_root
            .project()
            .join(psiv_native_verify::run_root::EXTENSION_INDEX),
    )
    .unwrap();
    assert_eq!(launch("unprepared"), 47);
    run_root.release().unwrap();
}

#[cfg(unix)]
#[test]
fn non_empty_save_directory_is_refused_before_launch() {
    let checkout = Checkout::new("certify-dirty-saves");
    let run_root = setup_run_root(&checkout, 1);
    let godot = setup_fake_godot(&checkout.dir, FAKE_GODOT_SCRIPT);
    let receipt = checkout.dir.join("receipt");
    let flags = CertifyFlags::bundled().unwrap();
    let plan = CertificationPlan::for_selection(&["title"]).unwrap();
    let group = &plan.groups[0];

    let dirty_saves = group.paths(&receipt).saves;
    fs::create_dir_all(&dirty_saves).unwrap();
    fs::write(dirty_saves.join("slot_1.sram"), b"stale save").unwrap();

    let err = capture_launch_group(&LaunchRequest {
        group,
        run_root: &run_root,
        godot: &godot,
        flags: &flags,
        receipt: &receipt,
        display: ":9",
        project: run_root.project(),
        inherited_env: &BTreeMap::new(),
        timeout: LaunchTimeout::ScaledInProcess,
    })
    .unwrap_err();
    assert!(matches!(err, ExecutionError::Launch { ref group, .. } if group == "title"));
    assert!(!group.paths(&receipt).run_log.exists());
    run_root.release().unwrap();
}

#[cfg(unix)]
#[test]
fn scaled_timeout_passes_exact_timeout_argv_and_fixed_timeout_terminates_hung_launch() {
    let checkout = Checkout::new("certify-timeouts");
    let run_root = setup_run_root(&checkout, 1);
    let godot = setup_fake_godot(&checkout.dir, FAKE_GODOT_SCRIPT);
    let receipt = checkout.dir.join("receipt");
    let flags = CertifyFlags::bundled().unwrap();
    let plan = CertificationPlan::for_selection(&["camp-root"]).unwrap();
    let group = &plan.groups[0];

    // 1) Scaled mode passes exact `timeout <capture_timeout_s>s <godot> --path <project> ...`
    let fake_bin = checkout.dir.join("fake-timeout-bin");
    let recorded_argv = checkout.dir.join("timeout-argv.txt");
    write_executable(
        &fake_bin.join("timeout"),
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > '{}'\nshift\nexec \"$@\"\n",
            recorded_argv.display()
        ),
    );
    let mut env = env_of(&[
        ("FAKE_GODOT_MODE", "skip-shots"),
        (
            "PATH",
            &format!(
                "{}:{}",
                fake_bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        ),
    ]);
    let scaled = capture_launch_group(&LaunchRequest {
        group,
        run_root: &run_root,
        godot: &godot,
        flags: &flags,
        receipt: &receipt.join("scaled"),
        display: ":19",
        project: run_root.project(),
        inherited_env: &env,
        timeout: LaunchTimeout::Scaled,
    })
    .expect("scaled launch");
    assert_eq!(scaled.godot_exit, 0);
    assert!(!scaled.timed_out);

    let argv_lines: Vec<String> = fs::read_to_string(&recorded_argv)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(argv_lines[0], format!("{}s", capture_timeout_s(60)));
    assert_eq!(argv_lines[1], godot.path().to_string_lossy());
    assert_eq!(argv_lines[2], "--path");
    assert_eq!(argv_lines[3], run_root.project().to_string_lossy());
    let quit_after = (60 + QUIT_MARGIN).to_string();
    assert_eq!(
        argv_lines[argv_lines.len() - 2..],
        ["--quit-after", quit_after.as_str()]
    );

    // 2) Fixed timeout terminates a hung Godot launch and reports exit 124 + timed_out.
    env.insert("FAKE_GODOT_MODE".to_owned(), "hang".to_owned());
    let hung = capture_launch_group(&LaunchRequest {
        group,
        run_root: &run_root,
        godot: &godot,
        flags: &flags,
        receipt: &receipt.join("fixed"),
        display: ":19",
        project: run_root.project(),
        inherited_env: &env,
        timeout: LaunchTimeout::Fixed(Duration::from_millis(150)),
    })
    .expect("fixed timeout returns exit 124");
    assert!(hung.timed_out);
    assert_eq!(hung.godot_exit, TIMEOUT_EXIT_CODE);

    run_root.release().unwrap();
}

#[cfg(unix)]
#[test]
fn exit_leaks_fail_all_pairs_of_leaked_group_only_and_cache_one_scan_per_group() {
    let checkout = Checkout::new("certify-exit-leaks");
    let run_root = setup_run_root(&checkout, 2);
    let receipt = checkout.dir.join("receipt");
    let fixtures = checkout.dir.join("fixtures");
    fs::create_dir_all(&fixtures).unwrap();

    let png = solid_retail_png([40, 80, 120]);
    let sha = sha256(&png);

    for shot in ["leaked-1-t20.png", "leaked-2-t40.png", "clean-1-t30.png"] {
        fs::write(fixtures.join(shot), &png).unwrap();
    }

    // Fake Godot leaks only when PSIV_DEBUG_EVENT=0x7D (the shared leaked group).
    let leak_godot_script = format!(
        "#!/bin/sh\nset -eu\n\
         if [ \"${{1:-}}\" = '--version' ]; then echo '4.7.1.stable.official.synthetic'; exit 0; fi\n\
         if [ \"${{PSIV_DEBUG_EVENT:-}}\" = '0x7D' ]; then export FAKE_GODOT_MODE=leak-godot; else export FAKE_GODOT_MODE=normal; fi\n\
         exec '{}'/bin/base-godot \"$@\"\n",
        checkout.dir.display()
    );
    write_executable(&checkout.dir.join("bin/base-godot"), FAKE_GODOT_SCRIPT);
    let godot = setup_fake_godot(&checkout.dir, &leak_godot_script);

    let leaked_env: &[(&str, &str)] = &[("PSIV_DEBUG_EVENT", "0x7D")];
    let clean_env: &[(&str, &str)] = &[("PSIV_DEBUG_CAMP", "1")];
    let pairs = vec![
        Pair {
            name: "leaked-1",
            env: leaked_env,
            tick: 20,
            oracle_frame: "expected/frame_10.png",
            oracle_sha256: &sha,
            recipe: None,
        },
        Pair {
            name: "leaked-2",
            env: leaked_env,
            tick: 40,
            oracle_frame: "expected/frame_10.png",
            oracle_sha256: &sha,
            recipe: None,
        },
        Pair {
            name: "clean-1",
            env: clean_env,
            tick: 30,
            oracle_frame: "expected/frame_10.png",
            oracle_sha256: &sha,
            recipe: None,
        },
    ];
    let flags = CertifyFlags::bundled().unwrap();
    write_expected_frames(&checkout.dir, &pairs, &png);
    let plan = CertificationPlan::from_pairs(pairs, flags.clone()).unwrap();

    let inherited = env_of(&[
        ("PATH", &std::env::var("PATH").unwrap_or_default()),
        ("FAKE_SHOT_FIXTURES", fixtures.to_str().unwrap()),
    ]);

    // 1) In-process psiv-exit-leaks fails both pairs of the leaked group and passes clean-1.
    let config = ExecutionConfig::new(&checkout.dir, receipt.join("inproc"), 2, &flags)
        .with_display(DisplayMode::configured_displays([":51", ":52"]))
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_inherited_env(inherited.clone());
    let outcome = execute_plan(&plan, &run_root, &godot, &config).unwrap();
    let by_name: BTreeMap<&str, _> = outcome
        .verdicts
        .iter()
        .map(|verdict| (verdict.pair.as_str(), verdict))
        .collect();
    assert!(!by_name["leaked-1"].pass);
    assert!(!by_name["leaked-2"].pass);
    assert_eq!(
        by_name["leaked-1"].exit_leaks.as_ref().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        by_name["leaked-2"].exit_leaks,
        by_name["leaked-1"].exit_leaks
    );
    assert!(by_name["clean-1"].pass);
    assert_eq!(by_name["clean-1"].exit_leaks.as_deref(), Some(&[][..]));

    // 2) Command backend runs ONCE per launch group (2 calls for 3 pairs) and fails closed on exit 2.
    let counter_file = checkout.dir.join("leak-scan-calls.txt");
    let fake_scanner = checkout.dir.join("bin/fake-exit-leaks");
    write_executable(
        &fake_scanner,
        &format!(
            "#!/bin/sh\nset -eu\necho call >> '{}'\n\
             if grep -q 'still in use at exit' \"$1\" \"$2\" 2>/dev/null; then\n\
               echo '1 resources still in use at exit'\n\
               exit 1\n\
             fi\n\
             exit 0\n",
            counter_file.display()
        ),
    );
    let cmd_config = ExecutionConfig::new(&checkout.dir, receipt.join("cmd"), 2, &flags)
        .with_display(DisplayMode::configured_displays([":51", ":52"]))
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_exit_leaks(ExitLeakBackend::Command(fake_scanner))
        .with_inherited_env(inherited);
    let cmd_outcome = execute_plan(&plan, &run_root, &godot, &cmd_config).unwrap();
    assert_eq!(cmd_outcome.passed_count(), 1);
    let call_count = fs::read_to_string(&counter_file).unwrap().lines().count();
    assert_eq!(
        call_count, 2,
        "exit leaks must be scanned once per launch group"
    );

    let failing_scanner = checkout.dir.join("bin/broken-exit-leaks");
    write_executable(&failing_scanner, "#!/bin/sh\necho broken >&2\nexit 2\n");
    let err = scan_exit_leaks(
        &ExitLeakBackend::Command(failing_scanner),
        &receipt.join("cmd/clean-1-run.log"),
        &receipt.join("cmd/clean-1-godot.log"),
    )
    .unwrap_err();
    assert!(matches!(err, ExecutionError::ExitLeak(_)));

    // Cache a failed scan too. Both pairs in the broken group must fail,
    // while an unrelated launch can still produce a passing verdict.
    let broken = checkout.dir.join("bin/fail-leaked-group");
    write_executable(
        &broken,
        &format!(
            "#!/bin/sh\ncase \"$1\" in *leaked-1-run.log) echo scan >> '{}'; echo broken >&2; exit 2 ;; esac\nexit 0\n",
            counter_file.display()
        ),
    );
    let mut broken_config = cmd_config.with_exit_leaks(ExitLeakBackend::Command(broken));
    broken_config.receipt_dir = receipt.join("broken");
    let result = execute_plan(&plan, &run_root, &godot, &broken_config).unwrap();
    assert!(result.interrupted.is_none());
    for verdict in &result.verdicts[..2] {
        assert!(!verdict.pass);
        assert!(verdict.error.as_deref().unwrap().contains("broken"));
    }
    assert!(result.verdicts[2].pass);
    assert_eq!(fs::read_to_string(counter_file).unwrap().lines().count(), 3);

    run_root.release().unwrap();
}

#[cfg(unix)]
#[test]
fn oracle_regeneration_shared_recipes_hash_pins_and_missing_or_corrupt_shots() {
    let checkout = Checkout::new("certify-oracle-and-shots");
    let run_root = setup_run_root(&checkout, 1);
    let godot = setup_fake_godot(&checkout.dir, FAKE_GODOT_SCRIPT);
    let receipt = checkout.dir.join("receipt");
    let fixtures = checkout.dir.join("fixtures");
    fs::create_dir_all(&fixtures).unwrap();

    let good_png = solid_retail_png([9, 18, 27]);
    let wrong_png = solid_retail_png([99, 18, 27]);
    let good_sha = sha256(&good_png);

    let oracle_src = checkout.dir.join("oracle-fixture.png");
    fs::write(&oracle_src, &good_png).unwrap();
    fs::write(fixtures.join("regen-1-t10.png"), &good_png).unwrap();
    fs::write(fixtures.join("regen-2-t20.png"), &good_png).unwrap();

    // Fake oracle host logs its invocation count and dumps all requested frames.
    let regen_calls = checkout.dir.join("regen-calls.txt");
    let fake_oracle = checkout.dir.join("bin/fake-oracle-host");
    write_executable(
        &fake_oracle,
        &format!(
            "#!/bin/sh\nset -eu\n\
             echo \"$*\" >> '{}'\n\
             frames=''\n\
             out_dir=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --dump-frames) frames=\"$2\"; shift 2 ;;\n\
                 --dump-frames-dir) out_dir=\"$2\"; shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             OLD_IFS=\"$IFS\"; IFS=','\n\
             for f in $frames; do\n\
               cp '{}' \"$out_dir/frame_$f.png\"\n\
             done\n\
             IFS=\"$OLD_IFS\"\n\
             echo 'regenerated ok'\n",
            regen_calls.display(),
            oracle_src.display()
        ),
    );

    let shared_recipe = Recipe {
        name: "SHARED_REGEN",
        tape: "oracle/tapes/27_opening_scene_presentation.tape",
        patches: &["7000:FFFFEC28:00AC"],
        frames: &[100, 200],
        region: None,
    };
    let bad_hash_recipe = Recipe {
        name: "BAD_HASH",
        tape: "oracle/tapes/28_meeting_rika_retail_probe.tape",
        patches: &[],
        frames: &[300],
        region: None,
    };
    let wrong_sha = sha256(&wrong_png);

    let env_a: &[(&str, &str)] = &[("PSIV_DEBUG_EVENT", "0x8007")];
    let env_b: &[(&str, &str)] = &[("PSIV_DEBUG_CAMP", "1")];
    let pairs = vec![
        Pair {
            name: "regen-1",
            env: env_a,
            tick: 10,
            oracle_frame: "build/certify/oracle/shared/frame_100.png",
            oracle_sha256: &good_sha,
            recipe: Some(&shared_recipe),
        },
        Pair {
            name: "regen-2",
            env: env_a,
            tick: 20,
            oracle_frame: "build/certify/oracle/shared/frame_200.png",
            oracle_sha256: &good_sha,
            recipe: Some(&shared_recipe),
        },
        // Negative control: regenerated bytes do not match pinned SHA-256 -> refused, never re-baselined.
        Pair {
            name: "bad-oracle",
            env: env_b,
            tick: 30,
            oracle_frame: "build/certify/oracle/bad/frame_300.png",
            oracle_sha256: &wrong_sha,
            recipe: Some(&bad_hash_recipe),
        },
    ];
    let flags = CertifyFlags::bundled().unwrap();
    let plan = CertificationPlan::from_pairs(pairs, flags.clone()).unwrap();

    let inherited = env_of(&[
        ("PATH", &std::env::var("PATH").unwrap_or_default()),
        ("FAKE_SHOT_FIXTURES", fixtures.to_str().unwrap()),
    ]);

    let config = ExecutionConfig::new(&checkout.dir, receipt.join("regen"), 1, &flags)
        .with_display(DisplayMode::configured(":61"))
        .with_oracle(OracleBackend::HostCommand {
            binary: fake_oracle,
            timeout: Some(Duration::from_secs(5)),
        })
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_inherited_env(inherited.clone());

    let outcome = execute_plan(&plan, &run_root, &godot, &config).unwrap();
    assert_eq!(outcome.planned_launches, 2);
    assert_eq!(
        outcome.executed_launches, 1,
        "bad-oracle group must not launch"
    );
    assert_eq!(outcome.passed_count(), 2);

    // Shared recipe ran ONCE for regen-1 + regen-2, plus 1 call for bad-oracle = 2 total calls.
    let oracle_invocations: Vec<String> = fs::read_to_string(&regen_calls)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(oracle_invocations.len(), 2);
    assert!(receipt.join("regen/regen-1-oracle.log").is_file());
    assert!(!receipt.join("regen/regen-2-oracle.log").exists());

    let bad_verdict = outcome
        .verdicts
        .iter()
        .find(|verdict| verdict.pair == "bad-oracle")
        .unwrap();
    assert!(!bad_verdict.pass);
    assert!(bad_verdict.capture_group.is_none());
    assert!(bad_verdict.error.is_some());

    // Negative controls: missing shot and corrupt shot fail closed.
    for (label, mode) in [("missing", "skip-shots"), ("corrupt", "corrupt")] {
        let mut fail_env = inherited.clone();
        fail_env.insert("FAKE_GODOT_MODE".to_owned(), mode.to_owned());
        let sub_plan = CertificationPlan::from_pairs(vec![plan.pairs[0]], flags.clone()).unwrap();
        let sub_cfg = ExecutionConfig::new(&checkout.dir, receipt.join(label), 1, &flags)
            .with_display(DisplayMode::configured(":62"))
            .with_launch_timeout(LaunchTimeout::ScaledInProcess)
            .with_inherited_env(fail_env);
        let res = execute_plan(&sub_plan, &run_root, &godot, &sub_cfg).unwrap();
        assert!(!res.all_passed(), "{label} must fail");
        assert!(!res.verdicts[0].pass, "{label}");
        if mode == "skip-shots" {
            assert!(res.verdicts[0].capture_sha256.is_none());
            assert!(res.verdicts[0].error.is_some());
        } else {
            assert!(res.verdicts[0].capture_sha256.is_some());
            assert!(res.verdicts[0].rmse.is_none());
        }
    }

    // CompareBackend::Command passes exact `--region` args and parses stdout.
    let cmp_args_file = checkout.dir.join("cmp-args.txt");
    let fake_cmp = checkout.dir.join("bin/fake-compare");
    write_executable(
        &fake_cmp,
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > '{}'\necho 'godot=320x224 normalized=320x224 oracle=320x224 rmse=0.000000'\n",
            cmp_args_file.display()
        ),
    );
    let shot_path = checkout
        .dir
        .join("build/certify/oracle/shared/frame_100.png");
    let result = compare_capture(
        &CompareBackend::Command(fake_cmp),
        &shot_path,
        &shot_path,
        &good_sha,
        Some(Region::new(1, 2, 30, 40)),
    )
    .unwrap();
    assert_eq!(result.rmse.as_deref(), Some("0.000000"));
    assert!(!result.report.is_empty());
    let cmp_argv: Vec<String> = fs::read_to_string(&cmp_args_file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        cmp_argv,
        vec![
            "--region".to_owned(),
            "1,2,30,40".to_owned(),
            shot_path.to_string_lossy().into_owned(),
            shot_path.to_string_lossy().into_owned(),
        ]
    );

    run_root.release().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn end_to_end_execution_works_with_fake_xvfb_display_mode() {
    let checkout = Checkout::new("certify-e2e-xvfb");
    let run_root = setup_run_root(&checkout, 1);
    let godot = setup_fake_godot(&checkout.dir, FAKE_GODOT_SCRIPT);
    let receipt = checkout.dir.join("receipt");
    let fixtures = checkout.dir.join("fixtures");
    fs::create_dir_all(&fixtures).unwrap();

    let png = solid_retail_png([5, 10, 15]);
    let sha = sha256(&png);
    fs::write(fixtures.join("xvfb-pair-t45.png"), &png).unwrap();

    let fake_xvfb = checkout.dir.join("bin/fake-xvfb");
    write_executable(
        &fake_xvfb,
        "#!/bin/sh\nset -eu\n\
         fd=''\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = '-displayfd' ]; then fd=\"$2\"; shift 2; else shift; fi\n\
         done\n\
         trap 'exit 0' TERM INT\n\
         printf '93\\n' > \"/proc/self/fd/$fd\"\n\
         while true; do sleep 1; done\n",
    );

    let flags = CertifyFlags::bundled().unwrap();
    let pairs = vec![Pair {
        name: "xvfb-pair",
        env: &[("PSIV_DEBUG_TITLE_SHOT", "1")],
        tick: 45,
        oracle_frame: "expected/frame_450.png",
        oracle_sha256: &sha,
        recipe: None,
    }];
    write_expected_frames(&checkout.dir, &pairs, &png);
    let plan = CertificationPlan::from_pairs(pairs, flags.clone()).unwrap();

    let inherited = env_of(&[
        ("PATH", &std::env::var("PATH").unwrap_or_default()),
        ("FAKE_SHOT_FIXTURES", fixtures.to_str().unwrap()),
    ]);
    let xvfb_cfg = XvfbConfig::from_flags(&flags)
        .with_program(&fake_xvfb)
        .with_start_timeout(Duration::from_secs(5))
        .with_terminate_timeout(Duration::from_secs(2));

    let config = ExecutionConfig::new(&checkout.dir, &receipt, 1, &flags)
        .with_display(DisplayMode::xvfb_with(xvfb_cfg))
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_inherited_env(inherited);

    let outcome = execute_plan(&plan, &run_root, &godot, &config).unwrap();
    assert!(outcome.all_passed());
    assert!(receipt.join("xvfb-0.log").is_file());
    let probe = parse_probe_env(&receipt.join("xvfb-pair-saves/probe.env"));
    assert_eq!(probe["DISPLAY"], ":93");

    run_root.release().unwrap();
}

#[test]
fn launch_error_stops_live_sibling_preserves_cause_and_completed_capture() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    let checkout = Checkout::new("certify-sibling-stop");
    let run_root = setup_run_root(&checkout, 2);
    let png = solid_retail_png([5, 6, 7]);
    let digest = sha256(&png);
    let envs = ["slow", "done", "broken", "queued"].map(|name| [("PSIV_DEBUG_PAIR", name)]);
    let pairs = envs
        .iter()
        .zip([400, 300, 200, 100])
        .map(|(env, tick)| Pair {
            name: env[0].1,
            env,
            tick,
            oracle_frame: "expected/frame_1.png",
            oracle_sha256: &digest,
            recipe: None,
        })
        .collect::<Vec<_>>();
    write_expected_frames(&checkout.dir, &pairs, &png);
    let plan = CertificationPlan::from_pairs(pairs, CertifyFlags::bundled().unwrap()).unwrap();
    let receipt = checkout.dir.join("receipt");
    let dirty = receipt.join("broken-saves");
    fs::create_dir_all(&dirty).unwrap();
    fs::write(dirty.join("stale"), b"stop").unwrap();

    // The second worker cannot reach the broken launch until the first is
    // running. The failing setup must stop that process without a signal.
    let godot = setup_fake_godot(
        &checkout.dir,
        r#"#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then echo 4.7.1.stable.official.synthetic; exit 0; fi
case "$PSIV_DEBUG_PAIR" in
  slow)
    echo "$$" > "$WORK/slow.pid"
    exec sleep 15 ;;
  done)
    while [ ! -s "$WORK/slow.pid" ]; do sleep 0.01; done
    cp "$WORK/expected/frame_1.png" "$WORK/receipt/done-t300.png" ;;
esac
"#,
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let config = ExecutionConfig::new(&checkout.dir, &receipt, 2, &plan.flags)
        .with_display(DisplayMode::configured_displays([":61", ":62"]))
        .with_launch_timeout(LaunchTimeout::Fixed(Duration::from_secs(10)))
        .with_inherited_env(env_of(&[
            ("WORK", checkout.dir.to_str().unwrap()),
            ("PATH", &std::env::var("PATH").unwrap()),
        ]))
        .with_cancel(Arc::clone(&cancel));
    let start = Instant::now();
    let result = execute_plan(&plan, &run_root, &godot, &config).unwrap();
    assert!(start.elapsed() < Duration::from_secs(5), "{result:?}");
    assert!(
        !cancel.load(Ordering::Acquire),
        "pool stop leaked to caller"
    );
    let reason = result.interrupted.as_deref().unwrap();
    assert!(
        reason.contains("launch broken:") && reason.contains("not empty"),
        "{reason}"
    );
    assert_eq!(result.completed_captures, 1);
    assert_eq!(result.passed_count(), 1);
    assert!(result.verdicts[1].pass);
    assert!(!receipt.join("queued-schedule.json").exists());
    let pid = fs::read_to_string(checkout.dir.join("slow.pid")).unwrap();
    let pid = rustix::process::Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
    assert_eq!(
        rustix::process::test_kill_process(pid),
        Err(rustix::io::Errno::SRCH)
    );
    run_root.release().unwrap();
}

mod comparison;
