//! Tests for `Snapshot` concurrency, refresh/stale-value semantics, and
//! bounded diagnostic publication under wedged observers or blocked outputs.

use super::super::*;
use super::{FakeClock, Gate, TEST_WAIT_TIMEOUT};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[test]
fn blocked_snapshot_returns_pending_then_completed_observation() {
    let entered = Gate::new();
    let release = Gate::new();
    let entered_scan = Arc::clone(&entered);
    let release_scan = Arc::clone(&release);

    let snapshot = Snapshot::new(
        move || -> Result<Vec<u32>, &'static str> {
            entered_scan.open();
            let _ = release_scan.wait(TEST_WAIT_TIMEOUT);
            Ok(vec![123])
        },
        DEFAULT_REFRESH_INTERVAL,
    );

    assert!(entered.wait(TEST_WAIT_TIMEOUT));
    assert_eq!(snapshot.value(), None);
    assert!(snapshot.is_scanning());

    release.open();
    assert!(snapshot.wait_for_idle(TEST_WAIT_TIMEOUT));
    assert_eq!(snapshot.value(), Some(vec![123]));
    assert!(!snapshot.is_scanning());
    snapshot.close_and_wait();
}

#[test]
fn close_prevents_late_publication_and_new_scans() {
    let entered = Gate::new();
    let release = Gate::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let entered_scan = Arc::clone(&entered);
    let release_scan = Arc::clone(&release);
    let calls_scan = Arc::clone(&calls);

    let snapshot = Snapshot::new(
        move || -> Result<Vec<u32>, &'static str> {
            calls_scan.fetch_add(1, Ordering::SeqCst);
            entered_scan.open();
            let _ = release_scan.wait(TEST_WAIT_TIMEOUT);
            Ok(vec![123])
        },
        Duration::ZERO,
    );

    assert!(entered.wait(TEST_WAIT_TIMEOUT));
    snapshot.close();
    assert!(snapshot.is_closed());
    release.open();
    snapshot.close_and_wait();

    assert_eq!(
        snapshot.value(),
        None,
        "an observation cannot publish after its wait ended"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "closed discovery cannot start another scan"
    );
}

#[test]
fn unavailable_and_panicking_diagnostics_stay_unknown_not_empty() {
    let err_snapshot: Snapshot<Vec<HolderObservation>> = Snapshot::new(
        || -> Result<Vec<HolderObservation>, io::Error> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unavailable",
            ))
        },
        DEFAULT_REFRESH_INTERVAL,
    );
    assert!(err_snapshot.wait_for_idle(TEST_WAIT_TIMEOUT));
    assert_eq!(err_snapshot.value(), None);
    err_snapshot.close_and_wait();

    let panic_snapshot: Snapshot<Vec<HolderObservation>> = Snapshot::new(
        || -> Result<Vec<HolderObservation>, &'static str> {
            panic!("deliberate scan panic");
        },
        DEFAULT_REFRESH_INTERVAL,
    );
    assert!(panic_snapshot.wait_for_idle(TEST_WAIT_TIMEOUT));
    assert_eq!(panic_snapshot.value(), None);
    panic_snapshot.close_and_wait();
}

#[test]
fn snapshot_refresh_keeps_stale_value_while_refreshing_and_clears_on_failure() {
    let clock = FakeClock::new();
    let scan_count = Arc::new(AtomicUsize::new(0));
    let second_entered = Gate::new();
    let second_release = Gate::new();

    let clock_fn = Arc::clone(&clock);
    let scan_count_fn = Arc::clone(&scan_count);
    let second_entered_fn = Arc::clone(&second_entered);
    let second_release_fn = Arc::clone(&second_release);

    let snapshot = Snapshot::with_clock(
        move || -> Result<Vec<u32>, &'static str> {
            let n = scan_count_fn.fetch_add(1, Ordering::SeqCst) + 1;
            match n {
                1 => Ok(vec![111]),
                2 => {
                    second_entered_fn.open();
                    let _ = second_release_fn.wait(TEST_WAIT_TIMEOUT);
                    Ok(vec![222])
                }
                _ => Err("proc unavailable"),
            }
        },
        Duration::from_secs(60),
        move || clock_fn.now(),
    );

    assert!(snapshot.wait_for_idle(TEST_WAIT_TIMEOUT));
    assert_eq!(snapshot.value(), Some(vec![111]));
    assert_eq!(scan_count.load(Ordering::SeqCst), 1);

    // Before refresh interval: no new scan starts.
    clock.advance(Duration::from_secs(59));
    assert_eq!(snapshot.value(), Some(vec![111]));
    assert_eq!(scan_count.load(Ordering::SeqCst), 1);

    // At refresh interval: triggers scan #2 while still returning stale value.
    clock.advance(Duration::from_secs(1));
    assert_eq!(snapshot.value(), Some(vec![111]));
    assert!(second_entered.wait(TEST_WAIT_TIMEOUT));
    assert_eq!(snapshot.value(), Some(vec![111]));
    assert!(snapshot.is_scanning());

    // Once scan #2 completes, updated value is published.
    second_release.open();
    assert!(snapshot.wait_for_idle(TEST_WAIT_TIMEOUT));
    assert_eq!(snapshot.value(), Some(vec![222]));

    // On scan #3 failure, stale value is cleared back to None (unknown).
    clock.advance(Duration::from_secs(60));
    let _ = snapshot.value();
    assert!(snapshot.wait_for_idle(TEST_WAIT_TIMEOUT));
    assert_eq!(snapshot.value(), None);
    snapshot.close_and_wait();
}

#[test]
fn bounded_output_times_out_wedged_observer_without_partial_census() {
    let release = Gate::new();
    let release_scan = Arc::clone(&release);
    let saw_stopped = Arc::new(AtomicBool::new(false));
    let saw_stopped_scan = Arc::clone(&saw_stopped);
    let finished = Gate::new();
    let finished_scan = Arc::clone(&finished);

    let mut out = Vec::new();
    let began = Instant::now();
    let status = bounded_output(
        move |buf, stopped| {
            writeln!(buf, "holders: none")?;
            let _ = release_scan.wait(TEST_WAIT_TIMEOUT);
            saw_stopped_scan.store(stopped.load(Ordering::Acquire), Ordering::Release);
            finished_scan.open();
            Ok(())
        },
        &mut out,
        Duration::from_millis(25),
    )
    .expect("timeout writes pending notice instead of failing");

    assert_eq!(status, BoundedOutputStatus::Pending);
    assert!(began.elapsed() < Duration::from_secs(1));
    let text = String::from_utf8(out).expect("utf-8 output");
    assert_eq!(text, format!("{STATUS_PENDING_NOTICE}\n"));
    assert!(!text.contains("holders: none"));

    release.open();
    assert!(finished.wait(TEST_WAIT_TIMEOUT));
    assert!(saw_stopped.load(Ordering::Acquire));
}

#[test]
fn bounded_output_preserves_complete_output_errors_and_panics() {
    let mut out = Vec::new();
    let status = bounded_output(
        |buf, _| {
            buf.extend_from_slice(b"known\n");
            Ok(())
        },
        &mut out,
        DEFAULT_STATUS_TIMEOUT,
    )
    .expect("complete output succeeds");
    assert_eq!(status, BoundedOutputStatus::Complete);
    assert_eq!(out, b"known\n");

    let mut err_out = Vec::new();
    let err = bounded_output(
        |buf, _| {
            buf.extend_from_slice(b"partial\n");
            Err(io::Error::new(io::ErrorKind::InvalidInput, "bad input"))
        },
        &mut err_out,
        DEFAULT_STATUS_TIMEOUT,
    )
    .expect_err("producer error must propagate");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert!(err.to_string().contains("bad input"));
    assert!(
        err_out.is_empty(),
        "failed producer cannot publish partial output"
    );

    let mut panic_out = Vec::new();
    let panic_err = bounded_output(
        |buf, _| {
            buf.extend_from_slice(b"partial\n");
            panic!("deliberate status panic");
        },
        &mut panic_out,
        DEFAULT_STATUS_TIMEOUT,
    )
    .expect_err("producer panic must surface as error");
    assert!(panic_err.to_string().contains("panicked"));
    assert!(panic_out.is_empty());
}

struct BlockingSink {
    entered: Arc<Gate>,
    release: Arc<Gate>,
    block_next: Arc<AtomicBool>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Write for BlockingSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.block_next.load(Ordering::Acquire) {
            self.entered.open();
            let _ = self.release.wait(TEST_WAIT_TIMEOUT);
        }
        self.written.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn bounded_writer_and_bounded_output_survive_blocked_output_sink() {
    let entered = Gate::new();
    let release = Gate::new();
    let block_next = Arc::new(AtomicBool::new(true));
    let written = Arc::new(Mutex::new(Vec::new()));

    let writer = BoundedWriter::new(BlockingSink {
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
        block_next: Arc::clone(&block_next),
        written: Arc::clone(&written),
    });

    // Observer finishes promptly, but the output sink is wedged.
    let began = Instant::now();
    let outcome = bounded_output_to_writer(
        |buf, _| {
            buf.extend_from_slice(b"complete census\n");
            Ok(())
        },
        &writer,
        Duration::from_millis(200),
        Duration::from_millis(25),
    )
    .expect("blocked output returns OutputBlocked rather than hanging");
    assert_eq!(outcome, BoundedOutputStatus::OutputBlocked);
    assert!(began.elapsed() < Duration::from_secs(1));
    assert!(entered.wait(TEST_WAIT_TIMEOUT));

    // A second write while the first is still wedged also times out promptly
    // without spawning extra workers or blocking indefinitely.
    let second = writer
        .write_line_bounded("dropped while wedged", Duration::from_millis(20))
        .expect("second write times out cleanly");
    assert_eq!(second, WriteStatus::TimedOut);

    // Unblock the sink: subsequent writes succeed cleanly.
    block_next.store(false, Ordering::Release);
    release.open();
    let third = writer
        .write_line_bounded("after unblock", TEST_WAIT_TIMEOUT)
        .expect("write succeeds once sink unblocks");
    assert_eq!(third, WriteStatus::Written);
    assert!(writer.close_and_wait(TEST_WAIT_TIMEOUT));

    let text = String::from_utf8(written.lock().unwrap().clone()).unwrap();
    assert!(text.contains("complete census\n"));
    assert!(!text.contains("dropped while wedged"));
    assert!(text.contains("after unblock\n"));
}

#[test]
fn bounded_writer_propagates_io_errors_and_handles_wedged_observer_plus_blocked_output() {
    struct BrokenPipeSink;
    impl Write for BrokenPipeSink {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "reader closed"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let broken = BoundedWriter::new(BrokenPipeSink);
    let error = broken
        .write_line_bounded("hello", TEST_WAIT_TIMEOUT)
        .expect_err("broken pipe must surface");
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert!(broken.close_and_wait(TEST_WAIT_TIMEOUT));

    // Both observer AND output sink wedged simultaneously: total wait stays bounded.
    let scan_release = Gate::new();
    let scan_release_worker = Arc::clone(&scan_release);
    let out_release = Gate::new();
    let writer = BoundedWriter::new(BlockingSink {
        entered: Gate::new(),
        release: Arc::clone(&out_release),
        block_next: Arc::new(AtomicBool::new(true)),
        written: Arc::new(Mutex::new(Vec::new())),
    });

    let began = Instant::now();
    let outcome = bounded_output_to_writer(
        move |buf, _| {
            buf.extend_from_slice(b"partial\n");
            let _ = scan_release_worker.wait(TEST_WAIT_TIMEOUT);
            Ok(())
        },
        &writer,
        Duration::from_millis(20),
        Duration::from_millis(20),
    )
    .expect("double-wedged diagnostic still returns cleanly");
    assert_eq!(outcome, BoundedOutputStatus::OutputBlocked);
    assert!(began.elapsed() < Duration::from_secs(1));

    scan_release.open();
    out_release.open();
    assert!(writer.close_and_wait(TEST_WAIT_TIMEOUT));
}

#[cfg(target_os = "linux")]
#[test]
fn bounded_writer_bounds_a_real_full_linux_pipe() {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    use nix::unistd::pipe;
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::AsRawFd;

    let (read_fd, write_fd) = pipe().expect("create Linux pipe");
    // Fill the pipe non-blockingly so the next blocking write stalls in the kernel.
    let current = fcntl(write_fd.as_raw_fd(), FcntlArg::F_GETFL).expect("F_GETFL");
    let flags = OFlag::from_bits_truncate(current);
    fcntl(
        write_fd.as_raw_fd(),
        FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK),
    )
    .expect("set O_NONBLOCK");
    let mut writer_file = File::from(write_fd);
    let chunk = [b'x'; 4096];
    loop {
        match writer_file.write(&chunk) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
            Err(err) => panic!("unexpected pipe fill error: {err}"),
        }
    }
    // Restore blocking mode so write_all genuinely blocks in the kernel.
    fcntl(writer_file.as_raw_fd(), FcntlArg::F_SETFL(flags)).expect("clear O_NONBLOCK");

    let bounded = BoundedWriter::new(writer_file);
    let began = Instant::now();
    let status = bounded
        .write_bounded(&[b'y'; 8192], Duration::from_millis(30))
        .expect("full pipe write times out instead of hanging");
    assert_eq!(status, WriteStatus::TimedOut);
    assert!(began.elapsed() < Duration::from_secs(1));

    // Drop the read end so the blocked kernel write unblocks (EPIPE) and exits cleanly.
    let mut reader_file = File::from(read_fd);
    let mut drain = [0u8; 4096];
    let _ = reader_file.read(&mut drain);
    drop(reader_file);
    assert!(bounded.close_and_wait(TEST_WAIT_TIMEOUT));
}
