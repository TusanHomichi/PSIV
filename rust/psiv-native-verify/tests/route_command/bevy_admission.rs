//! Refuse unsupported evidence before a slot is occupied. A running CPU host
//! must stop and publish an interrupted summary before releasing its slot.
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::bevy::BevyRouteHarness;
use crate::replay::godot::sh_single_quote;
use crate::replay::process::ChildCleanupGuard;
use crate::signal_helpers::{
    assert_dead_soon, assert_lock_released, is_lock_held, send_signal, wait_child_output,
};
use crate::{LAUNCH_TIMEOUT, ReadyFifo, read_json, write_executable};
use rustix::process::Signal;

fn launch(h: &BevyRouteHarness, out: &Path, host: &Path) -> Command {
    let f = &h.fixture;
    let mut cmd = h.base_command(false);
    cmd.arg("--pack")
        .arg(&f.pack)
        .arg("--run-dir")
        .arg(&f.run_dir)
        .arg("--out")
        .arg(out)
        .arg("--bevy-host")
        .arg(host);
    cmd
}

#[test]
fn invalid_evidence_requests_never_reserve_a_slot_or_create_the_route() {
    let h = BevyRouteHarness::new("route-cpu-invalid");
    let f = &h.fixture;
    let dir = &f.checkout.dir;
    let out = dir.join("invalid");
    let observations = dir.join("observations.json");
    for (mode, request) in [
        (
            "rendered",
            r#"[{"label":"state","frame":1,"capture":true}]"#,
        ),
        ("past-prefix", r#"[{"label":"late","frame":11}]"#),
        (
            "duplicate",
            r#"[{"label":"state","frame":1,"capture":true,"capture":false}]"#,
        ),
    ] {
        fs::write(&observations, request).unwrap();
        let result = launch(&h, &out, Path::new("/bin/sh"))
            .args(["--until-chapter", "academy", "--observations"])
            .arg(&observations)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{mode}: {result:?}");
        assert!(!f.lock_file.exists() && !out.exists(), "{mode}");
    }

    for (flag, value) in [
        ("--library", "library.so"),
        ("--rss-every", "5000"),
        ("--xvfb-run-bin", "display"),
        ("--exit-leaks-bin", "leaks"),
        ("--drop-pad-at", "22"),
    ] {
        let result = launch(&h, &out, Path::new("/bin/sh"))
            .args([flag, value])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{flag}: {result:?}");
        assert!(!f.lock_file.exists() && !out.exists(), "{flag}");
    }
    for (host, dest) in [
        (&dir.join("missing"), out),
        (
            &Path::new("/bin/sh").to_path_buf(),
            f.pack.join("new-proof"),
        ),
    ] {
        let result = launch(&h, &dest, host).output().unwrap();
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        assert!(!f.lock_file.exists() && !dest.exists());
    }
}

#[test]
fn a_noop_gate_cannot_certify_a_route_or_probes() {
    let h = BevyRouteHarness::new("route-bevy-noop-gate");
    let f = &h.fixture;
    for probes in [false, true] {
        let out = f.checkout.dir.join(format!("noop-{probes}"));
        let mut cmd = launch(&h, &out, Path::new("/bin/sh"));
        if probes {
            cmd.args(["--continue-probes", "--campaign-bin"])
                .arg(&f.campaign_bin);
        }
        let result = cmd.args(["--gate-bin", "/bin/true"]).output().unwrap();
        assert!(!result.status.success(), "{result:?}");
        assert!(!out.exists());
    }
}

#[test]
fn sigterm_during_cpu_replay_reaps_the_host_and_preserves_partial_evidence() {
    for probes in [false, true] {
        assert_interrupted_replay(probes, false);
    }
}

#[test]
fn sigterm_during_postflight_stops_the_scan_and_preserves_partial_evidence() {
    assert_interrupted_replay(false, true);
}

fn assert_interrupted_replay(probes: bool, during_scan: bool) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

    let h = BevyRouteHarness::new("route-bevy-interrupt");
    let f = &h.fixture;
    let dir = &f.checkout.dir;
    let ready = ReadyFifo::create(dir.join("host-ready"));
    let host = dir.join("wait-for-stop");
    write_executable(
        &host,
        &format!(
            "#!/bin/sh\ntrap '' TERM\nprintf '%s\\n' \"$$\" > {}\nexec sleep 60\n",
            sh_single_quote(ready.path().to_str().unwrap())
        ),
    );
    let out = dir.join("run-output");
    let mut cmd = launch(&h, &out, &host);
    let (summary, tape) = if probes {
        cmd.args(["--continue-probes", "--campaign-bin"])
            .arg(&f.campaign_bin);
        ("continue-summary.json", "continue/00-academy/native")
    } else {
        ("summary.json", "native-tape")
    };
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut guard = ChildCleanupGuard::new(child);
    let pid = ready
        .wait_line_or_child_exit(guard.child_mut(), LAUNCH_TIMEOUT)
        .expect("ready CPU replay")
        .parse()
        .unwrap();
    assert!(is_lock_held(&f.lock_file));
    // Re-hashing the host starts a full postflight scan, including the
    // verifier, source tree and pack. It can outlast the lock supervisor's
    // grace period. Observe this operation directly, without a timing race.
    if during_scan {
        // The child has already booted. Replace only this fixture's host
        // with a sparse file, so an OPEN notification lets us interrupt
        // streaming postflight before a full hash could complete.
        let large = dir.join("sparse-host");
        fs::File::create_new(&large)
            .unwrap()
            .set_len(1 << 30)
            .unwrap();
        fs::rename(large, &host).unwrap();
    }
    let opened = inotify::init(CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&opened, &host, WatchFlags::OPEN).unwrap();
    let host_opened = |seconds| {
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
    };
    if during_scan {
        // A non-cancelled host failure must start normal postflight.
        send_signal(pid, Signal::KILL);
        assert!(host_opened(10), "the verifier never started postflight");
    }
    send_signal(guard.child_mut().id(), Signal::TERM);
    let result = wait_child_output(guard.take());
    assert_eq!(result.status.code(), Some(143), "{result:?}");
    assert_dead_soon(pid, "Bevy CPU host");
    assert_lock_released(&f.lock_file);
    for path in [out.join(tape).join("receipt.json"), out.join(summary)] {
        let receipt = read_json(&path);
        assert_eq!(receipt["pass"], false, "{}", path.display());
        assert!(
            receipt["interrupted"]
                .as_str()
                .is_some_and(|s| s.contains("TERM")),
            "{receipt}"
        );
    }
    assert!(!out.join("continue/01-holt").exists());
    if during_scan {
        let receipt = read_json(&out.join(tape).join("receipt.json"));
        let errors = receipt["evidence_errors"].as_array().unwrap();
        assert!(
            errors
                .iter()
                .filter_map(|v| v.as_str())
                .any(|error| { error.contains("cannot hash") && error.contains("SIGTERM") }),
            "{errors:?}"
        );
    } else {
        assert!(
            !host_opened(0),
            "started a full identity scan after cancellation"
        );
        fs::File::open(&host).unwrap();
        assert!(host_opened(0), "file-open control");
    }
    let report = read_json(&out.join(summary));
    let receipt_path = out.join(tape).join("receipt.json");
    if probes {
        assert_eq!(
            report["probes"][0]["receipt"],
            receipt_path.to_str().unwrap()
        );
        assert_eq!(report["probes"][0]["pass"], false);
    } else {
        assert_eq!(report["native_receipt"], receipt_path.to_str().unwrap());
        assert_eq!(report["chapters_matched"], 0);
    }
    assert_eq!(report["identity_stable"], false);
    assert_eq!(report["one_host"], false);
    assert_eq!(report["one_pack"], false);
    assert!(read_json(&out.join(tape).join("receipt.json"))["identity_after"].is_null());
}

#[test]
fn sigterm_while_printing_a_passing_route_withdraws_its_identity_claims() {
    use crate::replay::{process::full_pipe, readiness::wait_for_file_ready};

    let h = BevyRouteHarness::new("route-bevy-blocked-output");
    let (host, started) = h.write_host("ok", &Default::default());
    let out = h.fixture.checkout.dir.join("run-output");
    let summary = out.join("summary.json");
    let (reader, writer) = full_pipe();
    let mut child = ChildCleanupGuard::new(
        launch(&h, &out, &host)
            .stdout(Stdio::from(writer))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    assert!(wait_for_file_ready(&started, LAUNCH_TIMEOUT));
    assert!(wait_for_file_ready(&summary, LAUNCH_TIMEOUT));
    let before = read_json(&summary);
    for flag in ["pass", "identity_stable", "one_host", "one_pack"] {
        assert_eq!(before[flag], true, "{before}");
    }
    send_signal(child.child_mut().id(), Signal::TERM);
    let output = wait_child_output(child.take());
    drop(reader);
    assert_eq!(output.status.code(), Some(143), "{output:?}");
    let after = read_json(&summary);
    for flag in ["pass", "identity_stable", "one_host", "one_pack"] {
        assert_eq!(after[flag], false, "{after}");
    }
    assert!(after["interrupted"].as_str().unwrap().contains("SIGTERM"));
    assert_lock_released(&h.fixture.lock_file);
}
