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
    }
}
