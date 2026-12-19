//! Tests for duration boundaries, wait/still/gate formatting, non-UTF-8
//! inputs, and injectable observer metadata handling.

use super::super::*;
use super::StubObserver;
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use std::ffi::OsString;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::path::PathBuf;

#[test]
fn duration_parity_with_python_examples_and_boundaries() {
    // Representative human-readable durations across seconds, minutes, and hours.
    let python_examples = [
        None,
        Some(Duration::from_millis(400)),
        Some(Duration::from_secs(59)),
        Some(Duration::from_secs(60)),
        Some(Duration::from_secs(3599)),
        Some(Duration::from_secs(3600)),
        Some(Duration::from_secs(7500)),
    ];
    let rendered: Vec<String> = python_examples.into_iter().map(format_duration).collect();
    assert_eq!(
        rendered,
        [
            "?",
            "0 s",
            "59 s",
            "1 min",
            "59 min",
            "1 h 00 min",
            "2 h 05 min",
        ]
    );

    // Sub-second half-to-even rounding and minute/hour edges.
    assert_eq!(format_duration(Some(Duration::ZERO)), "0 s");
    assert_eq!(format_duration(Some(Duration::from_millis(500))), "0 s");
    assert_eq!(format_duration(Some(Duration::from_millis(501))), "1 s");
    assert_eq!(format_duration(Some(Duration::from_millis(1_500))), "2 s");
    assert_eq!(format_duration(Some(Duration::from_millis(2_500))), "2 s");
    assert_eq!(format_duration(Some(Duration::from_millis(59_499))), "59 s");
    // 59.5 s..60 s promotes to "1 min" rather than printing "60 s".
    assert_eq!(
        format_duration(Some(Duration::from_millis(59_500))),
        "1 min"
    );
    assert_eq!(
        format_duration(Some(Duration::from_millis(59_999))),
        "1 min"
    );
    assert_eq!(
        format_duration(Some(Duration::from_millis(119_999))),
        "1 min"
    );
    assert_eq!(format_duration(Some(Duration::from_secs(120))), "2 min");
    assert_eq!(
        format_duration(Some(Duration::from_millis(3_599_999))),
        "59 min"
    );
    assert_eq!(
        format_duration(Some(Duration::from_secs(3660))),
        "1 h 01 min"
    );
    assert_eq!(
        format_duration(Some(Duration::from_secs(360_000))),
        "100 h 00 min"
    );
    // Extreme durations stay exact without float precision loss or overflow.
    assert!(format_duration(Some(Duration::MAX)).ends_with(" min"));
}

#[test]
fn formatting_consumes_completed_values_and_matches_python_examples() {
    let observation = [HolderObservation::new(
        999_999,
        "build",
        Some(Duration::from_secs(61)),
        "holder worker",
    )];
    let lock = Path::new("lock");

    // Still-waiting and waiting lines format completed holder observations.
    assert_eq!(
        still_line(lock, Some(Duration::from_secs(2)), Some(&observation)),
        "still waiting for lock after 2 s; held by pid 999999 (build, up 1 min): holder worker"
    );
    assert_eq!(
        wait_line(
            lock,
            "exclusive",
            QueueSummary::new(1, 0, 0),
            Some(&observation)
        ),
        "waiting for lock; held by pid 999999 (build); 1 waiter(s) ahead, 0 of them priority, 0 gate(s); this waiter: exclusive"
    );

    // Pending (None) vs empty census (Some(&[])) must stay distinct.
    assert_eq!(
        still_line(lock, Some(Duration::from_secs(2)), None),
        "still waiting for lock after 2 s; holder diagnostics pending"
    );
    assert_eq!(
        still_line(lock, Some(Duration::from_secs(2)), Some(&[])),
        "still waiting for lock after 2 s; held by nobody"
    );
    assert_eq!(
        still_line(lock, None, None),
        "still waiting for lock after ?; holder diagnostics pending"
    );
    assert_eq!(
        wait_line(lock, "exclusive", QueueSummary::new(0, 0, 0), None),
        "waiting for lock; holder diagnostics pending; 0 waiter(s) ahead, 0 of them priority, 0 gate(s); this waiter: exclusive"
    );
    assert_eq!(
        wait_line(lock, "exclusive", QueueSummary::new(0, 0, 0), Some(&[])),
        "waiting for lock; held by pid none; 0 waiter(s) ahead, 0 of them priority, 0 gate(s); this waiter: exclusive"
    );

    // Multiple holders and rank tallying.
    let multiple = [
        HolderObservation::new(
            10,
            "capture",
            Some(Duration::from_secs(5)),
            "godot --headless",
        ),
        HolderObservation::new(20, "python", None, "?"),
    ];
    assert_eq!(
        still_line(lock, Some(Duration::from_secs(60)), Some(&multiple)),
        "still waiting for lock after 1 min; held by pid 10 (capture, up 5 s): godot --headless; pid 20 (python, up ?): ?"
    );
    let summary = QueueSummary::from_ahead_ranks([
        WaitRank::Gate,
        WaitRank::Priority,
        WaitRank::Normal,
        WaitRank::Priority,
    ]);
    assert_eq!(summary, QueueSummary::new(4, 2, 1));
    assert_eq!(
        wait_line(
            lock,
            &waiter_description("exclusive", WaitRank::Priority),
            summary,
            Some(&multiple),
        ),
        "waiting for lock; held by pid 10 (capture), 20 (python); 4 waiter(s) ahead, 2 of them priority, 1 gate(s); this waiter: exclusive, priority"
    );
    assert_eq!(
        waiter_description("exclusive", WaitRank::Gate),
        "exclusive, gate"
    );
    assert_eq!(waiter_description("build", WaitRank::Normal), "build");

    // Gate waiting and refusal lines.
    assert_eq!(
        gate_wait_line(Path::new("/tmp/build/gate/.lock")),
        "gate: waiting for /tmp/build/gate/.lock; holder diagnostics pending"
    );
    assert_eq!(
        gate_refusal_line(
            Path::new("/tmp/build/gate/.lock"),
            &[4242],
            "Resource temporarily unavailable"
        ),
        "gate refuses to start: another gate (pid 4242) holds /tmp/build/gate/.lock (Resource temporarily unavailable); heavy runs are serialized one at a time"
    );
    assert_eq!(
        gate_refusal_line(Path::new("/tmp/build/gate/.lock"), &[], "busy"),
        "gate refuses to start: another gate (pid unknown) holds /tmp/build/gate/.lock (busy); heavy runs are serialized one at a time"
    );
}

#[test]
fn non_utf8_cmdline_modes_and_truncation_preserve_valid_single_line_output() {
    // Raw /proc/<pid>/cmdline with NULs, invalid UTF-8, tabs, newlines, and emoji.
    let raw = b"python3\0-c\0bad\xff\xfe\targ\nline2\0\0\xf0\x9f\x9a\x80end\0";
    let formatted = format_cmdline(Some(raw), DEFAULT_COMMAND_CHARS);
    assert_eq!(
        formatted,
        "python3 -c bad\u{FFFD}\u{FFFD} arg line2 \u{1F680}end"
    );
    assert!(!formatted.contains('\n'));
    assert!(!formatted.contains('\t'));

    // Truncating on a multi-byte UTF-8 boundary counts Unicode scalars, never panics.
    let multi = "a\u{1F680}\u{FFFD}z".as_bytes();
    assert_eq!(format_cmdline(Some(multi), 2), "a\u{1F680}");
    assert_eq!(format_cmdline(Some(multi), 3), "a\u{1F680}\u{FFFD}");
    assert_eq!(format_cmdline(Some(multi), 0), "");

    // Absent, empty, NUL-only, and whitespace-only cmdlines render explicitly as "?".
    assert_eq!(format_cmdline(None, DEFAULT_COMMAND_CHARS), "?");
    assert_eq!(format_cmdline(Some(b""), DEFAULT_COMMAND_CHARS), "?");
    assert_eq!(format_cmdline(Some(b"\0\0\0"), DEFAULT_COMMAND_CHARS), "?");
    assert_eq!(
        format_cmdline(Some(b"  \t\n\0  "), DEFAULT_COMMAND_CHARS),
        "?"
    );
    assert_eq!(format_cmdline(None, 0), "");

    // Non-UTF-8 or blank mode bytes sanitize cleanly.
    let owner = LockOwner::from_raw_mode(77, b"build\xff\nworker");
    assert_eq!(owner.mode, "build\u{FFFD} worker");
    assert_eq!(LockOwner::from_raw_mode(77, b"   \t").mode, "?");
}

#[cfg(unix)]
#[test]
fn non_utf8_lock_paths_format_lossily_without_error() {
    let weird = PathBuf::from(OsString::from_vec(
        b"/tmp/psiv-\xff-\xfe/continuation-heavy.lock".to_vec(),
    ));
    let still = still_line(&weird, Some(Duration::from_secs(3)), None);
    let wait = wait_line(&weird, "build", QueueSummary::new(0, 0, 0), None);
    let gate_wait = gate_wait_line(&weird);
    let refusal = gate_refusal_line(&weird, &[99], "busy");
    for line in [&still, &wait, &gate_wait, &refusal] {
        assert!(
            line.contains("/tmp/psiv-\u{FFFD}-\u{FFFD}/continuation-heavy.lock"),
            "unexpected formatting: {line}"
        );
    }
}

#[test]
fn observe_holders_excludes_self_uses_when_unseen_and_handles_absent_metadata_and_errors() {
    let observer = StubObserver::with_owners(vec![
        LockOwner::new(100, "exclusive"),
        LockOwner::new(200, "build"),
        LockOwner::new(300, "   "),
    ]);
    observer.insert_metadata(
        200,
        ProcessMetadata::new(
            Some(Duration::from_secs(45)),
            Some(b"cargo\0test\0--workspace\0".to_vec()),
        ),
    );
    // PID 300 has vanished before metadata lookup -> absent age & cmdline.

    let lock = Path::new("/tmp/test.lock");
    let observed = observe_holders_excluding(&observer, lock, 100, 12).expect("observe succeeds");
    assert_eq!(
        *observer.seen_policies.lock().unwrap(),
        vec![OwnerReadPolicy::WhenUnseen]
    );
    assert_eq!(
        observed,
        vec![
            HolderObservation::new(200, "build", Some(Duration::from_secs(45)), "cargo test -"),
            HolderObservation::new(300, "?", None, "?"),
        ]
    );

    // Deliberate owner-lookup failure propagates so callers keep diagnostics unknown.
    let broken = StubObserver::failing("procfs permission denied");
    let error = observe_holders_excluding(&broken, lock, 100, DEFAULT_COMMAND_CHARS)
        .expect_err("owner failure must propagate");
    assert_eq!(error, "procfs permission denied");
}
