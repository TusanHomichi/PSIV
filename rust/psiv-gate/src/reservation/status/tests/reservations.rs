//! Reservation ownership, unit counts and filesystem races.
use super::*;

#[test]
fn classify_dedup_precedence_no_unrelated_owners_and_no_stale_attribution() {
    let tmp = scratch_dir("status-classify-dedup");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    File::create(&lock).unwrap();

    let capture0 = numbered_path(&lock, CAPTURE_FILE_KIND, 0);
    let capture1 = numbered_path(&lock, CAPTURE_FILE_KIND, 1);
    let stale_capture = numbered_path(&lock, CAPTURE_FILE_KIND, 9);
    let unit0 = numbered_path(&lock, UNIT_FILE_KIND, 0);
    let unit1 = numbered_path(&lock, UNIT_FILE_KIND, 1);
    let unit2 = numbered_path(&lock, UNIT_FILE_KIND, 2);
    let unit3 = numbered_path(&lock, UNIT_FILE_KIND, 3);
    let stale_unit = numbered_path(&lock, UNIT_FILE_KIND, 9);
    let class0 = numbered_path(&lock, CLASS_FILE_KIND, 0);
    let stale_class = numbered_path(&lock, CLASS_FILE_KIND, 9);
    let other_file = base.join("unrelated.lock");
    let mutex_file = mutex_path(&lock);

    fs::write(&capture0, "3").unwrap();
    fs::write(&capture1, "3").unwrap();
    fs::write(&stale_capture, "3").unwrap();
    fs::write(&unit0, "16 build").unwrap();
    fs::write(&unit1, "16 build").unwrap();
    fs::write(&unit2, "16 python").unwrap();
    fs::write(&unit3, "16 pack").unwrap();
    fs::write(&stale_unit, "16 extension").unwrap();
    fs::write(&class0, "none pack").unwrap();
    fs::write(&stale_class, "none build").unwrap();
    File::create(&other_file).unwrap();
    File::create(&mutex_file).unwrap();
    // Non-regular numbered entry and malformed siblings must be ignored.
    fs::create_dir(numbered_path(&lock, UNIT_FILE_KIND, 10)).unwrap();
    fs::write(base.join("continuation-heavy.lock.unit"), "16 build").unwrap();
    fs::write(base.join("continuation-heavy.lock.unit0a"), "16 build").unwrap();

    let (dev, lock_ino) = real_dev_ino(&lock);
    let (_, g0_ino) = real_dev_ino(&capture0);
    let (_, g1_ino) = real_dev_ino(&capture1);
    let (_, u0_ino) = real_dev_ino(&unit0);
    let (_, u1_ino) = real_dev_ino(&unit1);
    let (_, u2_ino) = real_dev_ino(&unit2);
    let (_, u3_ino) = real_dev_ino(&unit3);
    let (_, c0_ino) = real_dev_ino(&class0);
    let (_, other_ino) = real_dev_ino(&other_file);
    let (_, mutex_ino) = real_dev_ino(&mutex_file);
    let proc = SyntheticProc::new(&base, synthetic_pid_base(), &base, dev);

    let held = vec![
        // PID 201: duplicate Read + Write on main plus slot + unit -> single `exclusive`.
        held_lock(Some(201), dev, lock_ino, LockMode::Read, LockSource::Fdinfo),
        held_lock(
            Some(201),
            dev,
            lock_ino,
            LockMode::Write,
            LockSource::ProcLocks,
        ),
        held_lock(Some(201), dev, g0_ino, LockMode::Write, LockSource::Fdinfo),
        held_lock(Some(201), dev, u0_ino, LockMode::Write, LockSource::Fdinfo),
        // PID 202: duplicate Read on main + slot + duplicate unit1 -> single `capture`, unit1 once.
        held_lock(Some(202), dev, lock_ino, LockMode::Read, LockSource::Fdinfo),
        held_lock(
            Some(202),
            dev,
            lock_ino,
            LockMode::Read,
            LockSource::ProcLocks,
        ),
        held_lock(Some(202), dev, g1_ino, LockMode::Write, LockSource::Fdinfo),
        held_lock(Some(202), dev, u1_ino, LockMode::Write, LockSource::Fdinfo),
        held_lock(
            Some(202),
            dev,
            u1_ino,
            LockMode::Write,
            LockSource::ProcLocks,
        ),
        // PID 203: holds sidecars & unrelated files ONLY (no main lock) -> NOT an owner.
        held_lock(Some(203), dev, u2_ino, LockMode::Write, LockSource::Fdinfo),
        held_lock(Some(203), dev, c0_ino, LockMode::Write, LockSource::Fdinfo),
        held_lock(
            Some(203),
            dev,
            other_ino,
            LockMode::Write,
            LockSource::Fdinfo,
        ),
        held_lock(
            Some(203),
            dev,
            mutex_ino,
            LockMode::Write,
            LockSource::Fdinfo,
        ),
        // PID 204: bare LOCK_SH with stale unheld sidecars on disk -> `shared`.
        held_lock(Some(204), dev, lock_ino, LockMode::Read, LockSource::Fdinfo),
        // Cross-namespace `-1` (`pid: None`): ignored on main, unit3 still counted.
        held_lock(None, dev, lock_ino, LockMode::Read, LockSource::ProcLocks),
        held_lock(None, dev, u3_ino, LockMode::Write, LockSource::ProcLocks),
    ];

    let sampled = classify(&proc.env(), &lock, &held).unwrap();
    assert_eq!(
        sampled,
        Sample {
            owners: vec![
                LockOwner::new(201, "exclusive"),
                LockOwner::new(202, "capture"),
                LockOwner::new(204, "shared"),
            ],
            units: 4, // u0, u1 (deduped), u2, u3; stale_unit excluded
        }
    );

    // Orphaned lock: dead original acquirer must not be attributed alongside live orphan child.
    let dead_acquirer = synthetic_pid_base() + 50;
    let live_orphan = synthetic_pid_base() + 51;
    proc.add_fdinfo(
        live_orphan,
        3,
        &lock,
        (dev, lock_ino),
        true,
        Some(dead_acquirer),
    );
    proc.write_proc_locks(&[lock_line(1, true, Some(dead_acquirer), dev, lock_ino)]);
    let orphan_sample = sample(&proc.env(), &lock, ProcLocksRead::Always).unwrap();
    assert_eq!(
        orphan_sample.owners,
        vec![LockOwner::new(live_orphan, "exclusive")]
    );
}

#[test]
fn classify_and_sample_enforce_file_and_dir_devices_and_cap_reporting() {
    let tmp = scratch_dir("status-devices-caps");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    let absent = base.join("never-created.lock");

    // 1. Absent lock stays read-only and prints configured cap with no budget.
    let (dir_dev, _) = real_dev_ino(&base);
    let absent_proc = SyntheticProc::new(&base, synthetic_pid_base(), &base, dir_dev);
    let mut absent_out = Vec::new();
    describe_with(
        &mut absent_out,
        &StatusRequest {
            env: absent_proc.env(),
            path: absent.clone(),
            cap: 4,
            budget: None,
        },
        &AtomicBool::new(false),
        sample,
    )
    .unwrap();
    let absent_text = String::from_utf8(absent_out).unwrap();
    assert!(absent_text.contains("(capture slots: 4; budget: none (PSIV_LOCK_UNITS unset))"));
    assert!(absent_text.contains("holders: none"));
    assert!(!absent_text.contains("units in use"));
    assert!(!absent.exists() && !queue_dir(&absent).exists() && !mutex_path(&absent).exists());

    // 2. Distinct `file_devices` (bind-mounted lock) vs `dir_devices` (lock directory).
    File::create(&lock).unwrap();
    let unit_over_cap = numbered_path(&lock, UNIT_FILE_KIND, 20);
    let capture_over_cap = numbered_path(&lock, CAPTURE_FILE_KIND, 5);
    let class0 = numbered_path(&lock, CLASS_FILE_KIND, 0);
    fs::write(&unit_over_cap, "24 build").unwrap();
    fs::write(&capture_over_cap, "8").unwrap();
    fs::write(&class0, "none python").unwrap();

    let (st_dev, lock_ino) = real_dev_ino(&lock);
    let (_, u20_ino) = real_dev_ino(&unit_over_cap);
    let (_, g5_ino) = real_dev_ino(&capture_over_cap);
    let (_, c0_ino) = real_dev_ino(&class0);
    let dir_mount = if st_dev != DeviceId::new(0, 253) {
        DeviceId::new(0, 253)
    } else {
        DeviceId::new(0, 251)
    };
    let file_mount = if st_dev != DeviceId::new(0, 252) {
        DeviceId::new(0, 252)
    } else {
        DeviceId::new(0, 250)
    };
    assert_ne!(st_dev, FOREIGN);
    assert_ne!(dir_mount, file_mount);

    let proc = SyntheticProc::new(&base, synthetic_pid_base(), &base, dir_mount);
    proc.write_mountinfo(&[(30, dir_mount, &base), (31, file_mount, &lock)]);

    let held = vec![
        // Foreign device and dir-only mount rejected on main lock; file_mount accepted.
        held_lock(
            Some(501),
            FOREIGN,
            lock_ino,
            LockMode::Write,
            LockSource::ProcLocks,
        ),
        held_lock(
            Some(502),
            dir_mount,
            lock_ino,
            LockMode::Write,
            LockSource::ProcLocks,
        ),
        held_lock(
            Some(503),
            file_mount,
            lock_ino,
            LockMode::Read,
            LockSource::ProcLocks,
        ),
        // Foreign device and file-only mount rejected on numbered sibling files.
        held_lock(
            Some(503),
            FOREIGN,
            u20_ino,
            LockMode::Write,
            LockSource::ProcLocks,
        ),
        held_lock(
            Some(503),
            file_mount,
            c0_ino,
            LockMode::Write,
            LockSource::ProcLocks,
        ),
        // st_dev on main + dir_mount on out-of-cap unit20 (`24 build`) & capture5 (`8`) accepted.
        held_lock(
            Some(504),
            st_dev,
            lock_ino,
            LockMode::Read,
            LockSource::ProcLocks,
        ),
        held_lock(
            Some(504),
            dir_mount,
            u20_ino,
            LockMode::Write,
            LockSource::ProcLocks,
        ),
        held_lock(
            Some(505),
            st_dev,
            lock_ino,
            LockMode::Read,
            LockSource::ProcLocks,
        ),
        held_lock(
            Some(505),
            dir_mount,
            g5_ino,
            LockMode::Write,
            LockSource::ProcLocks,
        ),
    ];
    let classified = classify(&proc.env(), &lock, &held).unwrap();
    assert_eq!(
        classified,
        Sample {
            owners: vec![
                LockOwner::new(503, "shared"),
                LockOwner::new(504, "build"),
                LockOwner::new(505, "capture"),
            ],
            units: 1,
        }
    );

    // Budgeted `describe_with` still reports out-of-cap holders and unit count honestly.
    let mut cap_out = Vec::new();
    describe_with(
        &mut cap_out,
        &StatusRequest {
            env: proc.env(),
            path: lock,
            cap: 3,
            budget: Some(16),
        },
        &AtomicBool::new(false),
        |_, _, _| Ok(classified),
    )
    .unwrap();
    let cap_text = String::from_utf8(cap_out).unwrap();
    assert!(
        cap_text.contains(
            "(capture slots: 3; budget: 16 units of 512 MB; units per holder: capture 1, build 7, extension 12, python 3, pack 1)"
        ),
        "{cap_text}"
    );
    assert!(cap_text.contains("units in use: 1 of 16\n"), "{cap_text}");
    assert!(cap_text.contains("  504 build: ?\n"), "{cap_text}");
    assert!(cap_text.contains("  505 capture: ?\n"), "{cap_text}");

    // 3. Live unit files + foreign-device line on a free unit file's inode (and st_dev control).
    let live_tmp = scratch_dir("status-foreign-unit");
    let live_base = fs::canonicalize(live_tmp.path()).unwrap();
    let live_lock = live_base.join("continuation-heavy.lock");
    File::create(&live_lock).unwrap();
    let held_units = take_files(
        &live_lock,
        ResourceKind::BudgetUnit,
        3,
        16,
        Some(LockClass::Capture),
    )
    .unwrap()
    .expect("3 units available");
    let free_unit = numbered_path(&live_lock, UNIT_FILE_KIND, 3);
    File::create(&free_unit).unwrap();
    let (live_dev, free_ino) = real_dev_ino(&free_unit);
    assert_ne!(live_dev, FOREIGN);

    let fake_locks = live_base.join("proc-locks");
    let live_proc = ProcEnv::live().with_proc_locks(&fake_locks);
    fs::write(
        &fake_locks,
        format!(
            "{}\n",
            lock_line(99, false, Some(std::process::id()), FOREIGN, free_ino)
        ),
    )
    .unwrap();
    assert_eq!(
        sample(&live_proc, &live_lock, ProcLocksRead::Always)
            .unwrap()
            .units,
        3
    );

    fs::write(
        &fake_locks,
        format!(
            "{}\n",
            lock_line(99, false, Some(std::process::id()), live_dev, free_ino)
        ),
    )
    .unwrap();
    assert_eq!(
        sample(&live_proc, &live_lock, ProcLocksRead::Always)
            .unwrap()
            .units,
        4
    );
    drop(held_units);
}

#[test]
fn old_protocol_and_mixed_versions_classify_and_count_accurately() {
    let tmp = scratch_dir("status-old-protocol");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    File::create(&lock).unwrap();

    let capture0 = numbered_path(&lock, CAPTURE_FILE_KIND, 0);
    let unit0 = numbered_path(&lock, UNIT_FILE_KIND, 0);
    let unit1 = numbered_path(&lock, UNIT_FILE_KIND, 1);
    let unit2 = numbered_path(&lock, UNIT_FILE_KIND, 2);
    let unit3 = numbered_path(&lock, UNIT_FILE_KIND, 3);
    let unit4 = numbered_path(&lock, UNIT_FILE_KIND, 4);
    let class0 = numbered_path(&lock, CLASS_FILE_KIND, 0);
    let class1 = numbered_path(&lock, CLASS_FILE_KIND, 1);
    let class2 = numbered_path(&lock, CLASS_FILE_KIND, 2);

    fs::write(&capture0, "3").unwrap();
    // Old protocol: unit files with numeric cap only (no class token).
    fs::write(&unit0, "16").unwrap();
    fs::write(&unit1, "16").unwrap();
    // Mixed version: labelled unit + unlabelled second unit for same holder.
    fs::write(&unit2, "16 build").unwrap();
    fs::write(&unit3, "16").unwrap();
    // Future/unknown class token in unit file.
    fs::write(&unit4, "16 future_class").unwrap();
    // Mixed unbudgeted class file alongside budgeted units.
    fs::write(&class0, "none extension").unwrap();
    // Invalid `exclusive` class token on LOCK_SH holder must not spoof `exclusive`.
    fs::write(&class1, "none exclusive").unwrap();
    // Non-UTF-8 garbage in class file.
    fs::write(&class2, b"\xff\xfe").unwrap();

    let (dev, lock_ino) = real_dev_ino(&lock);
    let (_, g0_ino) = real_dev_ino(&capture0);
    let (_, u0_ino) = real_dev_ino(&unit0);
    let (_, u1_ino) = real_dev_ino(&unit1);
    let (_, u2_ino) = real_dev_ino(&unit2);
    let (_, u3_ino) = real_dev_ino(&unit3);
    let (_, u4_ino) = real_dev_ino(&unit4);
    let (_, c0_ino) = real_dev_ino(&class0);
    let (_, c1_ino) = real_dev_ino(&class1);
    let (_, c2_ino) = real_dev_ino(&class2);
    let proc = SyntheticProc::new(&base, synthetic_pid_base(), &base, dev);

    let mut lines = Vec::new();
    let mut serial = 1usize;
    let mut push = |write: bool, pid: u32, inode: u64| {
        lines.push(lock_line(serial, write, Some(pid), dev, inode));
        serial += 1;
    };
    push(false, 301, lock_ino); // bare LOCK_SH (pre-budget checkout)
    push(false, 302, lock_ino); // old-protocol unit0 ("16") without capture slot -> shared
    push(true, 302, u0_ino);
    push(false, 303, lock_ino); // old-protocol unit1 ("16") + capture0 -> capture
    push(true, 303, g0_ino);
    push(true, 303, u1_ino);
    push(false, 304, lock_ino); // unbudgeted class0 ("none extension") -> extension, 0 units
    push(true, 304, c0_ino);
    push(false, 305, lock_ino); // unit2 ("16 build") + unlabelled unit3 ("16") -> build
    push(true, 305, u2_ino);
    push(true, 305, u3_ino);
    push(false, 306, lock_ino); // unknown future class token in unit4 -> shared
    push(true, 306, u4_ino);
    push(false, 307, lock_ino); // invalid "none exclusive" class file on LOCK_SH -> shared
    push(true, 307, c1_ino);
    push(false, 308, lock_ino); // non-UTF-8 class file -> shared
    push(true, 308, c2_ino);
    proc.write_proc_locks(&lines);

    let sampled = sample(&proc.env(), &lock, ProcLocksRead::Always).unwrap();
    assert_eq!(
        sampled,
        Sample {
            owners: vec![
                LockOwner::new(301, "shared"),
                LockOwner::new(302, "shared"),
                LockOwner::new(303, "capture"),
                LockOwner::new(304, "extension"),
                LockOwner::new(305, "build"),
                LockOwner::new(306, "shared"),
                LockOwner::new(307, "shared"),
                LockOwner::new(308, "shared"),
            ],
            units: 5,
        }
    );

    // Unbudgeted status omits `units in use` yet still labels budgeted build holder.
    let mut unbudgeted_out = Vec::new();
    describe_with(
        &mut unbudgeted_out,
        &StatusRequest {
            env: proc.env(),
            path: lock.clone(),
            cap: 3,
            budget: None,
        },
        &AtomicBool::new(false),
        sample,
    )
    .unwrap();
    let unbudgeted_text = String::from_utf8(unbudgeted_out).unwrap();
    assert!(!unbudgeted_text.contains("units in use"));
    assert!(unbudgeted_text.contains("  304 extension: ?\n"));
    assert!(unbudgeted_text.contains("  305 build: ?\n"));

    // Budgeted status counts only `.unitN` holders (5), never `.classN`.
    let mut budgeted_out = Vec::new();
    describe_with(
        &mut budgeted_out,
        &StatusRequest {
            env: proc.env(),
            path: lock,
            cap: 3,
            budget: Some(16),
        },
        &AtomicBool::new(false),
        sample,
    )
    .unwrap();
    let budgeted_text = String::from_utf8(budgeted_out).unwrap();
    assert!(budgeted_text.contains("units in use: 5 of 16\n"));
    assert!(budgeted_text.contains("  304 extension: ?\n"));
    assert!(budgeted_text.contains("  305 build: ?\n"));
}

#[test]
fn missing_and_adverse_process_metadata_degrades_gracefully() {
    let tmp = scratch_dir("status-metadata");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    File::create(&lock).unwrap();
    let (dev, lock_ino) = real_dev_ino(&lock);

    let pid_base = synthetic_pid_base();
    let p_full = pid_base + 1;
    let p_no_stat = pid_base + 2;
    let p_no_cmd = pid_base + 3;
    let p_vanished = pid_base + 4;
    let p_empty_cmd = pid_base + 5;
    let p_adverse = pid_base + 6;
    let proc = SyntheticProc::new(&base, pid_base, &base, dev);

    proc.set_stat(p_full, "cargo", 1, 90_000);
    proc.set_cmdline(p_full, b"cargo\0test\0--workspace\0");
    proc.set_cmdline(p_no_stat, b"python3\0-m\0unittest\0");
    proc.set_stat(p_no_cmd, "capture", 1, 95_000);
    // p_vanished has neither stat nor cmdline.
    proc.set_cmdline(p_empty_cmd, b"\0\0");
    let mut adverse_cmd = b"tool\0line1\nline2\tbad\xff\0".to_vec();
    adverse_cmd.extend(std::iter::repeat_n(b'a', 200));
    proc.set_stat(p_adverse, "tool", 1, 99_000);
    proc.set_cmdline(p_adverse, &adverse_cmd);

    let all_pids = [
        p_full,
        p_no_stat,
        p_no_cmd,
        p_vanished,
        p_empty_cmd,
        p_adverse,
    ];
    let lines: Vec<String> = all_pids
        .iter()
        .enumerate()
        .map(|(i, &pid)| lock_line(i + 1, false, Some(pid), dev, lock_ino))
        .collect();
    proc.write_proc_locks(&lines);

    let observed = holders_in(&proc.env(), &lock).unwrap();
    assert_eq!(observed.len(), all_pids.len());
    assert_eq!(
        observed[0],
        HolderObservation::new(
            p_full,
            "shared",
            Some(Duration::from_secs(100)),
            "cargo test --workspace"
        )
    );
    assert_eq!(
        observed[1],
        HolderObservation::new(p_no_stat, "shared", None, "python3 -m unittest")
    );
    assert_eq!(
        observed[2],
        HolderObservation::new(p_no_cmd, "shared", Some(Duration::from_secs(50)), "?")
    );
    assert_eq!(
        observed[3],
        HolderObservation::new(p_vanished, "shared", None, "?")
    );
    assert_eq!(
        observed[4],
        HolderObservation::new(p_empty_cmd, "shared", None, "?")
    );
    assert_eq!(observed[5].pid, p_adverse);
    assert_eq!(observed[5].age, Some(Duration::from_secs(10)));
    assert_eq!(observed[5].command.chars().count(), DEFAULT_COMMAND_CHARS);
    assert!(!observed[5].command.contains('\n') && !observed[5].command.contains('\t'));
    assert!(
        observed[5]
            .command
            .starts_with("tool line1 line2 bad\u{FFFD} ")
    );

    // Live waiter whose PID has no synthetic cmdline still renders cleanly as `?`,
    // and adverse multi-line holder cmdlines stay single-line in `status`.
    let queue = Queue::open(&lock).unwrap();
    let entry = {
        let mut locked = queue.lock().unwrap();
        locked
            .join(QueueRank::Priority, LockClass::Build, &[])
            .unwrap()
    };
    let waiter_pid = entry.info().pid;

    let mut status_out = Vec::new();
    describe_with(
        &mut status_out,
        &StatusRequest {
            env: proc.env(),
            path: lock,
            cap: 3,
            budget: None,
        },
        &AtomicBool::new(false),
        sample,
    )
    .unwrap();
    queue.leave(entry).unwrap();

    let text = String::from_utf8(status_out).unwrap();
    assert!(text.contains(&format!("  {p_full} shared: cargo test --workspace\n")));
    assert!(text.contains(&format!("  {p_no_cmd} shared: ?\n")));
    assert!(text.contains(&format!("  {p_vanished} shared: ?\n")));
    assert!(text.contains(&format!("  {p_empty_cmd} shared: ?\n")));
    let adverse_line = text
        .lines()
        .find(|line| line.starts_with(&format!("  {p_adverse} shared: ")))
        .unwrap_or_else(|| panic!("missing adverse holder line in {text}"));
    assert!(adverse_line.contains("tool line1 line2 bad\u{FFFD} "));
    assert!(
        adverse_line.chars().count() > DEFAULT_COMMAND_CHARS,
        "status prints full sanitized cmdline without wait-line truncation"
    );
    assert!(text.contains(&format!("  {waiter_pid} priority build: ?\n")));
}

#[test]
fn missing_unit_from_proc_locks_recovered_via_fdinfo_on_st_dev_and_mount() {
    let tmp = scratch_dir("status-missing-unit");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    File::create(&lock).unwrap();

    let held = 12usize;
    let units = take_files(
        &lock,
        ResourceKind::BudgetUnit,
        held,
        16,
        Some(LockClass::Build),
    )
    .unwrap()
    .expect("12 units available");
    let (st_dev, _) = real_dev_ino(&base);
    let unit_inodes: Vec<u64> = units.iter().map(|f| f.metadata().unwrap().ino()).collect();
    // On btrfs/ZFS, live fdinfo prints the mount superblock device (distinct from st_dev);
    // reuse it when it differs so live fdinfo matches `dir_devices` on every filesystem.
    let live_dev = ProcEnv::live()
        .fdinfo_locks(&lock)
        .unwrap()
        .into_iter()
        .find(|h| h.inode == unit_inodes[0])
        .expect("live fdinfo sees held unit0")
        .device;
    let mount_dev = if live_dev != st_dev {
        live_dev
    } else if st_dev != DeviceId::new(0, 253) {
        DeviceId::new(0, 253)
    } else {
        DeviceId::new(0, 254)
    };
    assert_ne!(st_dev, FOREIGN);
    assert_ne!(mount_dev, FOREIGN);
    assert_ne!(st_dev, mount_dev);
    let mountinfo = base.join("mountinfo");
    write_mountinfo(&mountinfo, &[(30, mount_dev, &base)]);

    for printed in [st_dev, mount_dev] {
        let mut lines: Vec<String> = unit_inodes[..held - 1]
            .iter()
            .enumerate()
            .map(|(i, &ino)| lock_line(i + 1, true, Some(std::process::id()), printed, ino))
            .collect();
        // Put the missing 12th unit's inode on an unrelated filesystem (must never count).
        lines.push(lock_line(
            held,
            true,
            Some(std::process::id()),
            FOREIGN,
            unit_inodes[held - 1],
        ));
        let proc_locks = base.join(format!("proc-locks-{}-{}", printed.major, printed.minor));
        fs::write(&proc_locks, format!("{}\n", lines.join("\n"))).unwrap();

        let env = ProcEnv::live()
            .with_proc_locks(&proc_locks)
            .with_mountinfo(&mountinfo);
        assert_eq!(
            sample(&env, &lock, ProcLocksRead::Always).unwrap().units,
            held,
            "fdinfo must recover the 12th unit missing from /proc/locks (printed={printed})"
        );

        // Negative control: /proc/locks alone (without fdinfo) sees only 11 units and rejects FOREIGN.
        let proc_only: Vec<HeldLock> = parse_lock_lines(&fs::read(&proc_locks).unwrap(), b"", None)
            .into_iter()
            .map(|p| held_lock(p.lock_pid, p.device, p.inode, p.mode, LockSource::ProcLocks))
            .collect();
        assert_eq!(
            classify(&env, &lock, &proc_only).unwrap().units,
            held - 1,
            "without fdinfo, /proc/locks alone must miss the 12th unit (printed={printed})"
        );
    }
    drop(units);
}

#[test]
fn steady_units_stay_counted_under_concurrent_flock_and_directory_churn() {
    let tmp = scratch_dir("status-live-churn");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lock = base.join("continuation-heavy.lock");
    let main = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .unwrap();
    main.try_lock_shared().unwrap();

    let held = 12usize;
    let units = take_files(
        &lock,
        ResourceKind::BudgetUnit,
        held,
        16,
        Some(LockClass::Build),
    )
    .unwrap()
    .expect("12 units available");

    let stop = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicUsize::new(0));
    let workers = 4usize;
    let mut handles = Vec::with_capacity(workers);
    for worker in 0..workers {
        let dir = base.clone();
        let stop_w = Arc::clone(&stop);
        let ready_w = Arc::clone(&ready);
        handles.push(thread::spawn(move || {
            let paths: Vec<PathBuf> = (0..32)
                .map(|idx| dir.join(format!("churn-{worker}-{idx}")))
                .collect();
            let mut signalled = false;
            let mut round = 0usize;
            while !stop_w.load(Ordering::Acquire) {
                let mut open = Vec::with_capacity(paths.len());
                for path in &paths {
                    if let Ok(file) = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create(true)
                        .truncate(false)
                        .open(path)
                    {
                        let _ = file.try_lock();
                        open.push(file);
                    }
                }
                if !signalled {
                    ready_w.fetch_add(1, Ordering::AcqRel);
                    signalled = true;
                }
                drop(open);
                if round.is_multiple_of(4) {
                    for path in &paths {
                        let _ = fs::remove_file(path);
                    }
                }
                round = round.wrapping_add(1);
            }
        }));
    }
    let churn = ChurnWorkers { stop, handles };

    let start_deadline = Instant::now() + TEST_TIMEOUT;
    while ready.load(Ordering::Acquire) < workers {
        assert!(
            Instant::now() < start_deadline,
            "churn threads did not start in time"
        );
        thread::sleep(Duration::from_millis(5));
    }

    let env = ProcEnv::live();
    let self_pid = std::process::id();
    let sample_deadline = Instant::now() + Duration::from_millis(250);
    let mut reads = 0usize;
    while (Instant::now() < sample_deadline || reads < 10) && reads < 500 {
        let sampled = sample(&env, &lock, ProcLocksRead::Always).unwrap();
        assert_eq!(
            sampled.units, held,
            "steady units dropped during churn on read #{reads}: {sampled:?}"
        );
        assert!(
            sampled
                .owners
                .iter()
                .any(|o| o.pid == self_pid && o.mode == "build"),
            "steady build owner missing during churn on read #{reads}: {sampled:?}"
        );
        reads += 1;
    }

    drop(churn);
    drop(units);
    main.unlock().unwrap();
    drop(main);
}
