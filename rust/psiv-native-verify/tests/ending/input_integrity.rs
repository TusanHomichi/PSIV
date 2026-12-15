//! Fail closed on pre-existing outputs, changing inputs and driver failures.
use std::fs;
use std::io::Write;

use psiv_native_verify::certification::{DisplayMode, collect_git_provenance};
use psiv_native_verify::ending::{EndingError, EndingRunConfig, run_ending_with_plan};

use crate::pipeline_and_controls::{
    FakeGodotOpts, resolve_fake_godot, setup_fake_ending_godot, setup_fake_oracle_copying,
    write_oracle_and_capture_fixtures,
};
use crate::{
    EndingFixture, fixture_env, sh_single_quote, synthetic_staff_captures, synthetic_staff_pairs,
    synthetic_staff_plan,
};

fn refused(label: &str, body: &str, exit: i32, expected: &str, plant_capture: bool) {
    let fixture = EndingFixture::new(label);
    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let captures = synthetic_staff_captures(&pairs);
    let dir = &fixture.checkout.dir;
    let receipt_dir = dir.join("receipt");
    let fixtures = write_oracle_and_capture_fixtures(dir, &pairs);
    let oracle = setup_fake_oracle_copying(dir, &fixtures);
    let input = fixture.checkout.source.join(plan.tape);
    let extra_body = body.replace("@TAPE@", &sh_single_quote(&input.to_string_lossy()));
    let started = dir.join("editor-started");
    if plant_capture {
        // Only the oracle produces this valid PNG. The editor still supplies
        // the other five captures and the complete observation manifest.
        let planted = dir.join("planted.png");
        fs::rename(fixtures.join("before.png"), &planted).unwrap();
        let mut script = fs::OpenOptions::new().append(true).open(&oracle).unwrap();
        writeln!(
            script,
            "cp {} {}",
            sh_single_quote(&planted.to_string_lossy()),
            sh_single_quote(&receipt_dir.join("before.png").to_string_lossy())
        )
        .unwrap();
    }
    let editor = setup_fake_ending_godot(
        dir,
        "godot-input",
        &FakeGodotOpts {
            fixtures: &fixtures,
            captures_json: &captures,
            output_env: plan.output_env,
            argv_log: Some(&started),
            env_log: None,
            driver_copy: None,
            extra_body: &extra_body,
            exit_code: exit,
        },
    );
    let godot = resolve_fake_godot(&fixture.checkout.source, &editor);
    let cfg = EndingRunConfig::new(&fixture.checkout.source, godot)
        .unwrap()
        .with_inherited_env(fixture_env())
        .with_display(DisplayMode::configured(":90"))
        .with_oracle_host(&oracle);
    let result = run_ending_with_plan(
        &plan,
        &receipt_dir,
        collect_git_provenance(&fixture.checkout.source),
        &cfg,
    );
    assert!(
        matches!(result, Err(EndingError::Runtime(ref m)) if m.contains(expected)),
        "{label}: expected {expected}, got {:?}",
        result.as_ref().err()
    );
    assert_eq!(started.exists(), !plant_capture);
    assert!(!receipt_dir.join("receipt.json").exists());
    assert!(!receipt_dir.join(".driver").exists());
}

#[test]
fn previous_phase_cannot_supply_a_native_capture() {
    refused("ending-stale-capture", "", 0, "before.png", true);
}

#[test]
fn receipt_cannot_describe_a_different_tape_than_the_one_regenerated() {
    refused(
        "ending-replaced-tape",
        "printf replaced > @TAPE@\n",
        0,
        "inputs changed",
        false,
    );
}

#[test]
fn nonzero_exit_refuses_even_complete_captures() {
    refused("ending-failed-driver", "", 7, "exit 7", false);
}

#[test]
fn manifest_and_negative_control_must_be_regular_files() {
    for name in ["captures.json", "cleared.png"] {
        let body = format!(
            "mv \"$out_dir/{name}\" \"$out_dir/original\"\nln -s original \"$out_dir/{name}\"\n"
        );
        refused("ending-symlink-result", &body, 0, "symbolic link", false);
    }
}
