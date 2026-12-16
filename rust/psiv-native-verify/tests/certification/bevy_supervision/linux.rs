//! Linux-only `PR_SET_PDEATHSIG`, real `psiv-gate` lock admission,
//! waiting-point cancellation, self-contained linked gate, and subreaper
//! descendant/detached-orphan reaping tests for `--backend bevy` (`#886`, `#887`).

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::replay::godot::sh_single_quote;
use psiv_gate::lock_reporting::RUNNER_WAIT_ENV;
use psiv_gate::supervise;
use psiv_native_verify::certification::{
    BEVY_HOST_ENV, BevyExecutionConfig, BevyLaunchRequest, CaptureTask, CertificationPlan,
    CertifyFlags, GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
    LaunchTimeout, capture_bevy_launch_group_supervised, execute_bevy_plan, group_tasks,
};
use psiv_native_verify::sha256;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags, open};
use rustix::process::Signal;

use super::{
    ADAPTER_JSON, bevy_certify_cmd, publish_bevy_receipt, read_json, setup_minimal_bevy_root,
    solid_retail_png, synth_pair, write_oracle_frame,
};
use crate::cargo_artifacts::copy_verifier;
use crate::cli::{BIN, write_executable};
use crate::env_of;
use crate::replay::process::{ChildCleanupGuard, PidFilesCleanupGuard, read_pid_file};
use crate::replay::readiness::{ReadyFifo, wait_for_file_ready, wait_for_wait_file};
use crate::replay::{LAUNCH_TIMEOUT, spawn_lock_holder};
use crate::signal_helpers::{
    assert_dead_soon, assert_lock_released, is_lock_held, orphan_spawn_snippet, send_signal,
    setup_real_gate_wrapper, wait_child_output,
};

const PDEATHSIG_MODE_ENV: &str = "PSIV_BEVY_SUP_TEST_PDEATHSIG_MODE";
const PDEATHSIG_HOST_ENV: &str = "PSIV_BEVY_SUP_TEST_PDEATHSIG_HOST";
const PDEATHSIG_PACK_ENV: &str = "PSIV_BEVY_SUP_TEST_PDEATHSIG_PACK";
const PDEATHSIG_RECEIPT_ENV: &str = "PSIV_BEVY_SUP_TEST_PDEATHSIG_RECEIPT";
const MULTI_HELPER_ENV: &str = "PSIV_BEVY_SUP_TEST_MULTI_HELPER";

// The host keeps the sole writer until it exits. Its parent is killed,
// so reaping may be delayed until the enclosing test gate shuts down.
// Waiting on the pipe also works on kernels without pidfd_open.
struct HostProcess {
    lifetime: OwnedFd,
    release: ReadyFifo,
}

impl HostProcess {
    fn exited_within(&self, duration: Duration) -> bool {
        let timeout = Timespec::try_from(duration).unwrap();
        let mut fds = [PollFd::new(&self.lifetime, PollFlags::empty())];
        poll(&mut fds, Some(&timeout)).expect("poll host exit");
        fds[0].revents().contains(PollFlags::HUP)
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        self.release.write_line("finish");
    }
}

pub(crate) fn run_bevy_pdeathsig_owner_helper_if_requested() {
    let Ok(mode) = std::env::var(PDEATHSIG_MODE_ENV) else {
        return;
    };
    let host = PathBuf::from(std::env::var_os(PDEATHSIG_HOST_ENV).expect("host"));
    let pack = PathBuf::from(std::env::var_os(PDEATHSIG_PACK_ENV).expect("pack"));
    let receipt = PathBuf::from(std::env::var_os(PDEATHSIG_RECEIPT_ENV).expect("receipt"));
    let groups = group_tasks(&[CaptureTask {
        name: "pdeath".into(),
        env: env_of(&[("PSIV_DEBUG_EVENT", "0x30")]),
        tick: 60,
    }])
    .unwrap();
    let trampoline = match mode.as_str() {
        "armed" => Some(Path::new(BIN)),
        "unarmed" => None,
        other => panic!("unexpected mode: {other:?}"),
    };
    let _ = capture_bevy_launch_group_supervised(
        &BevyLaunchRequest {
            group: &groups[0],
            bevy_host: &host,
            runtime_pack: &pack,
            receipt: &receipt,
            inherited_env: &env_of(&[("PATH", &std::env::var("PATH").unwrap_or_default())]),
            timeout: LaunchTimeout::Fixed(Duration::from_secs(120)),
        },
        trampoline,
        None,
    );
    std::process::exit(0);
}

pub(crate) fn run_bevy_multi_capture_helper_if_requested() {
    let Some(root_raw) = std::env::var_os(MULTI_HELPER_ENV) else {
        return;
    };
    supervise::install().expect("install supervision");
    let cancel = supervise::cancel_flag().expect("cancel flag");
    let root = PathBuf::from(root_raw);
    let pack = PathBuf::from(std::env::var_os("TEST_PACK").expect("TEST_PACK"));
    let receipt = PathBuf::from(std::env::var_os("TEST_RECEIPT").expect("TEST_RECEIPT"));
    let host = PathBuf::from(std::env::var_os("TEST_HOST").expect("TEST_HOST"));
    let expected_sha = std::env::var("TEST_EXPECTED_SHA").expect("TEST_EXPECTED_SHA");

    let (e1, e2, e3) = (
        [("PSIV_DEBUG_EVENT", "0x7D")],
        [("PSIV_DEBUG_EVENT", "0x30")],
        [("PSIV_DEBUG_EVENT", "0x40")],
    );
    let plan = CertificationPlan::from_pairs(
        vec![
            synth_pair(
                "pair-first",
                &e1,
                300,
                "expected/frame_1.png",
                &expected_sha,
            ),
            synth_pair(
                "pair-second",
                &e2,
                200,
                "expected/frame_2.png",
                &expected_sha,
            ),
            synth_pair(
                "pair-third",
                &e3,
                100,
                "expected/frame_3.png",
                &expected_sha,
            ),
        ],
        CertifyFlags::bundled().unwrap(),
    )
    .unwrap();
    let config = BevyExecutionConfig::new(&root, &receipt, &host, &pack, 1)
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_inherited_env(std::env::vars().collect())
        .with_pdeathsig_trampoline(Path::new(BIN))
        .with_cancel(cancel);

    let result = execute_bevy_plan(&plan, &config).expect("execute synthetic bevy plan");
    supervise::stop_descendants_within(Duration::from_secs(1));
    let stop_sig = supervise::stopped().ok().flatten();
    let all_passed = result.outcome.all_passed();
    let interrupted = match stop_sig {
        Some(sig) => Some(supervise::format_stop_reason(sig)),
        None => result.outcome.interrupted.clone(),
    };
    let _ = publish_bevy_receipt(&root, &receipt, host, pack, result, interrupted);
    let code = match stop_sig {
        Some(sig) => 128i32 + i32::from(sig),
        None if all_passed => 0,
        None => 1,
    };
    std::process::exit(code);
}

#[test]
fn bevy_pdeathsig_trampoline_terminates_armed_host_and_orphans_unarmed_control() {
    let exe = std::env::current_exe().expect("test exe");
    let run_owner = |mode: &str| -> HostProcess {
        let (scratch, _root, pack) = setup_minimal_bevy_root(&format!("bevy-pdeath-{mode}"));
        let ready_fifo = ReadyFifo::create(scratch.path().join("host-ready.fifo"));
        let host = HostProcess {
            lifetime: open(
                ready_fifo.path(),
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .unwrap(),
            release: ReadyFifo::create(scratch.path().join("host-release.fifo")),
        };
        let fake_host = scratch.path().join("bin/wait-bevy-host");
        write_executable(
            &fake_host,
            &format!(
                "#!/bin/sh\nset -eu\nexec 3>{} 4<{}\necho ready >&3\nIFS= read -r line <&4\n",
                sh_single_quote(ready_fifo.path().to_str().unwrap()),
                sh_single_quote(host.release.path().to_str().unwrap()),
            ),
        );
        let mut owner = ChildCleanupGuard::new(
            Command::new(&exe)
                .args(["--exact", "bevy_pdeathsig_owner_helper", "--nocapture"])
                .env(PDEATHSIG_MODE_ENV, mode)
                .env(PDEATHSIG_HOST_ENV, &fake_host)
                .env(PDEATHSIG_PACK_ENV, &pack)
                .env(PDEATHSIG_RECEIPT_ENV, scratch.path().join("receipt"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn owner"),
        );
        let ready = ready_fifo
            .wait_line_or_child_exit(owner.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{mode}: host never signaled ready: {err}"));
        assert_eq!(ready, "ready");
        drop(ready_fifo);
        assert!(!host.exited_within(Duration::ZERO));
        let mut raw_owner = owner.take();
        raw_owner.kill().expect("kill host parent");
        raw_owner.wait().expect("reap host parent");
        host
    };

    let armed = run_owner("armed");
    assert!(
        armed.exited_within(Duration::from_secs(3)),
        "armed host survived parent death"
    );
    let unarmed = run_owner("unarmed");
    assert!(
        !unarmed.exited_within(Duration::from_millis(150)),
        "unarmed negative control exited unexpectedly"
    );
    unarmed.release.write_line("finish");
    assert!(
        unarmed.exited_within(Duration::from_secs(3)),
        "unarmed control did not exit on release"
    );
}

#[test]
fn bevy_cli_real_psiv_gate_cancels_oracle_reaps_orphans_and_flushes_partial_receipt() {
    for (signal, sig_name, expected_code) in [
        (Signal::TERM, "SIGTERM", 143),
        (Signal::INT, "SIGINT", 130),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let (scratch, root, _pack) = setup_minimal_bevy_root(&format!("bevy-sig-{sig_name}"));
        let dir = fs::canonicalize(scratch.path()).unwrap();
        let lock_file = dir.join("heavy.lock");
        let receipt = dir.join(format!("receipt-{sig_name}"));
        let oracle_pid_file = dir.join("oracle.pid");
        let grand_pid_file = dir.join("oracle-grand.pid");
        let orphan_pid_file = dir.join("oracle-orphan.pid");
        let ready_fifo = ReadyFifo::create(dir.join("oracle-ready.fifo"));
        let mut pid_guard = PidFilesCleanupGuard::new(vec![
            oracle_pid_file.clone(),
            grand_pid_file.clone(),
            orphan_pid_file.clone(),
        ]);

        let real_gate = setup_real_gate_wrapper(&dir);
        let fake_host = dir.join("bin/dummy-bevy-host");
        write_executable(&fake_host, "#!/bin/sh\nexit 0\n");
        let fake_oracle = dir.join("bin/blocking-oracle");
        let spawn_orphan = orphan_spawn_snippet(&orphan_pid_file, true);
        write_executable(
            &fake_oracle,
            &format!(
                "#!/bin/sh\nset -eu\nsleep 120 &\nprintf '%s\\n' \"$!\" > '{g}.tmp'; mv '{g}.tmp' '{g}'\n{spawn_orphan}\nprintf '%s\\n' \"$$\" > '{p}.tmp'; mv '{p}.tmp' '{p}'\nprintf '%s\\n' \"$$\" > '{fifo}'\nwhile true; do sleep 1; done\n",
                g = grand_pid_file.display(),
                p = oracle_pid_file.display(),
                fifo = ready_fifo.path().display(),
            ),
        );

        let mut child = ChildCleanupGuard::new(
            bevy_certify_cmd(
                &root,
                &receipt,
                &[
                    "--bevy-host",
                    fake_host.to_str().unwrap(),
                    "--jobs",
                    "1",
                    "--only",
                    "meeting-rika",
                    "battle-status",
                    "--gate-bin",
                    real_gate.to_str().unwrap(),
                    "--oracle-host",
                    fake_oracle.to_str().unwrap(),
                ],
            )
            .env("PSIV_HEAVY_LOCK", &lock_file)
            .env_remove(GATE_BINARY_ENV)
            .env_remove(HEAVY_LOCK_HELD_ENV)
            .env_remove(HEAVY_LOCK_CLASS_ENV)
            .env_remove(HEAVY_LOCK_SLOTS_ENV)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn certify --backend bevy"),
        );

        let oracle_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{sig_name}: fake oracle never signaled ready: {err}"))
            .parse()
            .expect("parse oracle pid");
        let grand_pid = read_pid_file(&grand_pid_file);
        assert!(
            wait_for_file_ready(&orphan_pid_file, LAUNCH_TIMEOUT),
            "{sig_name}: orphan pid file never appeared"
        );
        let orphan_pid = read_pid_file(&orphan_pid_file);
        assert!(
            is_lock_held(&lock_file),
            "{sig_name}: real lock must be held"
        );

        send_signal(child.child_mut().id(), signal);
        let output = wait_child_output(child.take());
        assert_eq!(output.status.code(), Some(expected_code), "{sig_name}");
        assert_dead_soon(oracle_pid, "fake oracle host");
        assert_dead_soon(grand_pid, "fake oracle grandchild");
        assert_dead_soon(orphan_pid, "fake oracle detached orphan");
        pid_guard.disarm();
        assert_lock_released(&lock_file);

        let json = read_json(&receipt.join("certify.json"));
        assert_eq!(json["backend"], "bevy");
        assert!(json.get("run_root").is_none());
        assert_eq!(json["interrupted"], format!("interrupted by {sig_name}"));
        let pairs = json["pairs"].as_array().unwrap();
        assert_eq!(pairs.len(), 2);
        for pair in pairs {
            assert_eq!(pair["pass"], false);
            assert_eq!(pair["error"], "interrupted before its capture finished");
        }
    }
}

#[test]
fn bevy_multi_group_real_psiv_gate_cancel_preserves_first_pair_and_reaps_stubborn_orphans() {
    let state_300 = crate::bevy::game_state(300);
    let exe = std::env::current_exe().expect("test exe");
    let (png_bytes, rgb_sha) = solid_retail_png([40, 120, 200]);
    let expected_sha = sha256(&png_bytes);

    for (label, stubborn) in [("cooperative", false), ("stubborn", true)] {
        let (scratch, root, pack) = setup_minimal_bevy_root(&format!("bevy-multi-{label}"));
        let dir = fs::canonicalize(scratch.path()).unwrap();
        for n in 1..=3 {
            write_oracle_frame(&root, &format!("expected/frame_{n}.png"), &png_bytes);
        }
        let fixture = dir.join("pair-first.png");
        fs::write(&fixture, &png_bytes).unwrap();
        let receipt = dir.join("receipt");
        let lock_file = dir.join("heavy.lock");
        let first_done = dir.join("first-done");
        let second_pid_file = dir.join("second-bevy.pid");
        let second_grand_file = dir.join("second-grand.pid");
        let second_orphan_file = dir.join("second-orphan.pid");
        let ready_fifo = ReadyFifo::create(dir.join("second-ready.fifo"));
        let mut pid_guard = PidFilesCleanupGuard::new(vec![
            second_pid_file.clone(),
            second_grand_file.clone(),
            second_orphan_file.clone(),
        ]);
        let trap = if stubborn {
            "trap '' TERM INT HUP"
        } else {
            "trap 'exit 0' TERM INT HUP"
        };
        let grand = if stubborn {
            "(trap '' TERM INT HUP; sleep 120) &"
        } else {
            "sleep 120 &"
        };
        let orphan = orphan_spawn_snippet(&second_orphan_file, stubborn);
        let fake_host = dir.join("bin/fake-bevy-multi");
        write_executable(
            &fake_host,
            &format!(
                "#!/bin/sh\nset -eu\nreceipt_out=\"$2\"; dir=\"$(dirname \"$receipt_out\")\"\n\
                 if [ \"${{PSIV_DEBUG_EVENT:-}}\" = '0x7D' ]; then\n\
                   cp '{src}' \"$dir/pair-first-t300.png\"\n\
                   printf '%s\\n' '{state_300}' > \"$dir/pair-first-state.json\"\n\
                   printf '{{\"backend\":\"bevy\",\"path\":\"live_planes\",\"adapter\":{ADAPTER_JSON},\"captures\":[{{\"tick\":300,\"shot\":\"%s\",\"state\":\"%s\",\"rgb_sha256\":\"{rgb_sha}\"}}],\"readbacks\":1}}\\n' \\\n\
                     \"$dir/pair-first-t300.png\" \"$dir/pair-first-state.json\" > \"$receipt_out\"\n\
                   printf 'done\\n' > '{done}.tmp'; mv '{done}.tmp' '{done}'; exit 0\n\
                 fi\n{trap}\n{grand}\nprintf '%s\\n' \"$!\" > '{g}.tmp'; mv '{g}.tmp' '{g}'\n{orphan}\n\
                 printf '%s\\n' \"$$\" > '{p}.tmp'; mv '{p}.tmp' '{p}'\nprintf '%s\\n' \"$$\" > '{fifo}'\nwhile true; do sleep 1; done\n",
                src = fixture.display(),
                done = first_done.display(),
                g = second_grand_file.display(),
                p = second_pid_file.display(),
                fifo = ready_fifo.path().display(),
            ),
        );

        let real_gate = setup_real_gate_wrapper(&dir);
        // A concurrent fork can still hold a copy of the script writer until
        // exec. Keep one open here so both cancellation cases exercise that race.
        let writer = fs::OpenOptions::new().write(true).open(&real_gate).unwrap();
        let mut child = ChildCleanupGuard::new(
            crate::signal_helpers::gate_wrapper_command(&real_gate)
                .args([
                    "lock",
                    "run",
                    "--class",
                    "godot",
                    "--slots",
                    "1",
                    "--",
                    exe.to_str().unwrap(),
                    "--exact",
                    "bevy_multi_capture_helper",
                    "--nocapture",
                ])
                .env("PSIV_HEAVY_LOCK", &lock_file)
                .env(MULTI_HELPER_ENV, &root)
                .env("TEST_PACK", &pack)
                .env("TEST_RECEIPT", &receipt)
                .env("TEST_HOST", &fake_host)
                .env("TEST_EXPECTED_SHA", &expected_sha)
                .env_remove(HEAVY_LOCK_HELD_ENV)
                .env_remove(HEAVY_LOCK_CLASS_ENV)
                .env_remove(HEAVY_LOCK_SLOTS_ENV)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn gate-wrapped bevy capture helper"),
        );
        drop(writer);

        let bevy_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{label}: second Bevy host never signaled ready: {err}"))
            .parse()
            .expect("parse second bevy pid");
        assert!(
            first_done.is_file(),
            "{label}: first group must finish before second starts"
        );
        let grand_pid = read_pid_file(&second_grand_file);
        assert!(
            wait_for_file_ready(&second_orphan_file, LAUNCH_TIMEOUT),
            "{label}: orphan pid file never appeared"
        );
        let orphan_pid = read_pid_file(&second_orphan_file);
        assert!(is_lock_held(&lock_file), "{label}: heavy lock must be held");

        send_signal(child.child_mut().id(), Signal::TERM);
        let output = wait_child_output(child.take());
        assert_eq!(output.status.code(), Some(143), "{label}");
        assert_dead_soon(bevy_pid, "fake Bevy host");
        assert_dead_soon(grand_pid, "fake Bevy grandchild");
        assert_dead_soon(orphan_pid, "fake Bevy detached orphan");
        pid_guard.disarm();
        assert_lock_released(&lock_file);
        assert!(!receipt.join("pair-third-run.log").exists());

        let json = read_json(&receipt.join("certify.json"));
        assert_eq!(json["backend"], "bevy");
        assert!(json.get("run_root").is_none());
        assert_eq!(json["interrupted"], "interrupted by SIGTERM");
        assert_eq!(json["bevy"]["groups"]["pair-first"]["readbacks"], 1);
        let pairs = json["pairs"].as_array().unwrap();
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0]["pair"], "pair-first");
        assert_eq!(pairs[0]["pass"], true);
        assert_eq!(pairs[0]["rmse"], "0.000000");
        assert_eq!(pairs[0]["capture_sha256"], expected_sha);
        assert_eq!(pairs[0]["rgb_sha256"], rgb_sha);
        assert!(
            pairs[0]["compare"]
                .as_str()
                .is_some_and(|l| l.starts_with("bevy=320x224 "))
        );
        for idx in [1, 2] {
            assert_eq!(pairs[idx]["pass"], false, "{label} pair {idx}");
            assert_eq!(
                pairs[idx]["error"],
                "interrupted before its capture finished"
            );
        }
    }
}

#[test]
fn bevy_default_linked_gate_ignores_path_decoy_and_refuses_invalid_overrides() {
    let (scratch, root, _pack) = setup_minimal_bevy_root("bevy-linked-gate");
    let dir = fs::canonicalize(scratch.path()).unwrap();
    let root = fs::canonicalize(&root).unwrap();
    let lock_file = dir.join("linked-heavy.lock");

    let verifier = dir.join("isolated-bin/psiv-native-verify");
    copy_verifier(&verifier);
    assert!(!verifier.parent().unwrap().join("psiv-gate").exists());

    let decoy_log = dir.join("path-decoy.log");
    let poison_path_dir = dir.join("poison-path");
    write_executable(
        &poison_path_dir.join("psiv-gate"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 99\n",
            decoy_log.display()
        ),
    );
    let mut poisoned_path = poison_path_dir.as_os_str().to_os_string();
    if let Some(existing) = std::env::var_os("PATH")
        && !existing.is_empty()
    {
        poisoned_path.push(":");
        poisoned_path.push(existing);
    }

    let caller_cwd = dir.join("caller-cwd");
    fs::create_dir_all(&caller_cwd).unwrap();
    let rel_host = caller_cwd.join("rel-bin/fake-bevy-host");
    write_executable(&rel_host, "#!/bin/sh\nexit 0\n");

    let base_cmd = |receipt_name: &str| {
        let mut cmd = Command::new(&verifier);
        cmd.env_clear()
            .current_dir(&caller_cwd)
            .env("PATH", &poisoned_path)
            .env("PSIV_HEAVY_LOCK", &lock_file)
            .env("PSIV_NATIVE_VERIFY_BINARY", &verifier)
            .env(BEVY_HOST_ENV, "rel-bin/fake-bevy-host")
            .env(
                "UNRELATED_NON_UTF8_VALUE",
                OsString::from_vec(vec![b'x', 0xff, 0xfe]),
            )
            .env(
                OsString::from_vec(b"UNRELATED_NON_UTF8_KEY_\xff".to_vec()),
                "1",
            )
            .args([
                "certify",
                "--backend",
                "bevy",
                "--no-build",
                "--no-oracle-regen",
                "--only",
                "title",
                "--root",
                root.to_str().unwrap(),
                "--receipt-dir",
                receipt_name,
            ])
            .stdin(Stdio::null());
        cmd
    };

    for (label, as_flag, value) in [
        ("bad-flag", true, OsStr::new("missing-gate")),
        ("bad-env", false, OsStr::new("missing-gate")),
        ("empty-env", false, OsStr::new("")),
        ("non-utf8-gate", false, OsStr::from_bytes(b"\xff")),
    ] {
        let receipt_name = format!("refused-{label}");
        let mut cmd = base_cmd(&receipt_name);
        if as_flag {
            cmd.arg("--gate-bin").arg(value);
        } else {
            cmd.env(GATE_BINARY_ENV, value);
        }
        let out = cmd.output().expect("run invalid gate override");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{label}: {stderr}");
        assert!(stderr.contains("certify: refused,"), "{label}: {stderr}");
        if label == "non-utf8-gate" {
            assert!(
                stderr.contains(GATE_BINARY_ENV) && stderr.contains("non-UTF-8"),
                "{label}: {stderr}"
            );
        }
        assert!(!caller_cwd.join(&receipt_name).exists(), "{label}");
        assert!(!lock_file.exists(), "{label}");
    }

    let non_utf8_host = base_cmd("refused-non-utf8-host")
        .env(BEVY_HOST_ENV, OsStr::from_bytes(b"\xff"))
        .output()
        .expect("run non-UTF-8 PSIV_BEVY_HOST");
    let non_utf8_stderr = String::from_utf8_lossy(&non_utf8_host.stderr);
    assert_eq!(non_utf8_host.status.code(), Some(2), "{non_utf8_stderr}");
    assert!(
        non_utf8_stderr.contains(BEVY_HOST_ENV) && non_utf8_stderr.contains("non-UTF-8"),
        "{non_utf8_stderr}"
    );
    assert!(!caller_cwd.join("refused-non-utf8-host").exists());
    assert!(!lock_file.exists());

    let out = base_cmd("rel-receipt")
        .output()
        .expect("run isolated bevy certify with default linked gate");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr:\n{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(
        !decoy_log.exists(),
        "PATH psiv-gate decoy was unexpectedly invoked:\n{}",
        fs::read_to_string(&decoy_log).unwrap_or_default()
    );
    assert!(lock_file.exists(), "linked gate must use isolated lock");
    assert_lock_released(&lock_file);

    let receipt = read_json(&caller_cwd.join("rel-receipt/certify.json"));
    assert_eq!(receipt["backend"], "bevy");
    assert!(receipt.get("run_root").is_none());
    assert_eq!(
        fs::canonicalize(receipt["bevy"]["host"].as_str().unwrap()).unwrap(),
        fs::canonicalize(&rel_host).unwrap()
    );
    assert_eq!(receipt["pairs"][0]["pair"], "title");
    assert_eq!(receipt["pairs"][0]["pass"], false);
}

#[test]
fn bevy_cli_cancelled_at_heavy_lock_waiting_point_handles_sigint_sigterm_sighup() {
    for (signal, sig_name, expected_code) in [
        (Signal::INT, "SIGINT", 130),
        (Signal::TERM, "SIGTERM", 143),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let (scratch, root, _pack) = setup_minimal_bevy_root(&format!("bevy-sig-wait-{sig_name}"));
        let dir = fs::canonicalize(scratch.path()).unwrap();
        let lock_file = dir.join("heavy.lock");
        let real_gate = setup_real_gate_wrapper(&dir);
        let waits_dir = dir.join("waits");
        fs::create_dir_all(&waits_dir).unwrap();
        let holder_ready_fifo = ReadyFifo::create(dir.join("holder.ready.fifo"));
        let holder_release_fifo = ReadyFifo::create(dir.join("holder.release.fifo"));
        let host_started = dir.join("bevy-host-must-not-run");
        let guard_host = dir.join("bin/guard-bevy-host");
        write_executable(
            &guard_host,
            &format!(
                "#!/bin/sh\nprintf 'ran\\n' > '{}'\nexit 99\n",
                host_started.display()
            ),
        );

        let mut holder = spawn_lock_holder(
            &dir,
            &real_gate,
            &lock_file,
            &holder_ready_fifo,
            &holder_release_fifo,
        );
        let held = holder_ready_fifo
            .wait_line_or_child_exit(holder.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{sig_name}: exclusive holder never ready: {err}"));
        assert_eq!(held, "held");
        assert!(
            is_lock_held(&lock_file),
            "{sig_name}: exclusive holder must hold heavy lock"
        );

        let receipt = dir.join(format!("receipt-wait-{sig_name}"));
        let mut waiting = ChildCleanupGuard::new(
            bevy_certify_cmd(
                &root,
                &receipt,
                &[
                    "--bevy-host",
                    guard_host.to_str().unwrap(),
                    "--jobs",
                    "1",
                    "--no-oracle-regen",
                    "--only",
                    "title",
                    "--gate-bin",
                    real_gate.to_str().unwrap(),
                ],
            )
            .env("PSIV_HEAVY_LOCK", &lock_file)
            .env(RUNNER_WAIT_ENV, &waits_dir)
            .env_remove(GATE_BINARY_ENV)
            .env_remove(HEAVY_LOCK_HELD_ENV)
            .env_remove(HEAVY_LOCK_CLASS_ENV)
            .env_remove(HEAVY_LOCK_SLOTS_ENV)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn waiting certify --backend bevy"),
        );

        wait_for_wait_file(
            "certify-bevy",
            waiting.child_mut(),
            &waits_dir,
            LAUNCH_TIMEOUT,
        );
        assert!(
            !receipt.exists(),
            "{sig_name}: receipt dir must not be created while waiting for heavy lock"
        );

        send_signal(waiting.child_mut().id(), signal);
        let output = wait_child_output(waiting.take());
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "waiting-point sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !receipt.exists(),
            "{sig_name}: cancelled waiter must not create receipt dir"
        );
        assert!(
            !host_started.exists(),
            "{sig_name}: cancelled waiter must not launch Bevy host"
        );
        let remaining_waits: Vec<_> = fs::read_dir(&waits_dir)
            .expect("read waits dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_file())
            .collect();
        assert!(
            remaining_waits.is_empty(),
            "{sig_name}: cancelled waiter must clean PROJ_WAIT_DIR: {remaining_waits:?}"
        );
        assert!(
            is_lock_held(&lock_file),
            "{sig_name}: exclusive holder must remain undisturbed"
        );

        holder_release_fifo.write_line("go");
        let holder_out = wait_child_output(holder.take());
        assert!(
            holder_out.status.success(),
            "holder failed: stderr={}",
            String::from_utf8_lossy(&holder_out.stderr)
        );
        assert_lock_released(&lock_file);
    }
}

#[test]
fn bevy_internal_capture_refuses_forged_and_unheld_lock_markers() {
    let (scratch, root, _pack) = setup_minimal_bevy_root("bevy-forged-lock");
    let dir = fs::canonicalize(scratch.path()).unwrap();
    let lock_file = dir.join("heavy.lock");
    fs::write(&lock_file, b"").unwrap();
    let other = dir.join("other.lock");
    fs::write(&other, b"").unwrap();
    let real_gate = setup_real_gate_wrapper(&dir);
    let host_started = dir.join("bevy-host-must-not-run");
    let guard_host = dir.join("bin/guard-bevy-host");
    write_executable(
        &guard_host,
        &format!(
            "#!/bin/sh\nprintf 'ran\\n' > '{}'\nexit 99\n",
            host_started.display()
        ),
    );
    let path_env = std::env::var_os("PATH").unwrap_or_default();

    for (name, marker, class, slots, pass_gate_bin) in [
        ("wrong-path", &other, "godot", "1", false),
        ("wrong-class", &lock_file, "build", "1", false),
        ("wrong-class-extension", &lock_file, "extension", "1", false),
        ("zero-slots", &lock_file, "godot", "0", false),
        ("bare-marker", &lock_file, "godot", "1", false),
        ("bare-exclusive", &lock_file, "exclusive", "1", false),
        ("bare-marker-external-gate", &lock_file, "godot", "1", true),
    ] {
        let receipt = dir.join(format!("forged-{name}"));
        let mut cmd = bevy_certify_cmd(
            &root,
            &receipt,
            &[
                "--internal-held-capture",
                "--no-build",
                "--no-oracle-regen",
                "--only",
                "title",
                "--bevy-host",
                guard_host.to_str().unwrap(),
            ],
        );
        cmd.env_clear()
            .env("PATH", &path_env)
            .env("PSIV_HEAVY_LOCK", &lock_file)
            .env(HEAVY_LOCK_HELD_ENV, marker)
            .env(HEAVY_LOCK_CLASS_ENV, class)
            .env(HEAVY_LOCK_SLOTS_ENV, slots);
        if pass_gate_bin {
            cmd.arg("--gate-bin").arg(&real_gate);
        }
        let out = cmd.output().expect("run forged internal bevy capture");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(stderr.contains("certify: refused,"), "{name}: {stderr}");
        assert!(!receipt.exists(), "{name}: created receipt dir");
        assert!(!host_started.exists(), "{name}: launched Bevy host");
    }

    // Even a real held reservation of an incompatible class must be refused.
    let ext_holder = crate::replay::hold(&lock_file, "extension");
    let receipt = dir.join("forged-held-extension");
    let out = bevy_certify_cmd(
        &root,
        &receipt,
        &[
            "--internal-held-capture",
            "--no-build",
            "--no-oracle-regen",
            "--only",
            "title",
            "--bevy-host",
            guard_host.to_str().unwrap(),
        ],
    )
    .env_clear()
    .env("PATH", &path_env)
    .env("PSIV_HEAVY_LOCK", &lock_file)
    .env(HEAVY_LOCK_HELD_ENV, &lock_file)
    .env(HEAVY_LOCK_CLASS_ENV, "extension")
    .env(HEAVY_LOCK_SLOTS_ENV, "1")
    .output()
    .expect("run incompatible held-class internal bevy capture");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("certify: refused,"), "{stderr}");
    assert!(!receipt.exists());
    assert!(!host_started.exists());
    drop(ext_holder);
    assert_lock_released(&lock_file);
}

#[test]
fn the_final_evidence_check_runs_after_host_descendants_exit() {
    let (scratch, root, pack) = setup_minimal_bevy_root("bevy-descendant-evidence");
    let dir = scratch.path().canonicalize().unwrap();
    let (png, digest) = solid_retail_png([3, 5, 7]);
    let receipt = dir.join("receipt");
    let host = dir.join("host");
    for tick in [100, 200, 300] {
        let n = 4 - tick / 100;
        write_oracle_frame(&root, &format!("expected/frame_{n}.png"), &png);
        fs::write(
            dir.join(format!("{tick}.json")),
            crate::bevy::game_state(tick),
        )
        .unwrap();
    }
    write_executable(
        &host,
        &format!(
            r#"#!/bin/sh
set -eu
out=$2
dir=$(dirname "$out")
case "$PSIV_DEBUG_EVENT" in
  0x7D) n=first; t=300 ;;
  0x30) n=second; t=200 ;;
  0x40) n=third; t=100 ;;
  *) exit 44 ;;
esac
shot="$dir/pair-$n-t$t.png"
state="$dir/pair-$n-state.json"
cp '{root}/expected/frame_1.png' "$shot"
cp "{dir}/$t.json" "$state"
printf '{{"backend":"bevy","path":"live_planes","adapter":{ADAPTER_JSON},"captures":[{{"tick":%s,"shot":"%s","state":"%s","rgb_sha256":"{digest}"}}],"readbacks":1}}\n' "$t" "$shot" "$state" > "$out"
if [ "$n" = first ]; then
  mkfifo "$dir/ready" "$dir/wait"
  (
    trap 'rm "$shot"; exit 0' TERM
    exec 4<> "$dir/wait"
    echo ready > "$dir/ready"
    read -r line <&4
  ) &
  read -r ack < "$dir/ready"
fi
"#,
            root = root.display(),
            dir = dir.display()
        ),
    );
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "bevy_multi_capture_helper", "--nocapture"])
        .env(MULTI_HELPER_ENV, &root)
        .env("TEST_HOST", host)
        .env("TEST_RECEIPT", &receipt)
        .env("TEST_PACK", &pack)
        .env("TEST_EXPECTED_SHA", sha256(&png))
        .output()
        .unwrap();
    assert!(!receipt.join("pair-first-t300.png").exists());
    let json = read_json(&receipt.join("certify.json"));
    assert_eq!(output.status.code(), Some(1), "{output:?} {json}");
    assert_eq!(json["pairs"][0]["pass"], false);
    assert_eq!(json["pairs"][0]["rmse"], "0.000000");
    assert_eq!(json["pairs"][1]["pass"], true);
    assert_eq!(json["pairs"][2]["pass"], true);
}
