//! Regression for cooperative cancellation during the Godot ending verifier's
//! external exit-leak scan (`ExitLeakBackend::Command` + `EndingRunConfig::with_cancel`).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use psiv_native_verify::certification::{DisplayMode, ExitLeakBackend, collect_git_provenance};
use psiv_native_verify::ending::{EndingRunConfig, run_ending_with_plan};

use super::{
    FakeGodotOpts, resolve_fake_godot, setup_fake_ending_godot, setup_fake_oracle_copying,
    write_oracle_and_capture_fixtures,
};
use crate::cancel_support::{CancelCleanupGuard, assert_no_passing_receipt, setup_blocking_helper};
use crate::{
    EndingFixture, fixture_env, sh_single_quote, synthetic_staff_captures, synthetic_staff_pairs,
    synthetic_staff_plan,
};

#[test]
fn cancellation_during_external_exit_leaks_interrupts_without_a_passing_receipt() {
    let fixture = EndingFixture::new("ending-godot-cancel-exit-leaks");
    let pairs = synthetic_staff_pairs();
    let captures = synthetic_staff_captures(&pairs);
    let png_fixtures = write_oracle_and_capture_fixtures(&fixture.checkout.dir, &pairs);
    let fake_oracle = setup_fake_oracle_copying(&fixture.checkout.dir, &png_fixtures);

    let godot_finished = fixture.checkout.dir.join("godot-finished");
    let mark_finished = format!(
        "printf 'finished\\n' > {}\n",
        sh_single_quote(&godot_finished.to_string_lossy()),
    );
    let fake_godot = setup_fake_ending_godot(
        &fixture.checkout.dir,
        "godot-cancel-exit-leaks",
        &FakeGodotOpts {
            fixtures: &png_fixtures,
            captures_json: &captures,
            output_env: "PSIV_STAFF_OUTPUT",
            argv_log: None,
            env_log: None,
            driver_copy: None,
            extra_body: &mark_finished,
            exit_code: 0,
        },
    );
    let godot = resolve_fake_godot(&fixture.checkout.source, &fake_godot);
    let helper = setup_blocking_helper(&fixture.checkout.dir, "fake-exit-leaks-blocking", "");

    let cancel = Arc::new(AtomicBool::new(false));
    let receipt_dir = fixture.checkout.dir.join("receipt");
    let receipt_path = receipt_dir.join("receipt.json");
    let config = EndingRunConfig::new(&fixture.checkout.source, godot)
        .expect("ending config")
        .with_inherited_env(fixture_env())
        .with_display(DisplayMode::configured(":92"))
        .with_oracle_host(&fake_oracle)
        .with_exit_leaks(ExitLeakBackend::Command(helper.bin))
        .with_cancel(Arc::clone(&cancel));
    let provenance = collect_git_provenance(&fixture.checkout.source);

    let mut cleanup = CancelCleanupGuard::spawn(
        cancel,
        helper.release_fifo,
        vec![helper.pid_file.clone()],
        move || {
            let plan = synthetic_staff_plan(&pairs);
            run_ending_with_plan(&plan, &receipt_dir, provenance, &config)
        },
    );

    let helper_pid = cleanup.wait_ready_pid(
        &helper.ready_fifo,
        &helper.pid_file,
        "fake external exit-leak helper",
    );
    assert!(
        godot_finished.is_file(),
        "external exit-leak helper started before fake Godot finished"
    );

    cleanup.cancel_and_expect_interrupted("external exit-leak helper ignored cancellation");
    cleanup.assert_reaped(helper_pid, "fake external exit-leak helper");
    assert_no_passing_receipt(&receipt_path);
}
