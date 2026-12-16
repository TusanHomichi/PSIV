use super::*;

#[test]
fn stopped_exit_scan_takes_precedence_over_a_broken_log() {
    let temp = psiv_testkit::scratch_dir("exit-scan-stop");
    let log = temp.path().join("log");
    std::os::unix::fs::symlink(&log, &log).unwrap();
    let stop = AtomicBool::new(true);
    for backend in [
        ExitLeakBackend::InProcess,
        ExitLeakBackend::Command(log.clone()),
    ] {
        let check = |cancel| scan_exit_leaks_cancellable(&backend, &log, &log, cancel);
        assert!(matches!(
            check(Some(&stop)),
            Err(ExecutionError::Interrupted(_))
        ));
        assert!(matches!(check(None), Err(ExecutionError::ExitLeak(_))));
    }
}

#[test]
fn verdict_command_times_out_even_after_printing_a_passing_metric() {
    let start = Instant::now();
    let error = run_verdict_command(
        Command::new("sh").args(["-c", "echo rmse=0.000000; exec sleep 15"]),
        "comparison",
        ExecutionError::Compare,
        None,
        Duration::from_millis(100),
    )
    .unwrap_err();
    assert!(matches!(error, ExecutionError::Compare(ref reason) if reason.contains("timed out")));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn cancellation_rejects_an_incomplete_read_but_keeps_an_already_captured_pair() {
    use std::io::Read;
    let temp = psiv_testkit::scratch_dir("completed-pair");
    let path = temp.path().join("frame.png");
    let bytes = psiv_pack::png::encode_rgb(320, 224, &vec![38; 320 * 224 * 3]).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let pin = crate::sha256(&bytes);
    let cancel = AtomicBool::new(false);
    let result = check_evidence(Some(&cancel), "comparison", |scan| {
        let mut reader = scan.reader(bytes.as_slice());
        let mut first = [0; 1];
        reader.read_exact(&mut first).unwrap();
        cancel.store(true, Ordering::Release);
        assert!(reader.read_exact(&mut first).is_err());
        Ok(())
    });
    assert!(matches!(result, Err(ExecutionError::Interrupted(_))));

    let compare = |stop| {
        compare_capture_cancellable(&CompareBackend::InProcess, &path, &path, &pin, None, stop)
    };
    assert!(matches!(
        compare(Some(&cancel)),
        Err(ExecutionError::Interrupted(_))
    ));
    assert_eq!(compare(None).unwrap().rmse.as_deref(), Some("0.000000"));
}
