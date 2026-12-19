//! Verify nested admission against ancestor descriptors, class records and budgets.

use super::*;
use crate::admission::{CAPTURE_FILE_KIND, CLASS_FILE_KIND, UNIT_FILE_KIND, numbered_path};
use crate::flock::DeviceId;
use psiv_testkit::scratch_dir;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;

#[test]
fn first_reservation_resolves_the_same_lock_through_a_dangling_alias() {
    use std::os::unix::fs::symlink;

    let dir = scratch_dir("new-lock-alias");
    let base = dir.path().canonicalize().unwrap();
    let target = base.join("shared.lock");
    let alias = base.join("nested/alias.lock");
    fs::create_dir(base.join("nested")).unwrap();
    symlink(Path::new("..").join("other.lock"), &alias).unwrap();
    symlink(&target, base.join("other.lock")).unwrap();
    assert_eq!(resolved(&alias).unwrap(), target);
    assert!(!target.exists(), "resolution must stay read-only");
    File::create_new(&target).unwrap();
    assert_eq!(resolved(&alias).unwrap(), target);
    symlink("cycle", base.join("cycle")).unwrap();
    assert!(resolved(&base.join("cycle")).is_err());
}

fn real_dev_ino(path: &Path) -> (DeviceId, u64) {
    let meta = fs::metadata(path).unwrap();
    (DeviceId::from_raw_dev(meta.dev()), meta.ino())
}

fn write_stat(proc_root: &Path, pid: u32, comm: &str, ppid: u32) {
    let dir = proc_root.join(pid.to_string());
    fs::create_dir_all(dir.join("fdinfo")).unwrap();
    fs::write(dir.join("stat"), format!("{pid} ({comm}) S {ppid} 0\n")).unwrap();
}

fn write_mountinfo(proc_root: &Path, dev: DeviceId, mountpoint: &Path) {
    fs::create_dir_all(proc_root.join("self")).unwrap();
    let mut line = format!("30 1 {}:{} / ", dev.major, dev.minor).into_bytes();
    for &b in mountpoint.as_os_str().as_bytes() {
        match b {
            b' ' | b'\t' | b'\n' | b'\\' => {
                line.extend_from_slice(format!("\\{b:03o}").as_bytes());
            }
            other => line.push(other),
        }
    }
    line.extend_from_slice(b" rw - ext4 /dev/root rw\n");
    fs::write(proc_root.join("self").join("mountinfo"), line).unwrap();
}

fn lock_record(serial: usize, write: bool, pid_text: &str, dev: DeviceId, ino: u64) -> String {
    let mode = if write { "WRITE" } else { "READ" };
    format!(
        "{serial}: FLOCK  ADVISORY  {mode} {pid_text} {}:{ino} 0 EOF",
        dev.to_hex_string()
    )
}

fn clear_fdinfo(proc_root: &Path, pid: u32) {
    let dir = proc_root.join(pid.to_string()).join("fdinfo");
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
}

fn set_fdinfo_locks(proc_root: &Path, pid: u32, entries: &[(bool, &str, DeviceId, u64)]) {
    clear_fdinfo(proc_root, pid);
    let dir = proc_root.join(pid.to_string()).join("fdinfo");
    for (idx, &(write, pid_text, dev, ino)) in entries.iter().enumerate() {
        let line = lock_record(idx + 1, write, pid_text, dev, ino);
        fs::write(
            dir.join((idx + 3).to_string()),
            format!("pos:\t0\nflags:\t0100002\nlock:\t{line}\n"),
        )
        .unwrap();
    }
}

fn env_overrides(pairs: &[(&str, Option<&str>)]) -> Vec<(OsString, Option<OsString>)> {
    let mut out = vec![
        (OsString::from(HELD), None),
        (OsString::from(CLASS), None),
        (OsString::from(SLOTS), None),
        (OsString::from(CAPTURE_SLOTS_ENV), None),
        (OsString::from(UNITS_ENV), None),
        (OsString::from(PRIORITY), None),
        (OsString::from(RUNNER_WAIT_ENV), None),
    ];
    for &(k, v) in pairs {
        out.push((OsString::from(k), v.map(OsString::from)));
    }
    out
}

fn expect_refused(res: Result<Reservation, ObtainError>) -> String {
    match res {
        Ok(_) => panic!("expected Refused, got Ok"),
        Err(ObtainError::Refused(msg)) => msg,
        Err(ObtainError::Cancelled) => panic!("unexpected Cancelled"),
    }
}

#[test]
fn shared_command_consults_kernel_locks_when_parent_fdinfo_is_unavailable() {
    let tmp = scratch_dir("reservation-unreadable-parent");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let proc_root = base.join("proc");
    let lock = base.join("heavy.lock");
    File::create(&lock).unwrap();
    let (dev, ino) = real_dev_ino(&lock);
    write_mountinfo(&proc_root, dev, &base);
    let pid = u32::try_from(nix::unistd::getppid().as_raw()).unwrap();
    let proc_env = ProcEnv::synthetic(&proc_root, std::process::id());
    let vars = env_overrides(&[]);
    let attempt = || {
        Reservation::obtain_with_proc_env(
            &lock,
            Request {
                class: "build",
                priority: false,
                slots: 1,
            },
            Client::Command,
            &EnvView::new(&vars),
            &proc_env,
            Box::new(|| false),
        )
    };
    // No parent fdinfo directory (a disappearing process). Neither another
    // PID nor a different file held by our parent should interfere.
    let locks = proc_root.join("locks");
    let parent = pid.to_string();
    fs::write(
        &locks,
        format!(
            "{}\n{}\n",
            lock_record(1, false, &(pid + 1).to_string(), dev, ino),
            lock_record(2, false, &parent, dev, ino + 1)
        ),
    )
    .unwrap();
    drop(attempt().unwrap());
    fs::write(&locks, lock_record(1, false, &parent, dev, ino)).unwrap();
    assert_eq!(expect_refused(attempt()), refusal(&lock, pid));

    // An unreadable parent's lock should still be detected. Removal of
    // /proc/locks must fail closed if we cannot read the descriptors.
    let fdinfo = proc_root.join(&parent).join("fdinfo");
    fs::create_dir_all(&fdinfo).unwrap();
    fs::set_permissions(&fdinfo, fs::Permissions::from_mode(0o000)).unwrap();
    if let Err(e) = fs::read_dir(&fdinfo) {
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(expect_refused(attempt()), refusal(&lock, pid));
        fs::write(&locks, "").unwrap();
        drop(attempt().unwrap());
    }
    fs::set_permissions(&fdinfo, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir(&fdinfo).unwrap();
    fs::remove_file(&locks).unwrap();
    assert_eq!(
        expect_refused(attempt()),
        fs::read(&locks).unwrap_err().to_string()
    );

    // A readable parent stays on the fdinfo fast path even with no locks
    // table. Its descriptor can have an orphaned kernel owner.
    clear_fdinfo(&proc_root, pid);
    drop(attempt().unwrap());
    set_fdinfo_locks(&proc_root, pid, &[(false, "-1", dev, ino)]);
    assert_eq!(expect_refused(attempt()), refusal(&lock, pid));
}

#[test]
fn nested_marker_ancestor_verification_is_scoped_to_gate_and_local_build() {
    let dir = scratch_dir("reservation-nested-scope");
    let root = fs::canonicalize(dir.path()).unwrap();
    let lock = root.join("nested/heavy.lock");
    let env_overrides = vec![
        (OsString::from(HELD), Some(lock.as_os_str().to_os_string())),
        (OsString::from(CLASS), Some(OsString::from("exclusive"))),
    ];
    let env = EnvView::new(&env_overrides);

    // Gate and LocalBuild refuse forged markers without creating the lock dir.
    for (client, class) in [
        (Client::Gate { full: false }, "exclusive"),
        (Client::LocalBuild, "build"),
    ] {
        let err = Reservation::obtain_with_env(
            &lock,
            Request {
                class,
                priority: false,
                slots: 1,
            },
            client,
            &env,
            Box::new(|| false),
        )
        .err()
        .expect("forged marker must refuse");
        match err {
            ObtainError::Refused(msg) => {
                assert!(msg.contains("without an exclusive ancestor lock"), "{msg}");
            }
            ObtainError::Cancelled => panic!("unexpected cancellation"),
        }
        assert!(!lock.parent().unwrap().exists());
    }

    // Command and Grant preserve existing marker-based nesting policy.
    for client in [Client::Command, Client::Grant { gate: false }] {
        let granted = Reservation::obtain_with_env(
            &lock,
            Request {
                class: "build",
                priority: false,
                slots: 1,
            },
            client,
            &env,
            Box::new(|| false),
        )
        .expect("command/grant marker policy unchanged");
        assert!(granted.is_nested());
        assert_eq!(granted.class(), LockClass::Exclusive);
    }
}

#[test]
fn nested_ancestor_class_and_budget_enforced_against_forgeries_and_siblings() {
    let tmp = scratch_dir("reservation-nested-class-budget");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let proc_root = base.join("proc");
    let lock = base.join("heavy.lock");
    File::create(&lock).unwrap();
    let (dev, main_ino) = real_dev_ino(&lock);
    write_mountinfo(&proc_root, dev, &base);
    fs::write(proc_root.join("locks"), b"").unwrap();

    // Chain: init(1) -> grandparent(100) -> parent(200) -> self(300), plus sibling(400).
    write_stat(&proc_root, 1, "init", 0);
    write_stat(&proc_root, 100, "grandparent", 1);
    write_stat(&proc_root, 200, "parent", 100);
    write_stat(&proc_root, 300, "self", 200);
    write_stat(&proc_root, 400, "sibling", 1);

    let proc_env = ProcEnv::synthetic(&proc_root, 300);
    let lock_str = lock.to_str().unwrap();

    // Create numbered unit, class, capture, and non-canonical files.
    let mut build_units = Vec::new();
    for idx in 0..7usize {
        let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
        fs::write(&p, "12 build").unwrap();
        build_units.push(real_dev_ino(&p));
    }
    let mut py_units = Vec::new();
    for idx in 7..10usize {
        let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
        fs::write(&p, "12 python").unwrap();
        py_units.push(real_dev_ino(&p));
    }
    let mut mismatched_units = Vec::new();
    for idx in 10..17usize {
        let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
        fs::write(&p, "24 build").unwrap();
        mismatched_units.push(real_dev_ino(&p));
    }
    let mut non_canonical_units = Vec::new();
    for zeros in 2..9usize {
        let p = base.join(format!("heavy.lock.unit{}", "0".repeat(zeros)));
        fs::write(&p, "12 build").unwrap();
        non_canonical_units.push(real_dev_ino(&p));
    }
    let build_class = numbered_path(&lock, CLASS_FILE_KIND, 0);
    fs::write(&build_class, "none build").unwrap();
    let build_class_di = real_dev_ino(&build_class);

    let capture_class = numbered_path(&lock, CLASS_FILE_KIND, 1);
    fs::write(&capture_class, "none capture").unwrap();
    let capture_class_di = real_dev_ino(&capture_class);

    let mut capture_slots = Vec::new();
    for idx in 0..2usize {
        let p = numbered_path(&lock, CAPTURE_FILE_KIND, idx);
        fs::write(&p, "3").unwrap();
        capture_slots.push(real_dev_ino(&p));
    }
    let mut capture_units = Vec::new();
    for idx in 10..12usize {
        let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
        // Reuse 10..11 later after mismatched_units checks.
        capture_units.push(p);
    }

    let build_req = Request {
        class: "build",
        priority: false,
        slots: 1,
    };
    let build_budget_env = env_overrides(&[
        (HELD, Some(lock_str)),
        (CLASS, Some("build")),
        (UNITS_ENV, Some("12")),
    ]);
    let build_nobudget_env = env_overrides(&[(HELD, Some(lock_str)), (CLASS, Some("build"))]);

    // 1. Parent holds python (3 units), unrelated sibling 400 holds build (7 units) -> REFUSED.
    let mut sibling_entries = vec![(false, "400", dev, main_ino)];
    sibling_entries.extend(build_units.iter().map(|&(d, i)| (true, "400", d, i)));
    set_fdinfo_locks(&proc_root, 400, &sibling_entries);
    let mut parent_py = vec![(false, "200", dev, main_ino)];
    parent_py.extend(py_units.iter().map(|&(d, i)| (true, "200", d, i)));
    set_fdinfo_locks(&proc_root, 200, &parent_py);
    let msg = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_budget_env),
        &proc_env,
        Box::new(|| false),
    ));
    assert!(msg.contains("without an ancestor lock"), "{msg}");

    // 2. Unbudgeted build ancestor (.class0) under budgeted child (PSIV_LOCK_UNITS=12) -> REFUSED.
    set_fdinfo_locks(
        &proc_root,
        200,
        &[
            (false, "200", dev, main_ino),
            (true, "200", build_class_di.0, build_class_di.1),
        ],
    );
    let msg = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_budget_env),
        &proc_env,
        Box::new(|| false),
    ));
    assert!(msg.contains("PSIV_LOCK_UNITS=12"), "{msg}");
    // A numeric overflow or unrecognized cap is never proof of "none".
    for invalid in [
        "bogus build",
        "18446744073709551616 build",
        "none build other",
        "12 build",
    ] {
        fs::write(&build_class, invalid).unwrap();
        let _ = expect_refused(Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_nobudget_env),
            &proc_env,
            Box::new(|| false),
        ));
    }
    fs::write(&build_class, "none build").unwrap();
    // Same unbudgeted build ancestor under unbudgeted child -> ADMITTED.
    let ok = Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_nobudget_env),
        &proc_env,
        Box::new(|| false),
    )
    .unwrap();
    assert!(ok.is_nested());
    assert_eq!(ok.class(), LockClass::Build);

    // 3. Budget mismatch (24 build vs PSIV_LOCK_UNITS=12) -> REFUSED.
    let mut parent_mismatch = vec![(false, "200", dev, main_ino)];
    parent_mismatch.extend(mismatched_units.iter().map(|&(d, i)| (true, "200", d, i)));
    set_fdinfo_locks(&proc_root, 200, &parent_mismatch);
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_budget_env),
        &proc_env,
        Box::new(|| false),
    ));

    // 4. Insufficient unit count (6 < 7) -> REFUSED.
    let mut parent_six = vec![(false, "200", dev, main_ino)];
    parent_six.extend(build_units[..6].iter().map(|&(d, i)| (true, "200", d, i)));
    set_fdinfo_locks(&proc_root, 200, &parent_six);
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_budget_env),
        &proc_env,
        Box::new(|| false),
    ));

    // 5. Shared (LOCK_SH) locks on all 7 build unit files -> REFUSED.
    let mut parent_shared_units = vec![(false, "200", dev, main_ino)];
    parent_shared_units.extend(build_units.iter().map(|&(d, i)| (false, "200", d, i)));
    set_fdinfo_locks(&proc_root, 200, &parent_shared_units);
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_budget_env),
        &proc_env,
        Box::new(|| false),
    ));

    // 6. Non-canonical unit filenames (unit00..unit00000000) -> REFUSED.
    let mut parent_noncanon = vec![(false, "200", dev, main_ino)];
    parent_noncanon.extend(
        non_canonical_units
            .iter()
            .map(|&(d, i)| (true, "200", d, i)),
    );
    set_fdinfo_locks(&proc_root, 200, &parent_noncanon);
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_budget_env),
        &proc_env,
        Box::new(|| false),
    ));

    // 7. Split across grandparent (main + 3 units) and parent (4 units, no main) -> REFUSED.
    let mut gp_split = vec![(false, "100", dev, main_ino)];
    gp_split.extend(build_units[..3].iter().map(|&(d, i)| (true, "100", d, i)));
    let parent_split: Vec<_> = build_units[3..]
        .iter()
        .map(|&(d, i)| (true, "200", d, i))
        .collect();
    set_fdinfo_locks(&proc_root, 100, &gp_split);
    set_fdinfo_locks(&proc_root, 200, &parent_split);
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_budget_env),
        &proc_env,
        Box::new(|| false),
    ));

    // 8. Genuine zero-count nested: grandparent holds full build (7 units + main), parent holds 0.
    let mut gp_full = vec![(false, "100", dev, main_ino)];
    gp_full.extend(build_units.iter().map(|&(d, i)| (true, "100", d, i)));
    set_fdinfo_locks(&proc_root, 100, &gp_full);
    clear_fdinfo(&proc_root, 200);
    let ok_budget = Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_budget_env),
        &proc_env,
        Box::new(|| false),
    )
    .unwrap();
    assert!(ok_budget.is_nested());
    assert_eq!(ok_budget.class(), LockClass::Build);
    // Budgeted ancestor also satisfies unbudgeted child.
    let ok_unbudgeted = Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_nobudget_env),
        &proc_env,
        Box::new(|| false),
    )
    .unwrap();
    assert!(ok_unbudgeted.is_nested());
    // Forging CLASS=exclusive under shared build grandparent -> REFUSED.
    let forged_excl_env = env_overrides(&[(HELD, Some(lock_str)), (CLASS, Some("exclusive"))]);
    let msg = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&forged_excl_env),
        &proc_env,
        Box::new(|| false),
    ));
    assert!(msg.contains("without an exclusive ancestor lock"), "{msg}");

    // 9. Capture slot count, cap, and budget enforcement.
    clear_fdinfo(&proc_root, 100);
    let mut capture_unit_di = Vec::new();
    for p in &capture_units {
        fs::write(p, "12 capture").unwrap();
        capture_unit_di.push(real_dev_ino(p));
    }
    let mut parent_capture = vec![(false, "200", dev, main_ino)];
    parent_capture.extend(capture_slots.iter().map(|&(d, i)| (true, "200", d, i)));
    parent_capture.extend(capture_unit_di.iter().map(|&(d, i)| (true, "200", d, i)));
    set_fdinfo_locks(&proc_root, 200, &parent_capture);
    let capture_req = Request {
        class: "capture",
        priority: false,
        slots: 1,
    };
    let capture_ok_env = env_overrides(&[
        (HELD, Some(lock_str)),
        (CLASS, Some("capture")),
        (SLOTS, Some("2")),
        (CAPTURE_SLOTS_ENV, Some("3")),
        (UNITS_ENV, Some("12")),
    ]);
    let ok_capture = Reservation::obtain_with_proc_env(
        &lock,
        capture_req,
        Client::LocalBuild,
        &EnvView::new(&capture_ok_env),
        &proc_env,
        Box::new(|| false),
    )
    .unwrap();
    assert_eq!(ok_capture.slots(), 2);

    // Forged higher slot count (3 > held 2) -> REFUSED.
    let capture_forged_slots = env_overrides(&[
        (HELD, Some(lock_str)),
        (CLASS, Some("capture")),
        (SLOTS, Some("3")),
        (CAPTURE_SLOTS_ENV, Some("3")),
        (UNITS_ENV, Some("12")),
    ]);
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        capture_req,
        Client::LocalBuild,
        &EnvView::new(&capture_forged_slots),
        &proc_env,
        Box::new(|| false),
    ));

    // Mismatched PSIV_CAPTURE_SLOTS (4 vs recorded 3) -> REFUSED.
    let capture_bad_cap = env_overrides(&[
        (HELD, Some(lock_str)),
        (CLASS, Some("capture")),
        (SLOTS, Some("2")),
        (CAPTURE_SLOTS_ENV, Some("4")),
        (UNITS_ENV, Some("12")),
    ]);
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        capture_req,
        Client::LocalBuild,
        &EnvView::new(&capture_bad_cap),
        &proc_env,
        Box::new(|| false),
    ));

    // Unbudgeted capture (.class1 + 2 .capture slots) succeeds without budget, refuses with budget.
    let mut parent_capture_nobudget = vec![(false, "200", dev, main_ino)];
    parent_capture_nobudget.extend(capture_slots.iter().map(|&(d, i)| (true, "200", d, i)));
    parent_capture_nobudget.push((true, "200", capture_class_di.0, capture_class_di.1));
    set_fdinfo_locks(&proc_root, 200, &parent_capture_nobudget);
    let capture_nobudget_env = env_overrides(&[
        (HELD, Some(lock_str)),
        (CLASS, Some("capture")),
        (SLOTS, Some("2")),
        (CAPTURE_SLOTS_ENV, Some("3")),
    ]);
    Reservation::obtain_with_proc_env(
        &lock,
        capture_req,
        Client::LocalBuild,
        &EnvView::new(&capture_nobudget_env),
        &proc_env,
        Box::new(|| false),
    )
    .unwrap();
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        capture_req,
        Client::LocalBuild,
        &EnvView::new(&capture_ok_env),
        &proc_env,
        Box::new(|| false),
    ));

    // Impossible SLOTS (> PSIV_CAPTURE_SLOTS) refuses even under exclusive ancestor.
    set_fdinfo_locks(&proc_root, 200, &[(true, "200", dev, main_ino)]);
    let capture_over_cap = env_overrides(&[
        (HELD, Some(lock_str)),
        (CLASS, Some("capture")),
        (SLOTS, Some("5")),
        (CAPTURE_SLOTS_ENV, Some("3")),
    ]);
    let msg = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        capture_req,
        Client::LocalBuild,
        &EnvView::new(&capture_over_cap),
        &proc_env,
        Box::new(|| false),
    ));
    assert!(msg.contains("PSIV_CAPTURE_SLOTS allows 1 to 3"), "{msg}");
}

#[test]
fn nested_ancestor_handles_fd_transfer_stale_fl_pid_pid_namespaces_and_other_user_fallback() {
    let tmp = scratch_dir("reservation-nested-fd-ns");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let proc_root = base.join("proc");
    let lock = base.join("heavy.lock");
    File::create(&lock).unwrap();
    let (dev, main_ino) = real_dev_ino(&lock);
    write_mountinfo(&proc_root, dev, &base);
    fs::write(proc_root.join("locks"), b"").unwrap();

    write_stat(&proc_root, 1, "init", 0);
    write_stat(&proc_root, 100, "grandparent", 1);
    write_stat(&proc_root, 200, "parent", 100);
    write_stat(&proc_root, 300, "self", 200);

    let proc_env = ProcEnv::synthetic(&proc_root, 300);
    let lock_str = lock.to_str().unwrap();

    let mut build_units = Vec::new();
    for idx in 0..7usize {
        let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
        fs::write(&p, "12 build").unwrap();
        build_units.push(real_dev_ino(&p));
    }
    let mut py_units = Vec::new();
    for idx in 7..10usize {
        let p = numbered_path(&lock, UNIT_FILE_KIND, idx);
        fs::write(&p, "12 python").unwrap();
        py_units.push(real_dev_ino(&p));
    }

    let gate_req = Request {
        class: "exclusive",
        priority: false,
        slots: 1,
    };
    let build_req = Request {
        class: "build",
        priority: false,
        slots: 1,
    };
    let excl_env = env_overrides(&[(HELD, Some(lock_str)), (CLASS, Some("exclusive"))]);
    let build_env = env_overrides(&[
        (HELD, Some(lock_str)),
        (CLASS, Some("build")),
        (UNITS_ENV, Some("12")),
    ]);

    // 1. FD transfer (dead helper fl_pid 9999) and cross-PID-namespace fdinfo (0 / -1)
    // with empty /proc/locks (as Linux emits in a PID namespace after helper reap).
    for printed_pid in ["9999", "0", "-1"] {
        set_fdinfo_locks(&proc_root, 200, &[(true, printed_pid, dev, main_ino)]);
        let gate_ok = Reservation::obtain_with_proc_env(
            &lock,
            gate_req,
            Client::Gate { full: false },
            &EnvView::new(&excl_env),
            &proc_env,
            Box::new(|| false),
        )
        .unwrap();
        assert!(gate_ok.is_nested());
        assert_eq!(gate_ok.class(), LockClass::Exclusive);

        let mut build_entries = vec![(false, printed_pid, dev, main_ino)];
        build_entries.extend(build_units.iter().map(|&(d, i)| (true, printed_pid, d, i)));
        set_fdinfo_locks(&proc_root, 200, &build_entries);
        let build_ok = Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_env),
            &proc_env,
            Box::new(|| false),
        )
        .unwrap();
        assert!(build_ok.is_nested());
        assert_eq!(build_ok.class(), LockClass::Build);
    }

    // 2. Unrelated holder in another PID namespace (`-1` in /proc/locks, empty ancestor fdinfo)
    // must fail closed for both Gate and LocalBuild.
    clear_fdinfo(&proc_root, 200);
    let mut ns_locks = vec![lock_record(1, true, "-1", dev, main_ino)];
    for (idx, &(d, i)) in build_units.iter().enumerate() {
        ns_locks.push(lock_record(idx + 2, true, "-1", d, i));
    }
    fs::write(
        proc_root.join("locks"),
        format!("{}\n", ns_locks.join("\n")),
    )
    .unwrap();
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        gate_req,
        Client::Gate { full: false },
        &EnvView::new(&excl_env),
        &proc_env,
        Box::new(|| false),
    ));
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_env),
        &proc_env,
        Box::new(|| false),
    ));

    // 3. Stale fl_pid in /proc/locks when same-user ancestor handed off FDs and closed its own:
    // readable empty fdinfo on parent 200 must NOT trust stale fl_pid=200 in /proc/locks.
    let mut stale_excl = vec![lock_record(1, true, "200", dev, main_ino)];
    fs::write(
        proc_root.join("locks"),
        format!("{}\n", stale_excl.join("\n")),
    )
    .unwrap();
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        gate_req,
        Client::Gate { full: false },
        &EnvView::new(&excl_env),
        &proc_env,
        Box::new(|| false),
    ));
    stale_excl[0] = lock_record(1, false, "200", dev, main_ino);
    for (idx, &(d, i)) in build_units.iter().enumerate() {
        stale_excl.push(lock_record(idx + 2, true, "200", d, i));
    }
    fs::write(
        proc_root.join("locks"),
        format!("{}\n", stale_excl.join("\n")),
    )
    .unwrap();
    let _ = expect_refused(Reservation::obtain_with_proc_env(
        &lock,
        build_req,
        Client::LocalBuild,
        &EnvView::new(&build_env),
        &proc_env,
        Box::new(|| false),
    ));

    // 4. Other-user ancestor (EACCES on /proc/100/fdinfo) falls back to /proc/locks
    // while enforcing class & budget and failing closed if /proc/locks is unreadable.
    let gp_fdinfo = proc_root.join("100").join("fdinfo");
    fs::set_permissions(&gp_fdinfo, fs::Permissions::from_mode(0o000)).unwrap();
    let eacces_enforced = fs::read_dir(&gp_fdinfo).is_err();
    if eacces_enforced {
        // Genuine exclusive in /proc/locks for unreadable grandparent 100 -> ADMITTED.
        fs::write(
            proc_root.join("locks"),
            format!("{}\n", lock_record(1, true, "100", dev, main_ino)),
        )
        .unwrap();
        let gate_ok = Reservation::obtain_with_proc_env(
            &lock,
            gate_req,
            Client::Gate { full: false },
            &EnvView::new(&excl_env),
            &proc_env,
            Box::new(|| false),
        );
        // Genuine budgeted build in /proc/locks for grandparent 100 -> ADMITTED.
        let mut gp_build_lines = vec![lock_record(1, false, "100", dev, main_ino)];
        for (idx, &(d, i)) in build_units.iter().enumerate() {
            gp_build_lines.push(lock_record(idx + 2, true, "100", d, i));
        }
        fs::write(
            proc_root.join("locks"),
            format!("{}\n", gp_build_lines.join("\n")),
        )
        .unwrap();
        let build_ok = Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_env),
            &proc_env,
            Box::new(|| false),
        );
        // Python in /proc/locks for grandparent 100 under forged CLASS=build -> REFUSED.
        let mut gp_py_lines = vec![lock_record(1, false, "100", dev, main_ino)];
        for (idx, &(d, i)) in py_units.iter().enumerate() {
            gp_py_lines.push(lock_record(idx + 2, true, "100", d, i));
        }
        fs::write(
            proc_root.join("locks"),
            format!("{}\n", gp_py_lines.join("\n")),
        )
        .unwrap();
        let forged_py = Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_env),
            &proc_env,
            Box::new(|| false),
        );
        // Unreadable /proc/locks when grandparent fdinfo is EACCES -> fails closed.
        let broken_env = proc_env.clone().with_proc_locks(&base);
        let broken_locks = Reservation::obtain_with_proc_env(
            &lock,
            build_req,
            Client::LocalBuild,
            &EnvView::new(&build_env),
            &broken_env,
            Box::new(|| false),
        );
        // Restore permissions before assertions so scratch cleanup always succeeds.
        fs::set_permissions(&gp_fdinfo, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(gate_ok.unwrap().is_nested());
        assert!(build_ok.unwrap().is_nested());
        let _ = expect_refused(forged_py);
        let broken_msg = expect_refused(broken_locks);
        assert!(
            broken_msg.contains("cannot verify nested heavy lock"),
            "{broken_msg}"
        );
    } else {
        fs::set_permissions(&gp_fdinfo, fs::Permissions::from_mode(0o755)).unwrap();
    }
}
