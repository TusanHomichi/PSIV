//! Unit, concurrency, and on-disk format tests for heavy-lock admission.

mod budget;

use super::flock::{open_existing_rw, open_or_create_rw, try_lock_exclusive, unlink_if_present};
use super::*;
use psiv_testkit::{TempDir, scratch_dir};
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Barrier, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Serializes subprocess-spawning tests (`fork` + `exec`) away from parallel
/// in-process `flock(2)` unit tests: on Linux, `fork()` duplicates every open
/// fd until `execve()` closes `O_CLOEXEC` descriptors, which would transiently
/// keep another thread's released `flock` alive for milliseconds.
pub(super) fn process_lock() -> &'static RwLock<()> {
    static LOCK: OnceLock<RwLock<()>> = OnceLock::new();
    LOCK.get_or_init(|| RwLock::new(()))
}

pub(super) struct LockFixture {
    _guard: RwLockReadGuard<'static, ()>,
    _dir: TempDir,
    pub lock: PathBuf,
}

impl LockFixture {
    pub(super) fn new(label: &str) -> Self {
        let guard = process_lock().read().unwrap();
        let dir = scratch_dir(label);
        let build = dir.join("build");
        fs::create_dir(&build).unwrap();
        let lock = build.join(HEAVY_LOCK_NAME);
        Self {
            _guard: guard,
            _dir: dir,
            lock,
        }
    }
}

pub(super) struct ExclusiveLockFixture {
    _guard: RwLockWriteGuard<'static, ()>,
    _dir: TempDir,
    pub lock: PathBuf,
}

impl ExclusiveLockFixture {
    pub(super) fn new(label: &str) -> Self {
        let guard = process_lock().write().unwrap();
        let dir = scratch_dir(label);
        let build = dir.join("build");
        fs::create_dir(&build).unwrap();
        let lock = build.join(HEAVY_LOCK_NAME);
        Self {
            _guard: guard,
            _dir: dir,
            lock,
        }
    }
}

pub(super) fn held_numbered_files(lock: &Path, kind: &str) -> Vec<String> {
    let parent = lock.parent().unwrap();
    let lock_name = lock.file_name().unwrap();
    let mut held = Vec::new();
    for entry in fs::read_dir(parent).unwrap() {
        let entry = entry.unwrap();
        let file_name = entry.file_name();
        if parse_numbered_index(lock_name, kind, &file_name).is_none() {
            continue;
        }
        let file = open_existing_rw(&entry.path()).unwrap();
        if !try_lock_exclusive(&file).unwrap() {
            held.push(file_name.to_string_lossy().into_owned());
        }
    }
    held.sort();
    held
}

pub(super) fn is_lock_free_exclusive(lock: &Path) -> bool {
    let file = open_or_create_rw(lock).unwrap();
    try_lock_exclusive(&file).unwrap()
}

pub(super) fn queue_names(lock: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(queue_dir(lock))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

pub(super) fn expect_owned(admission: Admission) -> Grant {
    match admission {
        Admission::Owned(grant) => grant,
        Admission::Waiting(_, pos) => panic!("expected immediate ownership, got waiting {pos:?}"),
    }
}

pub(super) fn expect_waiting(admission: Admission) -> (Waiter, QueuePosition) {
    match admission {
        Admission::Waiting(waiter, pos) => (waiter, pos),
        Admission::Owned(grant) => panic!("expected waiting, got owned {:?}", grant.lock_class()),
    }
}

#[test]
fn config_parsing_godot_slots_and_lock_units_validation() {
    assert_eq!(parse_godot_slots(None).unwrap(), DEFAULT_GODOT_SLOTS);
    assert_eq!(parse_godot_slots(Some("")).unwrap(), DEFAULT_GODOT_SLOTS);
    assert_eq!(parse_godot_slots(Some("4")).unwrap(), 4);
    assert!(parse_godot_slots(Some("0")).is_err());
    assert!(parse_godot_slots(Some("-2")).is_err());
    assert!(parse_godot_slots(Some("abc")).is_err());

    assert_eq!(parse_lock_units(None).unwrap(), None);
    assert_eq!(parse_lock_units(Some("")).unwrap(), None);
    assert_eq!(
        parse_lock_units(Some(&MAX_CLASS_UNITS.to_string())).unwrap(),
        Some(MAX_CLASS_UNITS)
    );
    assert!(parse_lock_units(Some(&(MAX_CLASS_UNITS - 1).to_string())).is_err());
    assert!(parse_lock_units(Some("bad")).is_err());

    for class in LockClass::ALL {
        assert_eq!(LockClass::from_str(class.as_str()).unwrap(), class);
    }
    assert!(LockClass::from_str("unknown").is_err());

    // Validated Need enforces slot bounds and budget fit.
    assert!(Need::validated(LockClass::Godot, 0, 3, Some(16)).is_err());
    assert!(Need::validated(LockClass::Godot, 4, 3, Some(16)).is_err());
    assert!(Need::validated(LockClass::Godot, 13, 13, Some(12)).is_err());
    let valid = Need::validated(LockClass::Godot, 2, 3, Some(16)).unwrap();
    assert_eq!(valid.slots, 2);
    assert_eq!(valid.units, 2);
    assert_eq!(valid.granted_slots(), 2);
    assert_eq!(
        Need::validated(LockClass::Exclusive, 1, 4, Some(16))
            .unwrap()
            .granted_slots(),
        4
    );
}

#[test]
fn class_units_match_sizing_formula() {
    // Hand-computed from docs/DEVELOPMENT.md: ceil(peak / (0.85 * 512)).
    let ceiling_units = |peak_mb: usize| -> usize {
        let num = peak_mb * 100;
        let den = 85 * UNIT_MB;
        num.div_ceil(den)
    };
    assert_eq!(ceiling_units(4_979), 12);
    assert_eq!(LockClass::Extension.units_per_holder(), Some(12));
    assert_eq!(ceiling_units(2_964), 7);
    assert_eq!(LockClass::Build.units_per_holder(), Some(7));
    assert_eq!(ceiling_units(1_256), 3);
    assert_eq!(LockClass::Python.units_per_holder(), Some(3));
    assert_eq!(ceiling_units(418), 1);
    assert_eq!(LockClass::Godot.units_per_holder(), Some(1));
    assert_eq!(ceiling_units(129), 1);
    assert_eq!(LockClass::Pack.units_per_holder(), Some(1));
    assert_eq!(LockClass::Exclusive.units_per_holder(), None);
}

#[test]
fn stray_files_in_queue_dir_are_ignored_and_kept() {
    let fx = LockFixture::new("adm-stray");
    let queue = Queue::open(&fx.lock).unwrap();
    let strays = [
        "0-000000000001-1-unknown",
        "0-000001-1-exclusive",
        "1-abc",
        "3-000000000001-1-exclusive",
        "notes.txt",
    ];
    for stray in strays {
        fs::write(queue.dir().join(stray), "not a waiter\n").unwrap();
    }
    let need = Need::of(LockClass::Exclusive, 1, 3, None);
    let holder = expect_owned(
        try_own_or_wait(
            &fx.lock,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    let (waiter, pos) = expect_waiting(
        try_own_or_wait(
            &fx.lock,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    assert!(pos.is_head());
    holder.release();
    let grant = match waiter.retry(HolderObservation::default()).unwrap() {
        RetryOutcome::Owned(grant) => grant,
        RetryOutcome::Waiting(_, pos) => panic!("expected grant, got waiting {pos:?}"),
    };
    grant.release();
    assert_eq!(queue_names(&fx.lock), strays);
}

#[test]
fn entry_removed_during_scan_is_not_an_error() {
    let fx = LockFixture::new("adm-scan-race");
    let queue = Queue::open(&fx.lock).unwrap();
    let dead = queue.dir().join("1-000000000001-999999-exclusive");
    fs::write(&dead, "").unwrap();
    let mut locked = queue.lock().unwrap();
    let live = locked
        .entries_with_unlink(|path| {
            // Simulate a concurrent remover winning the unlink race first.
            fs::remove_file(path)?;
            unlink_if_present(path)
        })
        .unwrap();
    assert!(live.is_empty());
    assert!(!dead.exists());

    // Negative control: a real unlink error (non-NotFound) is not swallowed.
    fs::write(&dead, "").unwrap();
    let err = locked
        .entries_with_unlink(|_| Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied")))
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn priority_waiter_acquires_before_earlier_normal_waiter_and_fifo_without_priority() {
    let run_order = |second_rank: QueueRank| -> Vec<&'static str> {
        let fx = LockFixture::new("adm-priority");
        let need = Need::of(LockClass::Exclusive, 1, 3, None);
        let holder = expect_owned(
            try_own_or_wait(
                &fx.lock,
                need,
                QueueRank::Normal,
                HolderObservation::default(),
            )
            .unwrap(),
        );
        let (first, pos1) = expect_waiting(
            try_own_or_wait(
                &fx.lock,
                need,
                QueueRank::Normal,
                HolderObservation::default(),
            )
            .unwrap(),
        );
        assert_eq!(
            pos1,
            QueuePosition {
                ahead: 0,
                priority_ahead: 0,
                gate_ahead: 0
            }
        );
        let (second, _) = expect_waiting(
            try_own_or_wait(&fx.lock, need, second_rank, HolderObservation::default()).unwrap(),
        );
        holder.release();
        let mut order = Vec::new();
        let mut first_opt = Some(first);
        let mut second_opt = Some(second);
        while first_opt.is_some() || second_opt.is_some() {
            if let Some(w) = first_opt.take() {
                match w.retry(HolderObservation::default()).unwrap() {
                    RetryOutcome::Owned(g) => {
                        order.push("first");
                        g.release();
                    }
                    RetryOutcome::Waiting(w, _) => first_opt = Some(w),
                }
            }
            if let Some(w) = second_opt.take() {
                match w.retry(HolderObservation::default()).unwrap() {
                    RetryOutcome::Owned(g) => {
                        order.push("second");
                        g.release();
                    }
                    RetryOutcome::Waiting(w, _) => second_opt = Some(w),
                }
            }
        }
        order
    };

    assert_eq!(run_order(QueueRank::Priority), vec!["second", "first"]);
    // Negative control: without priority, arrival order (FIFO) holds.
    assert_eq!(run_order(QueueRank::Normal), vec!["first", "second"]);
}

#[test]
fn gate_rank_overtakes_priority_and_normal_and_counts_accurately() {
    let run_order = |third_rank: QueueRank| -> (Vec<&'static str>, QueuePosition) {
        let fx = LockFixture::new("adm-gate-rank");
        let need = Need::of(LockClass::Exclusive, 1, 3, None);
        let holder = expect_owned(
            try_own_or_wait(
                &fx.lock,
                need,
                QueueRank::Normal,
                HolderObservation::default(),
            )
            .unwrap(),
        );
        let (first, _) = expect_waiting(
            try_own_or_wait(
                &fx.lock,
                need,
                QueueRank::Normal,
                HolderObservation::default(),
            )
            .unwrap(),
        );
        let (second, _) = expect_waiting(
            try_own_or_wait(
                &fx.lock,
                need,
                QueueRank::Priority,
                HolderObservation::default(),
            )
            .unwrap(),
        );
        let (third, third_pos) = expect_waiting(
            try_own_or_wait(&fx.lock, need, third_rank, HolderObservation::default()).unwrap(),
        );
        // Check first waiter sees both priority and gate counts when retrying.
        let (first, first_pos) = match first.retry(HolderObservation::default()).unwrap() {
            RetryOutcome::Waiting(w, p) => (w, p),
            RetryOutcome::Owned(_) => panic!("holder still owns lock"),
        };
        if third_rank == QueueRank::Gate {
            assert_eq!(
                first_pos,
                QueuePosition {
                    ahead: 2,
                    priority_ahead: 1,
                    gate_ahead: 1
                }
            );
        } else {
            assert_eq!(
                first_pos,
                QueuePosition {
                    ahead: 1,
                    priority_ahead: 1,
                    gate_ahead: 0
                }
            );
        }
        holder.release();
        let mut order = Vec::new();
        let mut slots: [Option<(&'static str, Waiter)>; 3] = [
            Some(("first", first)),
            Some(("second", second)),
            Some(("third", third)),
        ];
        while slots.iter().any(Option::is_some) {
            for slot in &mut slots {
                if let Some((name, waiter)) = slot.take() {
                    match waiter.retry(HolderObservation::default()).unwrap() {
                        RetryOutcome::Owned(grant) => {
                            order.push(name);
                            grant.release();
                        }
                        RetryOutcome::Waiting(waiter, _) => *slot = Some((name, waiter)),
                    }
                }
            }
        }
        (order, third_pos)
    };

    let (gate_order, gate_pos) = run_order(QueueRank::Gate);
    assert_eq!(gate_order, vec!["third", "second", "first"]);
    assert_eq!(
        gate_pos,
        QueuePosition {
            ahead: 0,
            priority_ahead: 0,
            gate_ahead: 0
        }
    );

    // Negative control: normal rank stays behind earlier priority and normal waiters.
    let (normal_order, normal_pos) = run_order(QueueRank::Normal);
    assert_eq!(normal_order, vec!["second", "first", "third"]);
    assert_eq!(
        normal_pos,
        QueuePosition {
            ahead: 2,
            priority_ahead: 1,
            gate_ahead: 0
        }
    );
}

#[test]
fn dead_waiter_entry_is_pruned_and_does_not_block_queue() {
    let fx = LockFixture::new("adm-dead-waiter");
    let need = Need::of(LockClass::Exclusive, 1, 3, None);
    let holder = expect_owned(
        try_own_or_wait(
            &fx.lock,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    // Create an unlocked queue file simulating a SIGKILL'd waiter whose flock
    // was released by the kernel without unlinking its entry.
    let queue = Queue::open(&fx.lock).unwrap();
    let dead_name =
        QueueEntryInfo::format_name(QueueRank::Priority, 1, 999_999, LockClass::Exclusive).unwrap();
    fs::write(queue.dir().join(&dead_name), "").unwrap();

    let (alive, pos) = expect_waiting(
        try_own_or_wait(
            &fx.lock,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    assert_eq!(pos.ahead, 0, "dead priority waiter must be pruned");
    assert!(!queue.dir().join(&dead_name).exists());
    holder.release();
    let grant = match alive.retry(HolderObservation::default()).unwrap() {
        RetryOutcome::Owned(grant) => grant,
        RetryOutcome::Waiting(_, pos) => panic!("expected grant, got {pos:?}"),
    };
    grant.release();
}

#[test]
fn raw_shared_descriptor_refuses_even_compatible_shared_acquisition() {
    let fx = LockFixture::new("adm-raw-shared");
    let held = open_or_create_rw(&fx.lock).unwrap();
    held.try_lock_shared().unwrap();
    let need = Need::of(LockClass::Build, 1, 3, None);
    let initial = HolderObservation {
        held_by_self: true,
        raw_flock_parent: None,
    };
    let err = try_own_or_wait(&fx.lock, need, QueueRank::Normal, initial).unwrap_err();
    assert!(matches!(err, AdmissionError::HeldByParent(pid) if pid == std::process::id()));
    assert!(!queue_dir(&fx.lock).exists());
    drop(held);
    drop(expect_owned(
        try_own_or_wait(
            &fx.lock,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    ));
}

#[test]
fn aborted_wait_leaves_queue_under_mutex_and_observations_refuse_cleanly() {
    let fx = LockFixture::new("adm-abort-mutex");
    let need = Need::of(LockClass::Exclusive, 1, 3, None);
    let holder = expect_owned(
        try_own_or_wait(
            &fx.lock,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );

    // `held_by_self` refuses without creating a queue entry.
    let err = try_own_or_wait(
        &fx.lock,
        need,
        QueueRank::Normal,
        HolderObservation {
            held_by_self: true,
            raw_flock_parent: None,
        },
    )
    .unwrap_err();
    assert!(matches!(err, AdmissionError::HeldByParent(pid) if pid == std::process::id()));
    assert!(queue_names(&fx.lock).is_empty());

    // `raw_flock_parent` on initial call refuses without joining.
    let err = try_own_or_wait(
        &fx.lock,
        need,
        QueueRank::Normal,
        HolderObservation {
            held_by_self: false,
            raw_flock_parent: Some(4242),
        },
    )
    .unwrap_err();
    assert!(matches!(err, AdmissionError::HeldByParent(4242)));
    assert!(queue_names(&fx.lock).is_empty());

    // `raw_flock_parent` discovered during retry leaves queue cleanly.
    let (waiter, _) = expect_waiting(
        try_own_or_wait(
            &fx.lock,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    assert_eq!(queue_names(&fx.lock).len(), 1);
    let err = waiter
        .retry(HolderObservation {
            held_by_self: false,
            raw_flock_parent: Some(7777),
        })
        .unwrap_err();
    assert!(matches!(err, AdmissionError::HeldByParent(7777)));
    assert!(queue_names(&fx.lock).is_empty());

    // Explicit `release()` waits for `<lock>.mutex` before unlinking.
    let (waiter, _) = expect_waiting(
        try_own_or_wait(
            &fx.lock,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    let entry_path = queue_dir(&fx.lock).join(&waiter.entry().name);
    let queue = Queue::open(&fx.lock).unwrap();
    let locked = queue.lock().unwrap();
    let released = Arc::new(Mutex::new(false));
    let released_flag = Arc::clone(&released);
    let thread = thread::spawn(move || {
        waiter.release().unwrap();
        *released_flag.lock().unwrap() = true;
    });
    thread::sleep(Duration::from_millis(50));
    assert!(
        !*released.lock().unwrap() && entry_path.exists(),
        "release must block on <lock>.mutex instead of unlinking outside it"
    );
    drop(locked);
    thread.join().unwrap();
    assert!(*released.lock().unwrap());
    assert!(queue_names(&fx.lock).is_empty());
    holder.release();
}

#[test]
fn retry_with_head_lock_handles_busy_displaced_owned_and_mismatch() {
    let fx = LockFixture::new("adm-head-lock");
    let budget = Some(16);
    let ext_need = Need::of(LockClass::Extension, 1, 3, budget);
    let build_need = Need::of(LockClass::Build, 1, 3, budget);

    // Hold 7 units (build) so extension (12 units) fits main LOCK_SH but not budget.
    let build_holder = expect_owned(
        try_own_or_wait(
            &fx.lock,
            build_need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    let (ext_waiter, pos) = expect_waiting(
        try_own_or_wait(
            &fx.lock,
            ext_need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    assert!(pos.is_head());

    // Simulate an external head blocker acquiring LOCK_SH on main.
    let main = open_or_create_rw(&fx.lock).unwrap();
    main.try_lock_shared().unwrap();
    let (ext_waiter, main) = match ext_waiter
        .retry_with_head_lock(HolderObservation::default(), main)
        .unwrap()
    {
        HeadRetryOutcome::ResourcesBusy {
            waiter,
            position,
            main,
        } => {
            assert!(position.is_head());
            (waiter, main)
        }
        other => panic!("expected ResourcesBusy, got {other:?}"),
    };

    // Priority exclusive waiter arrives -> ext_waiter is displaced and drops `main`.
    let (prio_waiter, prio_pos) = expect_waiting(
        try_own_or_wait(
            &fx.lock,
            Need::of(LockClass::Exclusive, 1, 3, budget),
            QueueRank::Priority,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    assert!(prio_pos.is_head());
    let ext_waiter = match ext_waiter
        .retry_with_head_lock(HolderObservation::default(), main)
        .unwrap()
    {
        HeadRetryOutcome::Displaced(waiter, pos) => {
            assert_eq!(pos.ahead, 1);
            assert_eq!(pos.priority_ahead, 1);
            waiter
        }
        other => panic!("expected Displaced, got {other:?}"),
    };

    // Release build_holder -> priority exclusive waiter acquires cleanly (proving `main` was dropped).
    build_holder.release();
    let prio_grant = match prio_waiter.retry(HolderObservation::default()).unwrap() {
        RetryOutcome::Owned(grant) => grant,
        RetryOutcome::Waiting(_, pos) => panic!("expected priority grant, got {pos:?}"),
    };
    prio_grant.release();

    // Now ext_waiter is head again and acquires with its head lock.
    let main = open_or_create_rw(&fx.lock).unwrap();
    main.try_lock_shared().unwrap();
    let ext_grant = match ext_waiter
        .retry_with_head_lock(HolderObservation::default(), main)
        .unwrap()
    {
        HeadRetryOutcome::Owned(grant) => grant,
        other => panic!("expected Owned, got {other:?}"),
    };
    assert_eq!(ext_grant.units(), 12);
    assert!(queue_names(&fx.lock).is_empty());

    // Mismatch while holding head lock drops `main` and leaves queue.
    let bad_godot = Need::of(LockClass::Godot, 1, 3, Some(20));
    ext_grant.release();
    let excl = expect_owned(
        try_own_or_wait(
            &fx.lock,
            Need::of(LockClass::Exclusive, 1, 3, budget),
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    let (bad_waiter, _) = expect_waiting(
        try_own_or_wait(
            &fx.lock,
            bad_godot,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    excl.release();
    // Hold 1 unit under budget 16 so bad_godot (budget 20) hits CapMismatch.
    let foreign = take_files(
        &fx.lock,
        ResourceKind::BudgetUnit,
        1,
        16,
        Some(LockClass::Build),
    )
    .unwrap()
    .unwrap();
    let main = open_or_create_rw(&fx.lock).unwrap();
    main.try_lock_shared().unwrap();
    let err = bad_waiter
        .retry_with_head_lock(HolderObservation::default(), main)
        .unwrap_err();
    assert!(matches!(err, AdmissionError::CapMismatch(_)));
    assert!(queue_names(&fx.lock).is_empty());
    assert!(
        is_lock_free_exclusive(&fx.lock),
        "main lock must be released on CapMismatch"
    );
    drop(foreign);
}

#[test]
fn on_disk_flock_fdinfo_and_filename_compatibility() {
    let fx = LockFixture::new("adm-ondisk");
    let budget = Some(16);
    let godot = expect_owned(
        try_own_or_wait(
            &fx.lock,
            Need::of(LockClass::Godot, 1, 3, budget),
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    // Verify kernel lock lines in /proc/self/fdinfo/<fd> match flock(2) READ/WRITE.
    let main_info = fs::read_to_string(format!(
        "/proc/self/fdinfo/{}",
        godot.main_file().as_raw_fd()
    ))
    .unwrap();
    assert!(
        main_info.lines().any(|line| {
            line.contains("FLOCK") && line.contains("ADVISORY") && line.contains("READ")
        }),
        "expected shared flock in fdinfo, got:\n{main_info}"
    );
    let slot_fd = godot.resources().slots()[0].as_raw_fd();
    let slot_info = fs::read_to_string(format!("/proc/self/fdinfo/{slot_fd}")).unwrap();
    assert!(
        slot_info.lines().any(|line| {
            line.contains("FLOCK") && line.contains("ADVISORY") && line.contains("WRITE")
        }),
        "expected exclusive flock on slot in fdinfo, got:\n{slot_info}"
    );
    // Verify exact slot and unit file payloads and headers.
    let slot_path = numbered_path(&fx.lock, GODOT_FILE_KIND, 0);
    let unit_path = numbered_path(&fx.lock, UNIT_FILE_KIND, 0);
    assert_eq!(fs::read_to_string(&slot_path).unwrap(), "3");
    assert_eq!(fs::read_to_string(&unit_path).unwrap(), "16 godot");
    assert_eq!(
        read_recorded(&slot_path).unwrap(),
        RecordedFile::Slot { cap: 3 }
    );
    assert_eq!(
        read_recorded(&unit_path).unwrap(),
        RecordedFile::Unit {
            cap: 16,
            class: LockClass::Godot
        }
    );
    // Queue entry uses `<rank>-<seq:012>-<pid>-<class>`.
    let (waiter, _) = expect_waiting(
        try_own_or_wait(
            &fx.lock,
            Need::of(LockClass::Exclusive, 1, 3, budget),
            QueueRank::Gate,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    let expected = format!("0-000000000001-{}-exclusive", std::process::id());
    assert_eq!(waiter.entry().name, expected);
    assert_eq!(QueueEntryInfo::parse(&expected).unwrap(), *waiter.entry());
    waiter.release().unwrap();
    godot.release();
}

#[test]
fn concurrent_threads_respect_budget_exclusivity_and_clean_queue() {
    let fx = LockFixture::new("adm-threads");
    let budget = 16usize;
    let lock = Arc::new(fx.lock.clone());
    let active_units = Arc::new(Mutex::new((0usize, false)));
    let max_seen_units = Arc::new(Mutex::new(0usize));
    let barrier = Arc::new(Barrier::new(6));

    let specs = [
        (LockClass::Build, QueueRank::Normal),
        (LockClass::Build, QueueRank::Normal),
        (LockClass::Godot, QueueRank::Normal),
        (LockClass::Python, QueueRank::Priority),
        (LockClass::Exclusive, QueueRank::Gate),
        (LockClass::Pack, QueueRank::Normal),
    ];

    let handles: Vec<_> = specs
        .into_iter()
        .map(|(class, rank)| {
            let lock = Arc::clone(&lock);
            let active = Arc::clone(&active_units);
            let max_seen = Arc::clone(&max_seen_units);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                let need = Need::validated(class, 1, 3, Some(budget)).unwrap();
                barrier.wait();
                let deadline = Instant::now() + Duration::from_secs(10);
                let grant = match try_own_or_wait(&*lock, need, rank, HolderObservation::default())
                    .unwrap()
                {
                    Admission::Owned(g) => g,
                    Admission::Waiting(mut w, _) => loop {
                        assert!(Instant::now() < deadline, "timed out waiting for {class}");
                        match w.retry(HolderObservation::default()).unwrap() {
                            RetryOutcome::Owned(g) => break g,
                            RetryOutcome::Waiting(next, _) => {
                                w = next;
                                thread::sleep(Duration::from_millis(5));
                            }
                        }
                    },
                };
                {
                    let mut guard = active.lock().unwrap();
                    if class.is_exclusive() {
                        assert_eq!(guard.0, 0, "exclusive overlapped shared units");
                        assert!(!guard.1, "two exclusives overlapped");
                        guard.1 = true;
                    } else {
                        assert!(!guard.1, "shared overlapped exclusive");
                        guard.0 += need.units;
                        assert!(guard.0 <= budget, "units {} exceeded {budget}", guard.0);
                        let mut max_guard = max_seen.lock().unwrap();
                        *max_guard = (*max_guard).max(guard.0);
                    }
                }
                thread::sleep(Duration::from_millis(15));
                {
                    let mut guard = active.lock().unwrap();
                    if class.is_exclusive() {
                        guard.1 = false;
                    } else {
                        guard.0 -= need.units;
                    }
                }
                grant.release();
            })
        })
        .collect();

    for handle in handles {
        handle.join().unwrap();
    }
    assert!(*max_seen_units.lock().unwrap() <= budget);
    assert!(queue_names(&fx.lock).is_empty());
    assert!(is_lock_free_exclusive(&fx.lock));
    assert!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).is_empty());
    assert!(held_numbered_files(&fx.lock, GODOT_FILE_KIND).is_empty());
}

/// Helper used by `budget::killed_holder_units_return` when re-exec'd as a child
/// process that holds a grant until killed with `SIGKILL`.
#[test]
fn killed_holder_helper_entrypoint() {
    const ENV_LOCK: &str = "PSIV_ADMISSION_TEST_KILL_LOCK";
    let Ok(lock_path) = std::env::var(ENV_LOCK) else {
        return;
    };
    let ready_path = PathBuf::from(std::env::var("PSIV_ADMISSION_TEST_KILL_READY").unwrap());
    let need = Need::validated(LockClass::Extension, 1, 3, Some(MAX_CLASS_UNITS)).unwrap();
    let _grant = expect_owned(
        try_own_or_wait(
            &lock_path,
            need,
            QueueRank::Normal,
            HolderObservation::default(),
        )
        .unwrap(),
    );
    fs::write(&ready_path, "held").unwrap();
    // Stay alive holding the grant until the parent sends SIGKILL.
    thread::sleep(Duration::from_secs(60));
}

#[test]
fn recorded_headers_reject_garbage_and_oversized_or_redirected_records() {
    let fx = LockFixture::new("recorded-headers");
    let path = numbered_path(&fx.lock, CLASS_FILE_KIND, 0);
    for invalid in [
        "garbage build",
        "none",
        "2 exclusive",
        "none build extra",
        "+9 build",
        "",
        "18446744073709551616 build",
    ] {
        fs::write(&path, invalid).unwrap();
        assert_eq!(
            read_recorded(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "{invalid:?}"
        );
    }
    fs::write(&path, b"none build\xff").unwrap();
    assert_eq!(
        read_recorded(&path).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    fs::write(&path, "none build").unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(64 * 1024)
        .unwrap();
    assert_eq!(
        read_recorded(&path).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    fs::write(&fx.lock, "none build").unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&fx.lock, &path).unwrap();
    assert!(read_recorded(&path).is_err());
    fs::remove_file(&path).unwrap();
    nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
    // open the other end nonblocking so a regressed reader cannot hang the suite
    let _peer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    assert!(read_recorded(&path).is_err());
}
