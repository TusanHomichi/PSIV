//! Worker overlap, shared-env capture metadata, compare CLI, Xvfb orphan
//! negative controls, and real concurrent Xvfb display tests (`#887`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use psiv_native_verify::certification::{
    CaptureTask, CertifyAction, CertifyFlags, CompareBackend, DisplayLease, DisplayMode,
    DisplayProvider, ExecutionError, GroupLaunchOutput, OracleOption, ProgressMode, Region,
    build_xvfb_config_with_trampoline, compare_capture, group_tasks, parse_certify_args,
    run_capture_groups_with, validate_display_name,
};
#[cfg(target_os = "linux")]
use psiv_native_verify::certification::{XvfbConfig, acquire_displays, spawn_xvfb};
use psiv_native_verify::godot::find_on_path;

use crate::{BIN, env_of, solid_retail_png, write_executable};
#[cfg(target_os = "linux")]
use crate::{kill_quietly, process_alive, wait_until_exited};

const XVFB_OWNER_MODE_ENV: &str = "PSIV_TEST_XVFB_OWNER_MODE";
const XVFB_OWNER_SCRIPT_ENV: &str = "PSIV_TEST_XVFB_OWNER_SCRIPT";
const XVFB_OWNER_LOG_ENV: &str = "PSIV_TEST_XVFB_OWNER_LOG";

struct RecordingDisplayProvider {
    opened_logs: Vec<PathBuf>,
}

impl RecordingDisplayProvider {
    fn new() -> Self {
        Self {
            opened_logs: Vec::new(),
        }
    }
}

impl DisplayProvider for RecordingDisplayProvider {
    fn acquire(
        &mut self,
        worker_index: usize,
        log_path: &Path,
    ) -> Result<DisplayLease, ExecutionError> {
        self.opened_logs.push(log_path.to_path_buf());
        DisplayLease::configured(format!(":{worker_index}"))
    }
}

struct TimedRendezvous {
    parties: usize,
    timeout: Duration,
    state: Mutex<(usize, bool)>,
    cv: Condvar,
}

impl TimedRendezvous {
    fn new(parties: usize, timeout: Duration) -> Self {
        Self {
            parties,
            timeout,
            state: Mutex::new((0, false)),
            cv: Condvar::new(),
        }
    }

    fn wait(&self) -> Result<(), &'static str> {
        let mut guard = self.state.lock().unwrap();
        if guard.1 {
            return Err("broken rendezvous");
        }
        guard.0 += 1;
        if guard.0 >= self.parties {
            self.cv.notify_all();
            return Ok(());
        }
        let deadline = Instant::now() + self.timeout;
        while guard.0 < self.parties && !guard.1 {
            let now = Instant::now();
            if now >= deadline {
                guard.1 = true;
                self.cv.notify_all();
                return Err("rendezvous timed out");
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, deadline.saturating_duration_since(now))
                .unwrap();
            guard = next;
        }
        if guard.0 >= self.parties {
            Ok(())
        } else {
            Err("broken rendezvous")
        }
    }
}

#[test]
fn default_cli_args_build_by_default_and_whole_frame_compare_passes_no_region() {
    // BuildByDefaultTest::test_default_builds
    let CertifyAction::Run(defaults) = parse_certify_args(&[]).expect("empty args parse") else {
        panic!("expected Run for empty args");
    };
    assert!(!defaults.no_build);
    assert_eq!(defaults.jobs, None);
    assert!(defaults.only.is_empty());
    assert_eq!(defaults.progress, ProgressMode::Plain);
    assert_eq!(defaults.oracle, OracleOption::Auto);

    // CompareTest::test_a_whole_frame_pair_passes_no_region & test_a_region_is_passed_to_the_rust_comparison
    let scratch = psiv_testkit::scratch_dir("certify-compare-whole-frame");
    let argv_file = scratch.join("compare-argv.txt");
    let fake_cmp = scratch.join("bin/fake-compare");
    write_executable(
        &fake_cmp,
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > '{}'\necho 'godot=1x1 rmse=0.000000'\n",
            argv_file.display()
        ),
    );
    let shot = scratch.join("shot.png");
    let frame = scratch.join("frame.png");
    // Same pixels but distinct encodings, so returning the oracle digest
    // instead of the capture digest still fails this test.
    let rgb = [16, 48, 96];
    let shot_bytes = solid_retail_png(rgb);
    let frame_bytes =
        psiv_pack::png::encode_indexed(320, 224, &vec![0; 320 * 224], &[rgb], &[]).unwrap();
    fs::write(&shot, &shot_bytes).unwrap();
    fs::write(&frame, &frame_bytes).unwrap();

    let pin = psiv_native_verify::sha256(&frame_bytes);
    let whole = compare_capture(
        &CompareBackend::Command(fake_cmp.clone()),
        &shot,
        &frame,
        &pin,
        None,
    )
    .unwrap();
    assert_eq!(
        whole.capture_sha256,
        psiv_native_verify::sha256(&shot_bytes)
    );
    assert_ne!(whole.capture_sha256, pin);
    assert_eq!(whole.rmse.as_deref(), Some("0.000000"));
    let whole_argv: Vec<String> = fs::read_to_string(&argv_file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        whole_argv,
        vec![
            shot.to_string_lossy().into_owned(),
            frame.to_string_lossy().into_owned(),
        ]
    );

    let crop = compare_capture(
        &CompareBackend::Command(fake_cmp),
        &shot,
        &frame,
        &pin,
        Some(Region::new(144, 104, 112, 96)),
    )
    .unwrap();
    assert_eq!(crop.capture_sha256, whole.capture_sha256);
    assert_eq!(crop.rmse.as_deref(), Some("0.000000"));
    let crop_argv: Vec<String> = fs::read_to_string(&argv_file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        crop_argv,
        vec![
            "--region".to_owned(),
            "144,104,112,96".to_owned(),
            shot.to_string_lossy().into_owned(),
            frame.to_string_lossy().into_owned(),
        ]
    );
}

#[test]
fn shared_env_run_captures_shares_launch_metadata_and_distinct_shots() {
    // RunCapturesTest::test_identical_environments_share_one_launch
    type RecordedLaunch = (String, BTreeMap<String, String>, Vec<(String, u64)>);

    let dir = psiv_testkit::scratch_dir("certify-shared-env-run-captures");
    let scene = env_of(&[("PSIV_DEBUG_EVENT", "0x7D")]);
    let tasks = vec![
        CaptureTask {
            name: "page".into(),
            env: scene.clone(),
            tick: 511,
        },
        CaptureTask {
            name: "window".into(),
            env: scene.clone(),
            tick: 514,
        },
        CaptureTask {
            name: "portrait".into(),
            env: scene.clone(),
            tick: 514,
        },
        CaptureTask {
            name: "covered".into(),
            env: scene.clone(),
            tick: 526,
        },
        CaptureTask {
            name: "camp".into(),
            env: env_of(&[("PSIV_DEBUG_CAMP", "1")]),
            tick: 60,
        },
    ];
    let groups = group_tasks(&tasks).unwrap();
    let projects = vec![
        dir.join("godot-0"),
        dir.join("godot-1"),
        dir.join("godot-2"),
    ];
    let launches: Mutex<Vec<RecordedLaunch>> = Mutex::new(Vec::new());
    let mut displays = RecordingDisplayProvider::new();

    let result = run_capture_groups_with(
        &groups,
        3,
        &projects,
        &dir,
        &mut displays,
        None,
        |group, _, _| {
            launches.lock().unwrap().push((
                group.name.clone(),
                group.env.clone(),
                group
                    .items
                    .iter()
                    .map(|item| (item.pair.clone(), item.tick))
                    .collect(),
            ));
            let shots = group
                .items
                .iter()
                .map(|item| (item.pair.clone(), dir.join(format!("{}.png", item.pair))))
                .collect();
            Ok(GroupLaunchOutput {
                group: group.name.clone(),
                shots,
                godot_exit: 0,
                timed_out: false,
                seconds: 1.2,
                run_log: dir.join(format!("{}-run.log", group.name)),
                godot_log: dir.join(format!("{}-godot.log", group.name)),
            })
        },
    )
    .expect("shared-env run_capture_groups_with");

    let mut recorded = launches.into_inner().unwrap();
    recorded.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        recorded,
        vec![
            (
                "camp".to_owned(),
                env_of(&[("PSIV_DEBUG_CAMP", "1")]),
                vec![("camp".to_owned(), 60)],
            ),
            (
                "page".to_owned(),
                scene,
                vec![
                    ("page".to_owned(), 511),
                    ("window".to_owned(), 514),
                    ("portrait".to_owned(), 514),
                    ("covered".to_owned(), 526),
                ],
            ),
        ]
    );
    assert_eq!(displays.opened_logs.len(), 2);
    assert_eq!(result.workers, 2);

    let shared_names = ["page", "window", "portrait", "covered"];
    let first = &result.captures["page"];
    let mut shot_paths = BTreeSet::new();
    for name in shared_names {
        let cap = &result.captures[name];
        assert_eq!(cap.godot_exit, 0);
        assert_eq!(cap.seconds, first.seconds);
        assert_eq!(cap.group, "page");
        assert_eq!(cap.run_log, dir.join("page-run.log"));
        assert_eq!(cap.godot_log, dir.join("page-godot.log"));
        shot_paths.insert(cap.shot.clone());
    }
    assert_eq!(shot_paths.len(), 4);
    assert_eq!(result.captures["camp"].group, "camp");
}

#[test]
fn negative_control_one_worker_never_overlaps_and_first_failure_cancels_all() {
    // RunCapturesTest::test_negative_control_one_worker_never_overlaps
    // + test_a_failing_capture_cancels_the_queued_ones (first launch fails -> empty captures)
    let dir = psiv_testkit::scratch_dir("certify-one-worker-negative");
    let tasks: Vec<CaptureTask> = [60, 4550, 200, 480, 3550, 160]
        .into_iter()
        .map(|tick| CaptureTask {
            name: format!("pair-{tick}"),
            env: env_of(&[("T", &tick.to_string())]),
            tick,
        })
        .collect();
    let groups = group_tasks(&tasks).unwrap();
    let projects = vec![dir.join("godot-0"), dir.join("godot-1")];

    let active = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let mut serial_displays = RecordingDisplayProvider::new();
    let serial = run_capture_groups_with(
        &groups,
        1,
        &projects,
        &dir,
        &mut serial_displays,
        None,
        |group, _, _| {
            let now = active.fetch_add(1, Ordering::AcqRel) + 1;
            peak.fetch_max(now, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(5));
            active.fetch_sub(1, Ordering::AcqRel);
            let shots = group
                .items
                .iter()
                .map(|item| (item.pair.clone(), dir.join(format!("{}.png", item.pair))))
                .collect();
            Ok(GroupLaunchOutput {
                group: group.name.clone(),
                shots,
                godot_exit: 0,
                timed_out: false,
                seconds: 0.0,
                run_log: dir.join("run.log"),
                godot_log: dir.join("godot.log"),
            })
        },
    )
    .unwrap();
    assert_eq!(serial.workers, 1);
    assert_eq!(peak.load(Ordering::Acquire), 1);

    // Negative control: 1 worker cannot satisfy a 2-party rendezvous; first failure cancels rest.
    let solo_rendezvous = TimedRendezvous::new(2, Duration::from_millis(250));
    let started_one = Mutex::new(Vec::new());
    let mut one_displays = RecordingDisplayProvider::new();
    let failed = run_capture_groups_with(
        &groups[..2],
        1,
        &projects,
        &dir,
        &mut one_displays,
        None,
        |group, _, _| {
            started_one.lock().unwrap().push(group.name.clone());
            solo_rendezvous
                .wait()
                .map_err(|msg| ExecutionError::Launch {
                    group: group.name.clone(),
                    message: msg.to_owned(),
                })?;
            unreachable!("1 worker cannot reach 2-party rendezvous")
        },
    )
    .unwrap();
    assert_eq!(started_one.into_inner().unwrap(), vec!["pair-4550"]);
    assert!(failed.captures.is_empty());
    assert!(
        failed
            .interrupted
            .as_deref()
            .is_some_and(|msg| msg.contains("rendezvous timed out")),
        "{:?}",
        failed.interrupted
    );

    // Positive control: 2 workers satisfy the exact same 2-party rendezvous.
    let pair_rendezvous = TimedRendezvous::new(2, Duration::from_secs(5));
    let mut two_displays = RecordingDisplayProvider::new();
    let overlapped = run_capture_groups_with(
        &groups[..2],
        2,
        &projects,
        &dir,
        &mut two_displays,
        None,
        |group, _, _| {
            pair_rendezvous
                .wait()
                .map_err(|msg| ExecutionError::Launch {
                    group: group.name.clone(),
                    message: msg.to_owned(),
                })?;
            let shots = group
                .items
                .iter()
                .map(|item| (item.pair.clone(), dir.join(format!("{}.png", item.pair))))
                .collect();
            Ok(GroupLaunchOutput {
                group: group.name.clone(),
                shots,
                godot_exit: 0,
                timed_out: false,
                seconds: 0.0,
                run_log: dir.join("run.log"),
                godot_log: dir.join("godot.log"),
            })
        },
    )
    .unwrap();
    assert!(overlapped.interrupted.is_none());
    assert_eq!(overlapped.captures.len(), 2);
}

/// Self-invoked helper for `killed_xvfb_owner_terminates_armed_server_and_orphans_unarmed_control`.
#[cfg(target_os = "linux")]
#[test]
fn xvfb_owner_child_helper() {
    let Ok(mode) = std::env::var(XVFB_OWNER_MODE_ENV) else {
        return;
    };
    let script = PathBuf::from(std::env::var_os(XVFB_OWNER_SCRIPT_ENV).expect("script env"));
    let log = PathBuf::from(std::env::var_os(XVFB_OWNER_LOG_ENV).expect("log env"));
    let flags = CertifyFlags::bundled().expect("bundled flags");
    let cfg = match mode.as_str() {
        "armed" => build_xvfb_config_with_trampoline(&flags, &script, Path::new(BIN))
            .with_start_timeout(Duration::from_secs(5))
            .with_terminate_timeout(Duration::from_secs(2)),
        "unarmed" => XvfbConfig::from_flags(&flags)
            .with_program(&script)
            .with_start_timeout(Duration::from_secs(5))
            .with_terminate_timeout(Duration::from_secs(2)),
        other => panic!("unexpected owner mode {other:?}"),
    };
    let lease = spawn_xvfb(&cfg, &log).expect("spawn fake Xvfb");
    println!("ready {}", lease.display());
    std::thread::sleep(Duration::from_secs(120));
    drop(lease);
}

#[cfg(target_os = "linux")]
#[test]
fn killed_xvfb_owner_terminates_armed_server_and_orphans_unarmed_control() {
    // XvfbOrphanTest::test_a_killed_certify_takes_its_x_server_with_it
    // + test_negative_control_without_the_death_signal_the_server_is_orphaned
    let exe = std::env::current_exe().expect("test binary path");

    let run_owner = |mode: &str| -> u32 {
        let dir = psiv_testkit::scratch_dir(&format!("certify-xvfb-orphan-{mode}"));
        let pid_file = dir.join("xvfb.pid");
        let fake_xvfb = dir.join("fake-xvfb.sh");
        write_executable(
            &fake_xvfb,
            &format!(
                "#!/bin/sh\n\
                 set -eu\n\
                 fd=''\n\
                 while [ \"$#\" -gt 0 ]; do\n\
                   if [ \"$1\" = '-displayfd' ]; then fd=\"$2\"; shift 2; else shift; fi\n\
                 done\n\
                 printf '%s' \"$$\" > '{pid}.tmp'\n\
                 mv '{pid}.tmp' '{pid}'\n\
                 printf '77\\n' > \"/proc/self/fd/$fd\"\n\
                 exec sleep 120\n",
                pid = pid_file.display()
            ),
        );

        let mut owner = Command::new(&exe)
            .args([
                "--exact",
                "workers_and_xvfb::xvfb_owner_child_helper",
                "--nocapture",
            ])
            .env(XVFB_OWNER_MODE_ENV, mode)
            .env(XVFB_OWNER_SCRIPT_ENV, &fake_xvfb)
            .env(XVFB_OWNER_LOG_ENV, dir.join("xvfb.log"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn Xvfb owner helper");

        let stdout = owner.stdout.take().expect("owner stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            let read = reader.read_line(&mut line).expect("read owner stdout");
            assert!(read > 0, "owner exited before reporting ready ({mode})");
            if line.trim() == "ready :77" {
                break;
            }
        }
        drop(reader);

        let server_pid: u32 = fs::read_to_string(&pid_file)
            .expect("read fake Xvfb pid")
            .trim()
            .parse()
            .expect("parse fake Xvfb pid");
        assert!(process_alive(server_pid), "server {server_pid} not running");

        let _ = owner.kill();
        let _ = owner.wait();
        server_pid
    };

    // Armed: SIGKILLing the owner takes its Xvfb server down via PR_SET_PDEATHSIG.
    let armed_pid = run_owner("armed");
    let armed_exited = wait_until_exited(armed_pid, Duration::from_secs(5));
    if !armed_exited {
        kill_quietly(armed_pid);
    }
    assert!(
        armed_exited,
        "armed Xvfb server {armed_pid} outlived SIGKILLed owner"
    );

    // Negative control: without the death-signal trampoline, the server is orphaned.
    let unarmed_pid = run_owner("unarmed");
    std::thread::sleep(Duration::from_millis(400));
    let still_alive = process_alive(unarmed_pid);
    kill_quietly(unarmed_pid);
    let _ = wait_until_exited(unarmed_pid, Duration::from_secs(2));
    assert!(
        still_alive,
        "negative control: unarmed Xvfb server {unarmed_pid} should have been orphaned"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_concurrent_xvfb_servers_get_distinct_displays() {
    // XvfbDisplayTest::test_concurrent_servers_get_distinct_displays
    let path_var = std::env::var_os("PATH");
    if find_on_path("Xvfb", path_var.as_deref()).is_none() {
        eprintln!("skipping real_concurrent_xvfb_servers_get_distinct_displays: Xvfb not on PATH");
        return;
    }

    let dir = psiv_testkit::scratch_dir("certify-real-xvfb-distinct");
    let flags = CertifyFlags::bundled().expect("bundled flags");
    let leases = acquire_displays(&DisplayMode::xvfb(&flags), 2, &dir)
        .expect("spawn two concurrent real Xvfb servers");
    assert_eq!(leases.len(), 2);
    validate_display_name(leases[0].display()).expect("valid display 0");
    validate_display_name(leases[1].display()).expect("valid display 1");
    assert_ne!(leases[0].display(), leases[1].display());

    let pids: Vec<u32> = leases.iter().map(|lease| lease.pid().unwrap()).collect();
    assert_ne!(pids[0], pids[1]);
    assert!(process_alive(pids[0]));
    assert!(process_alive(pids[1]));
    drop(leases);

    for pid in pids {
        assert!(
            wait_until_exited(pid, Duration::from_secs(5)),
            "real Xvfb pid {pid} still alive after DisplayLease drop"
        );
    }
}
