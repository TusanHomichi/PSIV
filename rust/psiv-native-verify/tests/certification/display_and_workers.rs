//! Hermetic tests for Xvfb/configured display lifecycle and multi-worker
//! capture scheduling (`#887`).
//!
//! Uses synthetic shell stand-ins and barriers rather than real Xvfb or Godot.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(target_os = "linux")]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use psiv_native_verify::certification::{
    CaptureTask, DisplayLease, DisplayMode, DisplayProvider, ExecutionError, GroupLaunchOutput,
    acquire_displays, group_tasks, run_capture_groups_with,
};
#[cfg(target_os = "linux")]
use psiv_native_verify::certification::{CertifyFlags, XvfbConfig, spawn_xvfb};

use crate::env_of;

#[cfg(target_os = "linux")]
fn write_executable_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create script parent dir");
    }
    fs::write(path, body).expect("write script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x script");
}

#[cfg(target_os = "linux")]
fn process_alive(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, after_comm)) = stat.rsplit_once(')') else {
        return false;
    };
    !matches!(after_comm.split_whitespace().next(), Some("Z" | "X"))
}

#[cfg(target_os = "linux")]
fn wait_until_exited(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    !process_alive(pid)
}

#[cfg(target_os = "linux")]
fn fake_xvfb_script(mode: &str, display_num: u32, pid_file: Option<&Path>) -> String {
    let pid_write = match pid_file {
        Some(path) => format!(
            "printf '%s' \"$$\" > '{}.tmp' && mv '{}.tmp' '{}'\n",
            path.display(),
            path.display(),
            path.display()
        ),
        None => String::new(),
    };
    format!(
        "#!/bin/sh\n\
         set -eu\n\
         fd=''\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = '-displayfd' ]; then\n\
             fd=\"$2\"\n\
             shift 2\n\
           else\n\
             shift\n\
           fi\n\
         done\n\
         {pid_write}\
         case '{mode}' in\n\
           normal)\n\
             trap 'exit 0' TERM INT\n\
             echo 'fake-xvfb-ready' >&2\n\
             printf '%s\\n' '{display_num}' > \"/proc/self/fd/$fd\"\n\
             while true; do sleep 1; done\n\
             ;;\n\
           ignore-term)\n\
             trap '' TERM\n\
             printf '%s\\n' '{display_num}' > \"/proc/self/fd/$fd\"\n\
             while true; do sleep 1; done\n\
             ;;\n\
           exit-early)\n\
             echo 'fake-xvfb-crashed' >&2\n\
             exit 17\n\
             ;;\n\
           hang)\n\
             trap 'exit 0' TERM INT\n\
             while true; do sleep 1; done\n\
             ;;\n\
           bad-display)\n\
             printf 'not-a-number\\n' > \"/proc/self/fd/$fd\"\n\
             while true; do sleep 1; done\n\
             ;;\n\
         esac\n"
    )
}

#[cfg(target_os = "linux")]
#[test]
fn xvfb_lease_reads_displayfd_logs_output_and_terminates_cleanly_on_drop() {
    let dir = psiv_testkit::scratch_dir("certify-xvfb-normal");
    let pid_file = dir.join("xvfb.pid");
    let script = dir.join("fake-xvfb.sh");
    write_executable_script(&script, &fake_xvfb_script("normal", 77, Some(&pid_file)));

    let flags = CertifyFlags::bundled().unwrap();
    let cfg = XvfbConfig::from_flags(&flags)
        .with_program(&script)
        .with_start_timeout(Duration::from_secs(5))
        .with_terminate_timeout(Duration::from_secs(2));
    let log = dir.join("xvfb-0.log");

    let lease = spawn_xvfb(&cfg, &log).expect("spawn fake Xvfb");
    assert_eq!(lease.display(), ":77");
    assert_eq!(lease.log_path(), Some(log.as_path()));
    let pid = lease.pid().expect("Xvfb lease carries child pid");
    assert!(process_alive(pid));
    let logged = fs::read_to_string(&log).expect("read Xvfb log at readiness");
    assert!(logged.lines().any(|line| line == "fake-xvfb-ready"));
    drop(lease);

    assert!(
        wait_until_exited(pid, Duration::from_secs(3)),
        "Xvfb pid {pid} still alive after drop"
    );
    assert!(fs::read_to_string(&log).unwrap().starts_with(&logged));
}

#[cfg(target_os = "linux")]
#[test]
fn xvfb_that_ignores_sigterm_is_escalated_to_sigkill_on_drop() {
    let dir = psiv_testkit::scratch_dir("certify-xvfb-sigkill");
    let script = dir.join("fake-xvfb-stubborn.sh");
    write_executable_script(&script, &fake_xvfb_script("ignore-term", 88, None));

    let flags = CertifyFlags::bundled().unwrap();
    let cfg = XvfbConfig::from_flags(&flags)
        .with_program(&script)
        .with_start_timeout(Duration::from_secs(5))
        .with_terminate_timeout(Duration::from_millis(120));
    let lease = spawn_xvfb(&cfg, &dir.join("xvfb-0.log")).expect("spawn stubborn fake Xvfb");
    let pid = lease.pid().expect("child pid");
    assert_eq!(lease.display(), ":88");
    drop(lease);

    assert!(
        wait_until_exited(pid, Duration::from_secs(3)),
        "stubborn Xvfb pid {pid} survived SIGKILL escalation"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn xvfb_failures_fail_fast_and_never_leak_processes() {
    let dir = psiv_testkit::scratch_dir("certify-xvfb-failures");
    let flags = CertifyFlags::bundled().unwrap();

    // Early crash must fail fast without waiting for start_timeout.
    let crash_script = dir.join("crash-xvfb.sh");
    write_executable_script(&crash_script, &fake_xvfb_script("exit-early", 0, None));
    let crash_cfg = XvfbConfig::from_flags(&flags)
        .with_program(&crash_script)
        .with_start_timeout(Duration::from_secs(10))
        .with_terminate_timeout(Duration::from_millis(200));
    let started = Instant::now();
    let crash_err = spawn_xvfb(&crash_cfg, &dir.join("crash.log")).unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "early crash waited too long: {:?}",
        started.elapsed()
    );
    assert!(matches!(
        crash_err,
        ExecutionError::Display { log: Some(_), .. }
    ));

    // Timeout must kill the hung Xvfb process.
    let hang_pid = dir.join("hang.pid");
    let hang_script = dir.join("hang-xvfb.sh");
    write_executable_script(&hang_script, &fake_xvfb_script("hang", 0, Some(&hang_pid)));
    let hang_cfg = XvfbConfig::from_flags(&flags)
        .with_program(&hang_script)
        .with_start_timeout(Duration::from_millis(180))
        .with_terminate_timeout(Duration::from_millis(200));
    let hang_err = spawn_xvfb(&hang_cfg, &dir.join("hang.log")).unwrap_err();
    assert!(matches!(
        hang_err,
        ExecutionError::Display { log: Some(_), .. }
    ));
    if let Ok(pid_text) = fs::read_to_string(&hang_pid)
        && let Ok(pid) = pid_text.trim().parse::<u32>()
    {
        assert!(wait_until_exited(pid, Duration::from_secs(2)));
    }

    // Invalid display number must fail and kill the server.
    let bad_script = dir.join("bad-xvfb.sh");
    write_executable_script(&bad_script, &fake_xvfb_script("bad-display", 0, None));
    let bad_cfg = XvfbConfig::from_flags(&flags)
        .with_program(&bad_script)
        .with_start_timeout(Duration::from_secs(3))
        .with_terminate_timeout(Duration::from_millis(200));
    let bad_err = spawn_xvfb(&bad_cfg, &dir.join("bad.log")).unwrap_err();
    assert!(matches!(
        bad_err,
        ExecutionError::Display { log: Some(_), .. }
    ));
}

#[test]
fn configured_displays_validate_distinctness_count_and_format() {
    let dir = psiv_testkit::scratch_dir("certify-configured-displays");

    let leases = acquire_displays(
        &DisplayMode::configured_displays([":10", ":11", ":12"]),
        2,
        &dir,
    )
    .expect("acquire 2 configured displays");
    assert_eq!(
        leases.iter().map(DisplayLease::display).collect::<Vec<_>>(),
        [":10", ":11"]
    );
    assert!(leases.iter().all(|lease| lease.log_path().is_none()));
    assert!(leases.iter().all(|lease| lease.pid().is_none()));

    // Negative controls: insufficient count, duplicates, and malformed names.
    assert!(matches!(
        acquire_displays(&DisplayMode::configured(":5"), 2, &dir),
        Err(ExecutionError::Validation(_))
    ));
    assert!(matches!(
        acquire_displays(&DisplayMode::configured_displays([":5", ":5"]), 2, &dir),
        Err(ExecutionError::Validation(_))
    ));
    for bad in ["", "localhost:0", ":abc", "0"] {
        assert!(
            matches!(
                acquire_displays(&DisplayMode::configured(bad), 1, &dir),
                Err(ExecutionError::Validation(_))
            ),
            "{bad:?}"
        );
    }
}

struct RecordingDisplayProvider {
    opened_logs: Vec<PathBuf>,
    fail_on_worker: Option<usize>,
}

impl RecordingDisplayProvider {
    fn new() -> Self {
        Self {
            opened_logs: Vec::new(),
            fail_on_worker: None,
        }
    }
}

impl DisplayProvider for RecordingDisplayProvider {
    fn acquire(
        &mut self,
        worker_index: usize,
        log_path: &Path,
    ) -> Result<DisplayLease, ExecutionError> {
        if self.fail_on_worker == Some(worker_index) {
            return Err(ExecutionError::Display {
                message: format!("synthetic display failure on worker {worker_index}"),
                log: Some(log_path.to_path_buf()),
            });
        }
        self.opened_logs.push(log_path.to_path_buf());
        DisplayLease::configured(format!(":{worker_index}"))
    }
}

fn synthetic_tasks(ticks: &[u64]) -> Vec<CaptureTask> {
    ticks
        .iter()
        .map(|&tick| CaptureTask {
            name: format!("pair-{tick}"),
            env: env_of(&[("T", &tick.to_string())]),
            tick,
        })
        .collect()
}

#[test]
fn workers_overlap_keep_exclusive_display_and_project_and_run_longest_first() {
    let dir = psiv_testkit::scratch_dir("certify-worker-scheduling");
    let groups = group_tasks(&synthetic_tasks(&[60, 4550, 200, 480, 3550, 160])).unwrap();
    let projects = vec![dir.join("godot"), dir.join("godot-1"), dir.join("godot-2")];

    // 3 workers genuinely overlap and never share display or project.
    let barrier = Barrier::new(3);
    let in_use_displays = Mutex::new(BTreeSet::new());
    let in_use_projects = Mutex::new(BTreeSet::new());
    let peak = AtomicUsize::new(0);
    let binding: Mutex<BTreeMap<String, BTreeSet<PathBuf>>> = Mutex::new(BTreeMap::new());
    let mut displays = RecordingDisplayProvider::new();

    let run = run_capture_groups_with(
        &groups,
        3,
        &projects,
        &dir,
        &mut displays,
        None,
        |group, lease, project| {
            let active = {
                let mut d = in_use_displays.lock().unwrap();
                let mut p = in_use_projects.lock().unwrap();
                assert!(
                    d.insert(lease.display().to_owned()),
                    "two captures on one display"
                );
                assert!(
                    p.insert(project.to_path_buf()),
                    "two captures in one project"
                );
                binding
                    .lock()
                    .unwrap()
                    .entry(lease.display().to_owned())
                    .or_default()
                    .insert(project.to_path_buf());
                d.len()
            };
            peak.fetch_max(active, Ordering::AcqRel);
            if group.last_tick() >= 480 {
                barrier.wait();
            }
            in_use_displays.lock().unwrap().remove(lease.display());
            in_use_projects.lock().unwrap().remove(project);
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
                seconds: 0.1,
                run_log: dir.join(format!("{}-run.log", group.name)),
                godot_log: dir.join(format!("{}-godot.log", group.name)),
            })
        },
    )
    .expect("parallel worker capture run");

    assert_eq!(run.workers, 3);
    assert!(run.interrupted.is_none());
    assert_eq!(run.captures.len(), 6);
    assert_eq!(displays.opened_logs.len(), 3);
    assert_eq!(peak.load(Ordering::Acquire), 3);
    let bound = binding.into_inner().unwrap();
    assert_eq!(bound.len(), 3);
    assert!(bound.values().all(|projs| projs.len() == 1));
    let distinct_projects: BTreeSet<&PathBuf> = bound.values().flatten().collect();
    assert_eq!(distinct_projects.len(), 3);

    // 1 worker starts launches strictly in descending last_tick order.
    let started_order = Mutex::new(Vec::new());
    let mut serial_displays = RecordingDisplayProvider::new();
    let serial = run_capture_groups_with(
        &groups,
        1,
        &projects,
        &dir,
        &mut serial_displays,
        None,
        |group, _, _| {
            started_order.lock().unwrap().push(group.last_tick());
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
                run_log: dir.join(format!("{}-run.log", group.name)),
                godot_log: dir.join(format!("{}-godot.log", group.name)),
            })
        },
    )
    .expect("serial capture run");
    assert_eq!(serial.workers, 1);
    assert_eq!(serial_displays.opened_logs.len(), 1);
    assert_eq!(
        started_order.into_inner().unwrap(),
        vec![4550, 3550, 480, 200, 160, 60]
    );
}

#[test]
fn worker_capping_project_shortage_fail_fast_and_external_cancel_behave_closed() {
    let dir = psiv_testkit::scratch_dir("certify-worker-controls");
    let groups = group_tasks(&synthetic_tasks(&[60, 4550, 200, 480])).unwrap();
    let projects = vec![dir.join("godot"), dir.join("godot-1"), dir.join("godot-2")];

    // Empty groups open zero displays.
    let mut empty_displays = RecordingDisplayProvider::new();
    let empty = run_capture_groups_with(
        &[],
        3,
        &projects,
        &dir,
        &mut empty_displays,
        None,
        |_, _, _| panic!("empty groups must not launch"),
    )
    .unwrap();
    assert_eq!(empty.workers, 0);
    assert!(empty.captures.is_empty());
    assert!(empty_displays.opened_logs.is_empty());

    // No more workers than groups.
    let mut capped_displays = RecordingDisplayProvider::new();
    let capped = run_capture_groups_with(
        &groups[..2],
        3,
        &projects,
        &dir,
        &mut capped_displays,
        None,
        |group, _, _| {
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
    assert_eq!(capped.workers, 2);
    assert_eq!(capped_displays.opened_logs.len(), 2);

    // Negative control: display startup failure on worker 1 propagates before any launch runs.
    let mut broken_displays = RecordingDisplayProvider {
        opened_logs: Vec::new(),
        fail_on_worker: Some(1),
    };
    let display_err = run_capture_groups_with(
        &groups,
        2,
        &projects,
        &dir,
        &mut broken_displays,
        None,
        |_, _, _| panic!("must not launch after display setup failure"),
    )
    .unwrap_err();
    assert!(matches!(
        display_err,
        ExecutionError::Display { log: Some(_), .. }
    ));
    assert_eq!(broken_displays.opened_logs.len(), 1);

    // Negative control: fewer projects than workers refused BEFORE opening any display.
    let mut shortage_displays = RecordingDisplayProvider::new();
    let shortage = run_capture_groups_with(
        &groups,
        3,
        &projects[..1],
        &dir,
        &mut shortage_displays,
        None,
        |_, _, _| panic!("must not launch when projects < workers"),
    )
    .unwrap_err();
    assert!(matches!(shortage, ExecutionError::Validation(_)));
    assert!(shortage_displays.opened_logs.is_empty());

    // First failing launch cancels queued groups and preserves prior completions.
    let started = Mutex::new(Vec::new());
    let mut fail_displays = RecordingDisplayProvider::new();
    let failed = run_capture_groups_with(
        &groups,
        1,
        &projects,
        &dir,
        &mut fail_displays,
        None,
        |group, _, _| {
            let mut s = started.lock().unwrap();
            s.push(group.name.clone());
            if s.len() == 1 {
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
                    seconds: 0.1,
                    run_log: dir.join("run.log"),
                    godot_log: dir.join("godot.log"),
                })
            } else {
                Err(ExecutionError::Launch {
                    group: group.name.clone(),
                    message: "synthetic launch failure".to_owned(),
                })
            }
        },
    )
    .expect("mid-run failure returns partial result with interrupted set");
    assert_eq!(started.into_inner().unwrap(), vec!["pair-4550", "pair-480"]);
    assert!(failed.interrupted.is_some());
    assert_eq!(
        failed.captures.keys().collect::<Vec<_>>(),
        vec!["pair-4550"]
    );

    // Cooperative external cancellation stops queued launches and preserves finished work.
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_ref = Arc::clone(&cancel);
    let cancel_started = Mutex::new(Vec::new());
    let mut cancel_displays = RecordingDisplayProvider::new();
    let cancelled = run_capture_groups_with(
        &groups,
        1,
        &projects,
        &dir,
        &mut cancel_displays,
        Some(&cancel),
        |group, _, _| {
            cancel_started.lock().unwrap().push(group.name.clone());
            cancel_ref.store(true, Ordering::Release);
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
                seconds: 0.1,
                run_log: dir.join("run.log"),
                godot_log: dir.join("godot.log"),
            })
        },
    )
    .expect("cancelled run returns completed captures");
    assert_eq!(cancel_started.into_inner().unwrap(), vec!["pair-4550"]);
    assert!(cancelled.interrupted.is_some());
    assert_eq!(
        cancelled.captures.keys().collect::<Vec<_>>(),
        vec!["pair-4550"]
    );
}
