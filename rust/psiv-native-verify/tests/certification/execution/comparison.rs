//! Image identity and errors across the capture-to-comparison boundary.
use super::*;

#[test]
fn each_capture_needs_a_prepared_project_at_launch() {
    for wrapped in [false, true] {
        let checkout = Checkout::new("certify-project");
        let run_root = setup_run_root(&checkout, 1);
        let godot = if wrapped {
            setup_leak_godot(&checkout.dir)
        } else {
            setup_fake_godot(&checkout.dir, &fake_godot_script())
        };
        let png = solid_retail_png([21, 33, 54]);
        let shot = "title-t480.png";
        fs::write(checkout.dir.join(shot), &png).unwrap();
        let flags = CertifyFlags::bundled().unwrap();
        let plan = CertificationPlan::for_selection(&["title"]).unwrap();
        let env = env_of(&[
            ("PATH", &std::env::var("PATH").unwrap()),
            ("FAKE_SHOT_FIXTURES", checkout.dir.to_str().unwrap()),
        ]);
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
        assert_eq!(launch("prepared"), 0, "wrapped={wrapped}");
        assert_eq!(
            fs::read(checkout.dir.join("prepared").join(shot)).unwrap(),
            png
        );
        fs::remove_file(
            run_root
                .project()
                .join(psiv_native_verify::run_root::EXTENSION_INDEX),
        )
        .unwrap();
        assert_eq!(launch("unprepared"), 47, "wrapped={wrapped}");
        assert!(!checkout.dir.join("unprepared").join(shot).exists());
        run_root.release().unwrap();
    }
}

#[test]
fn launch_refuses_previous_outputs_before_writing_any_schedule() {
    let checkout = Checkout::new("certify-old-shots");
    let root = setup_run_root(&checkout, 1);
    let godot = setup_fake_godot(&checkout.dir, &fake_godot_script());
    let plan = CertificationPlan::for_selection(&["title"]).unwrap();
    let group = &plan.groups[0];
    let receipt = checkout.dir.join("existing");
    fs::create_dir(&receipt).unwrap();
    let entry = group.schedule_entries(&receipt).remove(0);
    let paths = group.paths(&receipt);
    let previous = solid_retail_png([5, 6, 7]);
    let target = checkout.dir.join("protected");
    fs::write(&target, &previous).unwrap();
    let env = env_of(&[("FAKE_GODOT_MODE", "skip-shots")]);
    for path in [
        &entry.shot,
        &entry.state,
        &paths.schedule,
        &paths.run_log,
        &paths.godot_log,
    ] {
        for link in [false, true] {
            if link {
                std::os::unix::fs::symlink(&target, path).unwrap();
            } else {
                fs::write(path, &previous).unwrap();
            }
            let err = capture_launch_group(&LaunchRequest {
                group,
                run_root: &root,
                godot: &godot,
                flags: &plan.flags,
                receipt: &receipt,
                display: ":9",
                project: root.project(),
                inherited_env: &env,
                timeout: LaunchTimeout::ScaledInProcess,
            })
            .unwrap_err();
            assert!(matches!(err, ExecutionError::Launch { .. }), "{err}");
            assert_eq!(fs::read(path).unwrap(), previous);
            assert_eq!(fs::read(&target).unwrap(), previous);
            assert!(!paths.saves.exists());
            fs::remove_file(path).unwrap();
            assert_eq!(fs::read_dir(&receipt).unwrap().count(), 0);
        }
    }
    root.release().unwrap();
}

#[test]
fn external_zero_must_agree_with_pixels_in_the_requested_region() {
    let checkout = Checkout::new("certify-external-parity");
    let shot = checkout.dir.join("shot.png");
    let oracle = checkout.dir.join("reference.png");
    let reference = solid_retail_png([0; 3]);
    fs::write(&oracle, &reference).unwrap();
    let mut pixels = vec![0; (RETAIL_W * RETAIL_H * 3) as usize];
    pixels[0] = 1;
    fs::write(&shot, encode_rgb(RETAIL_W, RETAIL_H, &pixels).unwrap()).unwrap();
    let fake = checkout.dir.join("bin/always-zero");
    write_executable(&fake, "#!/bin/sh\necho 'rmse=0.000000'\n");
    let compare = |region| {
        compare_capture(
            &CompareBackend::Command(fake.clone()),
            &shot,
            &oracle,
            &sha256(&reference),
            region,
        )
        .unwrap()
    };
    let wrong = compare(None);
    assert_eq!(wrong.rmse, None);
    assert!(wrong.report.contains("disagrees"), "{wrong:?}");
    assert_eq!(
        compare(Some(Region::new(1, 0, 10, 10))).rmse.as_deref(),
        Some("0.000000")
    );
    fs::write(&shot, b"not a PNG").unwrap();
    assert_eq!(compare(None).rmse, None);
}

#[test]
fn external_leak_scanner_cannot_hide_a_leak_or_report_failure_as_clean() {
    let checkout = Checkout::new("certify-leak-result");
    let run = checkout.dir.join("run.log");
    let log = checkout.dir.join("engine.log");
    let scanner = checkout.dir.join("bin/scanner");
    let check = || scan_exit_leaks(&ExitLeakBackend::Command(scanner.clone()), &run, &log);
    for script in ["exit 1", "echo 'leak' >&2; exit 1"] {
        write_executable(&scanner, &format!("#!/bin/sh\n{script}\n"));
        assert!(matches!(check(), Err(ExecutionError::ExitLeak(_))));
    }
    write_executable(&scanner, "#!/bin/sh\nexit 0\n");
    assert!(check().unwrap().is_empty());
    fs::write(
        &log,
        "ERROR: 1 resources still in use at exit (run with --verbose for details).\n",
    )
    .unwrap();
    assert!(!check().unwrap().is_empty());
}

#[test]
fn verdict_rechecks_the_pinned_frame_when_comparing_captured_pixels() {
    use psiv_native_verify::certification::{PairCapture, PreparedPair, evaluate_prepared_pairs};
    let checkout = Checkout::new("certify-pinned-frame");
    let oracle = checkout.dir.join("original.png");
    let shot = checkout.dir.join("shot.png");
    let baseline = solid_retail_png([8, 24, 64]);
    fs::write(&oracle, &baseline).unwrap();
    fs::write(&shot, &baseline).unwrap();
    let digest = sha256(&baseline);
    let pair = Pair {
        name: "guard",
        env: &[],
        tick: 1,
        oracle_frame: "expected/frame_100.png",
        oracle_sha256: &digest,
        recipe: None,
    };
    let prepared = PreparedPair {
        pair: &pair,
        oracle_path: Some(oracle.clone()),
        oracle_error: None,
    };
    let captured = PairCapture {
        shot: shot.clone(),
        godot_exit: 0,
        timed_out: false,
        seconds: 0.1,
        group: "guard".into(),
        run_log: checkout.dir.join("launch.log"),
        godot_log: checkout.dir.join("godot.log"),
    };
    let evaluate = |capture: PairCapture, backend: CompareBackend| {
        let captures = BTreeMap::from([(pair.name.to_owned(), capture)]);
        evaluate_prepared_pairs(
            std::slice::from_ref(&prepared),
            &captures,
            &backend,
            &ExitLeakBackend::InProcess,
        )
        .unwrap()
        .remove(0)
    };
    let exact = evaluate(captured.clone(), CompareBackend::InProcess);
    assert!(exact.pass, "{exact:?}");
    assert_eq!(exact.capture_sha256.as_ref(), Some(&digest));

    // The pinned oracle was valid at preparation. During the launch both files
    // are replaced with a different matching image, which must fail the pin.
    let other = solid_retail_png([8, 24, 65]);
    fs::write(&shot, &other).unwrap();
    fs::write(&oracle, &other).unwrap();
    let changed = evaluate(captured.clone(), CompareBackend::InProcess);
    assert!(!changed.pass, "{changed:?}");
    assert!(
        changed.error.as_deref().is_some_and(|e| e.contains("hash")),
        "{changed:?}"
    );

    let fake = checkout.dir.join("bin/compare");
    write_executable(&fake, "#!/bin/sh\necho 'rmse=0.000000'\n");
    let external = evaluate(captured, CompareBackend::Command(fake));
    assert!(!external.pass && external.error.is_some(), "{external:?}");
}

#[test]
fn verdict_rejects_zero_metric_from_an_unsuccessful_command() {
    let checkout = Checkout::new("certify-exit");
    let frame = checkout.dir.join("frame.png");
    let bytes = solid_retail_png([11, 12, 13]);
    fs::write(&frame, &bytes).unwrap();
    for code in [0, 9] {
        let fake = checkout.dir.join(format!("bin/compare-{code}"));
        write_executable(
            &fake,
            &format!("#!/bin/sh\necho 'rmse=0.000000'\nexit {code}\n"),
        );
        let result = compare_capture(
            &CompareBackend::Command(fake),
            &frame,
            &frame,
            &sha256(&bytes),
            None,
        )
        .unwrap();
        if code == 0 {
            assert_eq!(result.rmse.as_deref(), Some("0.000000"));
        } else {
            assert_eq!(result.rmse, None, "{result:?}");
            assert!(
                result.report.contains("exit") && result.report.contains('9'),
                "{result:?}"
            );
        }
    }
}

#[test]
fn verdict_rejects_an_external_comparison_that_replaces_an_input() {
    let checkout = Checkout::new("certify-replacement");
    for which in [1, 2] {
        let shot = checkout.dir.join("shot.png");
        let oracle = checkout.dir.join("oracle.png");
        let bytes = solid_retail_png([3, 5, 7]);
        fs::write(&shot, &bytes).unwrap();
        fs::write(&oracle, &bytes).unwrap();
        let fake = checkout.dir.join(format!("bin/compare-{which}"));
        write_executable(
            &fake,
            &format!("#!/bin/sh\nset -eu\nprintf changed > \"${which}\"\necho 'rmse=0.000000'\n"),
        );
        let result = compare_capture(
            &CompareBackend::Command(fake),
            &shot,
            &oracle,
            &sha256(&bytes),
            None,
        )
        .unwrap();
        assert_eq!(result.rmse, None, "{result:?}");
        assert!(result.report.contains("changed"), "{result:?}");
    }
}

#[test]
fn capture_io_and_external_compare_failures_keep_a_receipt_and_other_verdicts() {
    use psiv_native_verify::certification::{
        CertifyReceipt, collect_git_provenance, write_receipt,
    };

    let checkout = Checkout::new("certify-pair-errors");
    let run_root = setup_run_root(&checkout, 1);
    let png = solid_retail_png([1, 2, 3]);
    let digest = sha256(&png);
    let pairs = [("unreadable", 10), ("bad-command", 20), ("good", 30)].map(|(name, tick)| Pair {
        name,
        env: &[],
        tick,
        oracle_frame: "expected/frame_1.png",
        oracle_sha256: &digest,
        recipe: None,
    });
    write_expected_frames(&checkout.dir, &pairs, &png);
    let plan =
        CertificationPlan::from_pairs(pairs.to_vec(), CertifyFlags::bundled().unwrap()).unwrap();
    let godot = setup_fake_godot(
        &checkout.dir,
        r#"#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then echo 4.7.1.stable.official.synthetic; exit 0; fi
dir=$(dirname "$PSIV_DEBUG_SHOT_SCHEDULE")
mkdir "$dir/unreadable-t10.png"
cp "$FRAME" "$dir/bad-command-t20.png"
cp "$FRAME" "$dir/good-t30.png"
"#,
    );
    let compare = checkout.dir.join("bin/compare");
    write_executable(
        &compare,
        r#"#!/bin/sh
case "$1" in
  *bad-command-t20.png) echo 'rmse=0.000000'; exit 7 ;;
  *) echo 'rmse=0.000000' ;;
esac
"#,
    );
    for (label, binary) in [
        ("mixed", compare),
        ("missing", checkout.dir.join("missing-compare")),
    ] {
        let receipt = checkout.dir.join(label);
        let config = ExecutionConfig::new(&checkout.dir, &receipt, 1, &plan.flags)
            .with_display(DisplayMode::configured_displays([":62"]))
            .with_launch_timeout(LaunchTimeout::ScaledInProcess)
            .with_compare(CompareBackend::Command(binary))
            .with_inherited_env(env_of(&[
                ("PATH", &std::env::var("PATH").unwrap()),
                (
                    "FRAME",
                    checkout.dir.join("expected/frame_1.png").to_str().unwrap(),
                ),
            ]));
        let result =
            execute_plan(&plan, &run_root, &godot, &config).expect("pair failures are local");
        assert!(result.interrupted.is_none());
        assert!(!result.all_passed());
        let published = write_receipt(
            &receipt,
            &CertifyReceipt {
                git: collect_git_provenance(&checkout.source),
                jobs: result.workers,
                launches: result.planned_launches,
                oracle_s: result.oracle_s,
                capture_s: result.capture_s,
                interrupted: result.interrupted,
                backend: psiv_native_verify::certification::CaptureBackendKind::Godot,
                run_root: Some(run_root.record.clone()),
                bevy: None,
                pairs: result.verdicts,
            },
        )
        .unwrap();
        let json: Value = serde_json::from_slice(&fs::read(published).unwrap()).unwrap();
        let pairs = json["pairs"].as_array().unwrap();
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0]["pass"], false);
        assert!(
            pairs[0]["error"]
                .as_str()
                .unwrap()
                .contains("not a regular file")
        );
        assert_eq!(pairs[1]["pass"], false);
        assert_eq!(pairs[1]["capture_group"], "unreadable");
        if label == "mixed" {
            assert!(pairs[1]["compare"].as_str().unwrap().contains("exited 7"));
            assert_eq!(pairs[1]["error"], pairs[1]["compare"]);
            assert!(pairs[1]["rmse"].is_null());
            assert_eq!(pairs[2]["pass"], true);
        } else {
            assert!(pairs[1]["error"].as_str().unwrap().contains("cannot start"));
            assert_eq!(pairs[2]["pass"], false);
        }
    }
    run_root.release().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_comparison_replacing_an_image_with_a_pipe_cannot_block_revalidation() {
    const CHILD: &str = "PSIV_COMPARE_FIFO_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .env(CHILD,"1")
            .args(["--exact","execution::comparison::a_comparison_replacing_an_image_with_a_pipe_cannot_block_revalidation"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn().unwrap();
        let output = crate::signal_helpers::wait_child_output(child);
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    }
    use std::os::unix::fs::FileTypeExt;
    let checkout = Checkout::new("certify-fifo-compare");
    let shot = checkout.dir.join("shot.png");
    let oracle = checkout.dir.join("frame.png");
    let image = solid_retail_png([24, 58, 12]);
    let helper = checkout.dir.join("bin/compare");
    for (argument, path) in [(1, &shot), (2, &oracle)] {
        fs::write(&shot, &image).unwrap();
        fs::write(&oracle, &image).unwrap();
        write_executable(
            &helper,
            &format!(
                "#!/bin/sh\nset -eu\nrm \"${argument}\"\nmkfifo \"${argument}\"\necho 'rmse=0.000000'\n"
            ),
        );
        let result = compare_capture(
            &CompareBackend::Command(helper.clone()),
            &shot,
            &oracle,
            &sha256(&image),
            None,
        )
        .unwrap();
        assert_eq!(result.rmse, None);
        assert!(result.report.contains("image changed"), "{result:?}");
        assert!(path.symlink_metadata().unwrap().file_type().is_fifo());
        fs::remove_file(path).unwrap();
    }
}
