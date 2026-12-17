//! Refuse unsupported evidence before a slot is occupied. A running CPU host
//! must stop and publish an interrupted summary before releasing its slot.
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::bevy::BevyRouteHarness;
use crate::replay::godot::sh_single_quote;
use crate::replay::process::ChildCleanupGuard;
use crate::signal_helpers::{
    assert_dead_soon, assert_lock_released, is_lock_held, send_signal, wait_child_output,
    wait_child_output_for,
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
            "colliding-captures",
            r#"[{"label":"A","frame":1,"capture":true},{"label":"a","frame":2,"capture":true}]"#,
        ),
        (
            "unsafe-capture",
            r#"[{"label":"dir/shot","frame":1,"capture":true}]"#,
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

// inotify makes the stop deterministic without sleeping or guessing how
// long this machine will take to reach a particular evidence scan.
fn watch_open(path: &Path) -> impl Fn(i64) -> bool {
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

fn interrupt_scan(mut guard: ChildCleanupGuard) {
    let signaled = Instant::now();
    send_signal(guard.child_mut().id(), Signal::TERM);
    let output = wait_child_output_for(guard.take(), Duration::from_secs(10));
    assert!(
        signaled.elapsed() < Duration::from_secs(3),
        "evidence scan ignored SIGTERM: {output:?}"
    );
    assert_eq!(output.status.code(), Some(143), "{output:?}");
}

fn assert_interrupted_replay(probes: bool, during_scan: bool) {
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
    let host_opened = watch_open(&host);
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

#[test]
fn continue_probes_sigterm_during_postflight_source_check_retires_partial_summary() {
    let h = BevyRouteHarness::new("route-bevy-continue-source-hash");
    let f = &h.fixture;
    let dir = &f.checkout.dir;
    let ready = ReadyFifo::create(dir.join("sparse-save-host-ready"));
    let release = ReadyFifo::create(dir.join("sparse-save-host-release"));
    let (fake_host, _) = h.write_host("continue-source-hash", &Default::default());
    let host = dir.join("wait-before-fake-host");
    write_executable(
        &host,
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$$\" > {ready}\n\
             IFS= read -r _ < {release} || true\n\
             exec {fake_host} \"$@\"\n",
            ready = sh_single_quote(ready.path().to_str().unwrap()),
            release = sh_single_quote(release.path().to_str().unwrap()),
            fake_host = sh_single_quote(fake_host.to_str().unwrap()),
        ),
    );
    let out = dir.join("continue-source-hash-output");
    let child = launch(&h, &out, &host)
        .args(["--continue-probes", "--campaign-bin"])
        .arg(&f.campaign_bin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut guard = ChildCleanupGuard::new(child);
    let host_pid = ready
        .wait_line_or_child_exit(guard.child_mut(), LAUNCH_TIMEOUT)
        .expect("ready sparse-save probe host")
        .parse::<u32>()
        .unwrap();
    assert!(is_lock_held(&f.lock_file));

    // Replace a later chapter's save while probe 0's host is still running.
    let save = f.run_dir.join("01-holt/slot_1.sram");
    let sparse = dir.join("sparse-holt-save");
    fs::File::create_new(&sparse)
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    fs::rename(&sparse, &save).unwrap();
    let opened = watch_open(&save);
    // Let the fake host exit normally; the verifier then scans the run's
    // source saves and must observe cancellation as it opens the sparse one.
    release.write_line("go");
    assert!(
        opened(10),
        "verifier never opened the replaced chapter save"
    );
    interrupt_scan(guard);
    assert_dead_soon(host_pid, "fake Bevy host");
    assert_lock_released(&f.lock_file);

    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["pass"], false, "{summary}");
    assert!(
        summary["interrupted"]
            .as_str()
            .is_some_and(|reason| reason.contains("SIGTERM")),
        "{summary}"
    );
    for claim in ["one_host", "one_pack", "identity_stable"] {
        assert_eq!(summary[claim], false, "{claim}: {summary}");
    }
    let probes = summary["probes"].as_array().unwrap();
    assert_eq!(probes.len(), 1, "expected partial probe summary: {summary}");
    assert_eq!(probes[0]["chapter"], "00-academy");
    for claim in ["pass", "source_unchanged"] {
        assert_eq!(probes[0][claim], false, "{claim}: {summary}");
    }
    assert!(!out.join("continue/01-holt").exists());
}

#[test]
fn sigterm_during_initial_identity_hash_never_claims_output_or_launches_host() {
    let h = BevyRouteHarness::new("route-bevy-initial-sparse-host");
    let f = &h.fixture;
    let dir = &f.checkout.dir;
    let out = dir.join("initial-hash-output");
    let launched = dir.join("sparse-host-launched");
    let host = dir.join("sparse-host");
    write_executable(
        &host,
        &format!(
            "#!/bin/sh\nprintf 'ran\\n' > {}\nexit 0\n",
            sh_single_quote(launched.to_str().unwrap())
        ),
    );
    fs::OpenOptions::new()
        .write(true)
        .open(&host)
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    let opened = watch_open(&host);
    let guard = ChildCleanupGuard::new(
        launch(&h, &out, &host)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    assert!(opened(10), "verifier never started hashing the sparse host");
    interrupt_scan(guard);
    assert!(!out.exists(), "cancelled identity scan claimed --out");
    assert!(
        !launched.exists(),
        "cancelled identity scan launched the host"
    );
    assert_lock_released(&f.lock_file);
}

#[test]
fn sigterm_during_the_git_diff_reaps_the_query_before_unlocking() {
    let h = BevyRouteHarness::new("route-bevy-stop-git");
    let f = &h.fixture;
    let dir = &f.checkout.dir;
    let bin = dir.join("git-wrapper");
    fs::create_dir(&bin).unwrap();
    let ready = ReadyFifo::create(dir.join("git-diff-ready"));
    let (host, launched) = h.write_host("before-diff", &Default::default());
    let out = dir.join("cancelled");
    let mut command = launch(&h, &out, &host);
    let original = command
        .get_envs()
        .find_map(|(key, value)| (key == "PATH").then_some(value).flatten())
        .expect("harness path");
    let path =
        std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(original)))
            .unwrap();
    write_executable(
        &bin.join("git"),
        &format!(
            r#"#!/bin/sh
set -eu
PATH=${{PATH#*:}}
export PATH
if [ "$1" = diff ]; then
    printf '%s\n' "$$" > {}
    exec sleep 120
fi
exec git "$@"
"#,
            sh_single_quote(ready.path().to_str().unwrap())
        ),
    );
    let mut guard = ChildCleanupGuard::new(
        command
            .env("PATH", path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let pid = ready
        .wait_line_or_child_exit(guard.child_mut(), LAUNCH_TIMEOUT)
        .expect("git diff reached")
        .parse::<u32>()
        .unwrap();
    assert!(is_lock_held(&f.lock_file));
    interrupt_scan(guard);
    assert_dead_soon(pid, "git diff");
    assert!(!launched.exists());
    assert!(!out.exists());
    assert_lock_released(&f.lock_file);
}
