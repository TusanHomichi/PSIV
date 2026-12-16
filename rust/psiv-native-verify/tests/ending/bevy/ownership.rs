//! Evidence must remain independent of the host's own success claim.
use std::fs;

use psiv_native_verify::ending::EndingScene;
use serde_json::{Value, json};

use super::controls::assert_bevy_case_rejected;
use super::{
    FakeBevyHostOpts, build_bevy_receipt, canonical_dir, scene_bevy_captures, scene_pairs,
    scene_plan, valid_adapter,
};
use crate::EndingFixture;
use crate::pipeline_and_controls::{setup_fake_oracle_copying, write_oracle_and_capture_fixtures};

#[cfg(target_os = "linux")]
fn watch_open(path: &std::path::Path) -> impl Fn(i64) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

    let opened = inotify::init(CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&opened, path, WatchFlags::OPEN).unwrap();
    move |seconds| {
        let mut fds = [PollFd::new(&opened, PollFlags::IN)];
        poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: seconds,
                tv_nsec: 0,
            }),
        )
        .unwrap()
            != 0
    }
}

fn reject(
    scene: EndingScene,
    name: &str,
    change: impl FnOnce(&mut Value),
    script: &str,
    code: i32,
) {
    let f = EndingFixture::new(name);
    let temp = canonical_dir(&f.checkout.dir);
    let root = canonical_dir(&f.checkout.source);
    let pairs = scene_pairs(scene);
    let plan = scene_plan(scene, &pairs);
    let fixtures = write_oracle_and_capture_fixtures(&temp, &pairs);
    let oracle = setup_fake_oracle_copying(&temp, &fixtures);
    let mut rows = scene_bevy_captures(scene, &pairs);
    change(&mut rows);
    let case = temp.join(name);
    let dir = case.join("receipt");
    let receipt = build_bevy_receipt(&dir, &pairs, &rows, valid_adapter());
    assert_bevy_case_rejected(
        &root,
        &case,
        name,
        &plan,
        &oracle,
        &FakeBevyHostOpts::new(&fixtures)
            .with_captures(&rows)
            .with_bevy_receipt(&receipt)
            .with_extra(script)
            .with_exit(code),
    );
    if name.starts_with("planted-") {
        assert_eq!(
            fs::read_to_string(dir.join("untrusted-0/receipt.json")).unwrap(),
            r#"{"pass":true}"#
        );
    }
}

#[test]
fn matching_reports_cannot_claim_a_phase_before_the_debug_event() {
    reject(
        EndingScene::Staff,
        "event-has-not-fired",
        |rows| rows[0]["tick"] = json!(1),
        "",
        0,
    );
}

#[test]
fn matching_reports_cannot_claim_staff_after_the_deadline() {
    reject(
        EndingScene::Staff,
        "late-staff",
        |rows| rows[5]["tick"] = json!(45_001),
        "",
        0,
    );
}

#[test]
fn matching_reports_cannot_claim_credits_after_the_deadline() {
    reject(
        EndingScene::Credits,
        "late-credits",
        |rows| rows[7]["tick"] = json!(62_001),
        "",
        0,
    );
}

#[test]
fn a_host_supplied_verdict_is_retained_outside_the_authoritative_path() {
    for (name, code) in [("planted-success", 0), ("planted-error", 7)] {
        reject(
            EndingScene::Staff,
            name,
            |_| {},
            r#"printf '%s' '{"pass":true}' > "$out_dir/receipt.json"
"#,
            code,
        );
    }
}

#[test]
fn the_host_cannot_change_its_inputs_or_create_saves() {
    for (name, script) in [
        (
            "other-pack-file",
            r#"printf changed > "$PSIV_RUNTIME_PACK/unrelated""#,
        ),
        ("host-file", r#"printf '\n# changed\n' >> "$0""#),
        (
            "unexpected-save",
            r#"printf save > "$PSIV_SAVE_DIR/slot_2.sram""#,
        ),
        (
            "replace-saves",
            r#"mv "$PSIV_SAVE_DIR" "$out_dir/original-saves" && mkdir -m 700 "$PSIV_SAVE_DIR""#,
        ),
        (
            "repeated-key",
            r#"sed 's/"tick": 101/"tick": 5, "tick": 101/' "$out_dir/captures.json" > "$out_dir/changed" && mv "$out_dir/changed" "$out_dir/captures.json""#,
        ),
    ] {
        reject(EndingScene::Staff, name, |_| {}, &format!("{script}\n"), 0);
    }
}

#[test]
fn the_live_host_must_keep_saves_private() {
    reject(
        EndingScene::Staff,
        "public-saves",
        |_| {},
        "chmod 0777 \"$PSIV_SAVE_DIR\"\n",
        0,
    );
}

#[test]
fn oracle_artifacts_cannot_be_substituted_by_identical_native_pixels() {
    for link in [
        "ln -s \"$out_dir/before.png\"",
        "ln \"$out_dir/before.png\"",
    ] {
        let change = format!(
            "oracle=\"$out_dir/oracle/frame_42503.png\"\nrm \"$oracle\"\n{link} \"$oracle\"\n"
        );
        reject(EndingScene::Staff, "aliased-oracle", |_| {}, &change, 0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn cancellation_during_external_comparison_interrupts_without_a_passing_receipt() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use psiv_native_verify::certification::{CompareBackend, collect_git_provenance};
    use psiv_native_verify::ending::{EndingRunConfig, run_ending_with_plan};

    use super::setup_fake_bevy_host;
    use crate::cancel_support::{
        CancelCleanupGuard, assert_no_passing_receipt, setup_blocking_helper,
    };
    use crate::{fixture_env, sh_single_quote};

    let fixture = EndingFixture::new("ending-bevy-cancel-comparison");
    let dir = canonical_dir(&fixture.checkout.dir);
    let root = canonical_dir(&fixture.checkout.source);
    let pairs = scene_pairs(EndingScene::Staff);
    let captures = scene_bevy_captures(EndingScene::Staff, &pairs);
    let fixtures = write_oracle_and_capture_fixtures(&dir, &pairs);
    let oracle = setup_fake_oracle_copying(&dir, &fixtures);
    let case = dir.join("comparison-cancel");
    fs::create_dir_all(&case).expect("create case directory");
    let receipt_dir = case.join("receipt");
    let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, valid_adapter());

    let host_finished = dir.join("host-finished");
    let host = setup_fake_bevy_host(
        &case,
        "fake-bevy-comparison",
        &FakeBevyHostOpts::new(&fixtures)
            .with_captures(&captures)
            .with_bevy_receipt(&bevy_receipt)
            .with_extra(&format!(
                "printf 'finished\\n' > {}\n",
                sh_single_quote(&host_finished.to_string_lossy()),
            )),
    );
    let helper = setup_blocking_helper(&case, "fake-compare", "echo 'rmse=0.000000'\n");

    let cancel = Arc::new(AtomicBool::new(false));
    let config = EndingRunConfig::for_bevy(&root, &host)
        .expect("for_bevy config")
        .with_oracle_host(&oracle)
        .with_inherited_env(fixture_env())
        .with_compare(CompareBackend::Command(helper.bin))
        .with_cancel(Arc::clone(&cancel));
    let provenance = collect_git_provenance(&root);
    let receipt_path = receipt_dir.join("receipt.json");
    let mut cleanup = CancelCleanupGuard::spawn(
        cancel,
        helper.release_fifo,
        vec![helper.pid_file.clone()],
        move || {
            let plan = scene_plan(EndingScene::Staff, &pairs);
            run_ending_with_plan(&plan, &receipt_dir, provenance, &config)
        },
    );

    let comparison_pid = cleanup.wait_ready_pid(
        &helper.ready_fifo,
        &helper.pid_file,
        "fake external comparison",
    );
    assert!(
        host_finished.is_file(),
        "fake external comparison started before the host finished"
    );

    cleanup.cancel_and_expect_interrupted("external comparison ignored cancellation");
    cleanup.assert_reaped(comparison_pid, "fake external comparison command");
    assert_no_passing_receipt(&receipt_path);
}

#[cfg(target_os = "linux")]
#[test]
fn cancellation_during_post_host_identity_hash_interrupts_without_a_passing_receipt() {
    cancel_post_host_read(false);
}

#[cfg(target_os = "linux")]
#[test]
fn cancellation_during_post_host_oracle_read_interrupts_without_a_passing_receipt() {
    cancel_post_host_read(true);
}

#[cfg(target_os = "linux")]
fn cancel_post_host_read(oracle_frame: bool) {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use psiv_native_verify::certification::collect_git_provenance;
    use psiv_native_verify::ending::{EndingRunConfig, run_ending_with_plan};

    use super::setup_fake_bevy_host;
    use crate::cancel_support::{CancelCleanupGuard, READY_WAIT, assert_no_passing_receipt};
    use crate::replay::readiness::{ReadyFifo, wait_for_file_ready};
    use crate::{fixture_env, sh_single_quote};

    let fixture = EndingFixture::new(if oracle_frame {
        "ending-bevy-cancel-post-exit-oracle"
    } else {
        "ending-bevy-cancel-post-exit-identity"
    });
    let dir = canonical_dir(&fixture.checkout.dir);
    let root = canonical_dir(&fixture.checkout.source);
    let pairs = scene_pairs(EndingScene::Staff);
    let captures = scene_bevy_captures(EndingScene::Staff, &pairs);
    let fixtures = write_oracle_and_capture_fixtures(&dir, &pairs);
    let oracle = setup_fake_oracle_copying(&dir, &fixtures);
    let frame = pairs[0].frame;
    let case = dir.join("post-exit-identity");
    fs::create_dir_all(&case).expect("create case directory");
    let receipt_dir = case.join("receipt");
    let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, valid_adapter());

    let host_ready = dir.join("host-ready");
    let release_fifo = ReadyFifo::create(dir.join("host-release.fifo"));
    let host = setup_fake_bevy_host(
        &case,
        "fake-bevy-post-exit",
        &FakeBevyHostOpts::new(&fixtures)
            .with_captures(&captures)
            .with_bevy_receipt(&bevy_receipt)
            .with_extra(&format!(
                "printf 'ready\\n' > {ready}\nIFS= read -r _ < {release} || true\n",
                ready = sh_single_quote(&host_ready.to_string_lossy()),
                release = sh_single_quote(&release_fifo.path().to_string_lossy()),
            )),
    );

    let cancel = Arc::new(AtomicBool::new(false));
    let config = EndingRunConfig::for_bevy(&root, &host)
        .expect("for_bevy config")
        .with_oracle_host(&oracle)
        .with_inherited_env(fixture_env())
        .with_cancel(Arc::clone(&cancel));
    let provenance = collect_git_provenance(&root);
    let receipt_path = receipt_dir.join("receipt.json");
    let worker_receipt_dir = receipt_dir.clone();
    let mut cleanup = CancelCleanupGuard::spawn(cancel, release_fifo, Vec::new(), move || {
        let plan = scene_plan(EndingScene::Staff, &pairs);
        run_ending_with_plan(&plan, &worker_receipt_dir, provenance, &config)
    });

    assert!(
        wait_for_file_ready(&host_ready, READY_WAIT),
        "fake Bevy host never reached its release point"
    );

    // Wait until the original host and oracle were both admitted. Watch the
    // replacement inode so only the post-host scan can trigger the stop.
    let target = if oracle_frame {
        receipt_dir
            .join("oracle")
            .join(format!("frame_{frame}.png"))
    } else {
        host
    };
    assert!(target.is_file());
    let sparse = dir.join("sparse-evidence");
    fs::File::create_new(&sparse)
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    fs::rename(&sparse, &target).unwrap();
    let opened = watch_open(&target);
    cleanup.release();
    assert!(opened(10), "missing post-host scan of {target:?}");

    cleanup.cancel_and_expect_interrupted("post-exit identity hash ignored cancellation");
    assert_no_passing_receipt(&receipt_path);
}
