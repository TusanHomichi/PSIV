//! Budget, Capture slot cap, cap-mismatch, all-or-none rollback, no-budget, and
//! killed-holder tests.

use super::{
    ExclusiveLockFixture, LockFixture, expect_owned, expect_waiting, held_numbered_files,
    is_lock_free_exclusive,
};
use crate::admission::flock::{open_or_create_rw, try_lock_exclusive};
use crate::admission::grant::try_grant_with;
use crate::admission::*;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use std::fs::{self, File};
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

const HOST_BUDGET: usize = 16;

fn own(lock: &Path, class: LockClass, cap: usize, budget: Option<usize>) -> Grant {
    let need = Need::validated(class, 1, cap, budget).unwrap();
    expect_owned(
        try_own_or_wait(lock, need, QueueRank::Normal, HolderObservation::default()).unwrap(),
    )
}

fn queue_wait(
    lock: &Path,
    class: LockClass,
    cap: usize,
    budget: Option<usize>,
) -> (Waiter, QueuePosition) {
    let need = Need::validated(class, 1, cap, budget).unwrap();
    expect_waiting(
        try_own_or_wait(lock, need, QueueRank::Normal, HolderObservation::default()).unwrap(),
    )
}

fn retry_owned(waiter: Waiter) -> Grant {
    match waiter.retry(HolderObservation::default()).unwrap() {
        RetryOutcome::Owned(grant) => grant,
        RetryOutcome::Waiting(_, pos) => panic!("expected ownership on retry, got {pos:?}"),
    }
}

fn retry_waiting(waiter: Waiter) -> (Waiter, QueuePosition) {
    match waiter.retry(HolderObservation::default()).unwrap() {
        RetryOutcome::Waiting(waiter, pos) => (waiter, pos),
        RetryOutcome::Owned(grant) => {
            panic!("expected wait on retry, got {:?}", grant.lock_class())
        }
    }
}

fn overfilling_take_files(
    lock: &Path,
    kind: ResourceKind,
    count: usize,
    cap: usize,
    _label: Option<LockClass>,
) -> Result<Option<Vec<File>>, AdmissionError> {
    // Negative-control mutation: returns whatever files were free without
    // all-or-none rollback.
    let mut held = Vec::new();
    for index in 0..cap {
        if held.len() == count {
            break;
        }
        let file = open_or_create_rw(&numbered_path(lock, kind.kind_name(), index))?;
        if try_lock_exclusive(&file)? {
            held.push(file);
        }
    }
    Ok(Some(held))
}

fn grant_in_turn<F>(
    lock: &Path,
    classes: &[LockClass],
    budget: usize,
    mut take_family: F,
) -> Result<usize, String>
where
    F: FnMut(
        &Path,
        ResourceKind,
        usize,
        usize,
        Option<LockClass>,
    ) -> Result<Option<Vec<File>>, AdmissionError>,
{
    let mut grants = Vec::new();
    let mut taken = 0usize;
    for &class in classes {
        let need = Need::of(class, 1, 3, Some(budget));
        if let Some(grant) = try_grant_with(lock, &need, &mut take_family).unwrap() {
            taken += need.units;
            grants.push(grant);
        }
        if taken > budget {
            return Err(format!("overfilled {budget} units with {taken}"));
        }
    }
    Ok(taken)
}

#[test]
fn capture_holders_share_up_to_cap_and_larger_cap_admits_more() {
    let fx = LockFixture::new("adm-capture-cap");
    let one = own(&fx.lock, LockClass::Capture, 2, None);
    let two = own(&fx.lock, LockClass::Capture, 2, None);
    let (third, pos_third) = queue_wait(&fx.lock, LockClass::Capture, 2, None);
    assert!(pos_third.is_head());
    let (exclusive, pos_excl) = queue_wait(&fx.lock, LockClass::Exclusive, 2, None);
    assert_eq!(pos_excl.ahead, 1);

    one.release();
    let third_grant = retry_owned(third);
    let (exclusive, pos) = retry_waiting(exclusive);
    assert!(pos.is_head());
    two.release();
    third_grant.release();
    retry_owned(exclusive).release();

    // Negative control: cap=3 admits three capture holders simultaneously.
    let g1 = own(&fx.lock, LockClass::Capture, 3, None);
    let g2 = own(&fx.lock, LockClass::Capture, 3, None);
    let g3 = own(&fx.lock, LockClass::Capture, 3, None);
    assert_eq!(held_numbered_files(&fx.lock, CAPTURE_FILE_KIND).len(), 3);
    for g in [g1, g2, g3] {
        g.release();
    }
}

#[test]
fn exclusive_excludes_every_shared_class_both_ways() {
    let fx = LockFixture::new("adm-excl-shared");
    let budget = Some(HOST_BUDGET);

    for class in [
        LockClass::Build,
        LockClass::Extension,
        LockClass::Capture,
        LockClass::Python,
        LockClass::Pack,
    ] {
        // Negative control: with no holder, each shared class starts at once.
        own(&fx.lock, class, 3, budget).release();

        // Exclusive excludes shared.
        let excl = own(&fx.lock, LockClass::Exclusive, 3, budget);
        let (shared_w, _) = queue_wait(&fx.lock, class, 3, budget);
        excl.release();
        let shared = retry_owned(shared_w);

        // Shared excludes exclusive.
        let (excl_w, _) = queue_wait(&fx.lock, LockClass::Exclusive, 3, budget);
        let (excl_w, _) = retry_waiting(excl_w);
        shared.release();
        retry_owned(excl_w).release();
    }
}

#[test]
fn capture_and_build_queue_behind_waiting_exclusive_no_starvation() {
    for class in [LockClass::Capture, LockClass::Build] {
        let fx = LockFixture::new("adm-no-starve");
        let budget = Some(HOST_BUDGET);

        let holder = own(&fx.lock, class, 3, budget);
        // Negative control: without a waiting exclusive, another shared starts immediately.
        own(&fx.lock, class, 3, budget).release();

        // With an exclusive queued, a fitting shared arrival queues behind it.
        let (excl_w, _) = queue_wait(&fx.lock, LockClass::Exclusive, 3, budget);
        let (later_w, later_pos) = queue_wait(&fx.lock, class, 3, budget);
        assert_eq!(later_pos.ahead, 1);
        let (later_w, pos) = retry_waiting(later_w);
        assert_eq!(pos.ahead, 1);
        holder.release();
        retry_owned(excl_w).release();
        retry_owned(later_w).release();
    }
}

#[test]
fn build_shares_budget_with_capture_and_tight_budget_waits() {
    let fx = LockFixture::new("adm-build-capture");
    let capture = own(&fx.lock, LockClass::Capture, 3, Some(HOST_BUDGET));
    let build = own(&fx.lock, LockClass::Build, 3, Some(HOST_BUDGET));
    assert_eq!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(), 8);
    build.release();
    capture.release();

    // Negative control: under budget 12, extension (12) waits for capture (1).
    let tight = Some(MAX_CLASS_UNITS);
    let capture = own(&fx.lock, LockClass::Capture, 3, tight);
    let (ext_w, _) = queue_wait(&fx.lock, LockClass::Extension, 3, tight);
    let (ext_w, _) = retry_waiting(ext_w);
    capture.release();
    retry_owned(ext_w).release();
}

#[test]
fn full_budget_blocks_every_shared_arrival_until_release() {
    let fx = LockFixture::new("adm-full-budget");
    let pair = Some(13); // extension (12) + capture (1)
    let ext = own(&fx.lock, LockClass::Extension, 3, pair);
    let capture = own(&fx.lock, LockClass::Capture, 3, pair);
    assert_eq!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(), 13);

    let (second_capture, _) = queue_wait(&fx.lock, LockClass::Capture, 3, pair);
    capture.release();
    retry_owned(second_capture).release();

    let (second_ext, _) = queue_wait(&fx.lock, LockClass::Extension, 3, pair);
    ext.release();
    retry_owned(second_ext).release();
}

#[test]
fn budget_is_never_exceeded_and_negative_control_overfills_without_all_or_none() {
    let fx = LockFixture::new("adm-all-or-none");
    let budget = 8; // build (7) + capture (1)
    let order = [
        LockClass::Build,
        LockClass::Build,
        LockClass::Capture,
        LockClass::Capture,
        LockClass::Build,
    ];
    assert_eq!(
        grant_in_turn(&fx.lock, &order, budget, take_files).unwrap(),
        budget
    );

    // Negative control: without all-or-none rollback, the same sequence overfills.
    let err = grant_in_turn(&fx.lock, &order, budget, overfilling_take_files).unwrap_err();
    assert!(err.contains("overfilled"), "{err}");
}

#[test]
fn mixed_classes_share_host_budget_and_boundary_controls() {
    let fx = LockFixture::new("adm-mixed");
    let budget = Some(HOST_BUDGET);
    let h_build = own(&fx.lock, LockClass::Build, 3, budget);
    let h_g1 = own(&fx.lock, LockClass::Capture, 3, budget);
    let h_g2 = own(&fx.lock, LockClass::Capture, 3, budget);
    let h_py = own(&fx.lock, LockClass::Python, 3, budget);
    assert_eq!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(), 12);

    // Pack (1) shares beside build + capture + python (13 <= 16).
    own(&fx.lock, LockClass::Pack, 3, budget).release();

    // Second build (7) would take 19 > 16 and must wait.
    let (second_build, _) = queue_wait(&fx.lock, LockClass::Build, 3, budget);
    h_build.release();
    retry_owned(second_build).release();
    for g in [h_g1, h_g2, h_py] {
        g.release();
    }

    // Negative control: one unit short (16) blocks python beside extension + 2 capture.
    let short = Some(16);
    let h_ext = own(&fx.lock, LockClass::Extension, 3, short);
    let h_g1 = own(&fx.lock, LockClass::Capture, 3, short);
    let h_g2 = own(&fx.lock, LockClass::Capture, 3, short);
    let (py_w, _) = queue_wait(&fx.lock, LockClass::Python, 3, short);
    h_ext.release();
    retry_owned(py_w).release();
    h_g1.release();
    h_g2.release();

    // Negative control: budget with room (19) admits a second build immediately.
    let roomy = Some(19);
    let held = [
        own(&fx.lock, LockClass::Build, 3, roomy),
        own(&fx.lock, LockClass::Capture, 3, roomy),
        own(&fx.lock, LockClass::Capture, 3, roomy),
        own(&fx.lock, LockClass::Python, 3, roomy),
        own(&fx.lock, LockClass::Build, 3, roomy),
    ];
    for g in held {
        g.release();
    }
}

#[test]
fn extension_fits_beside_three_capture_and_waits_for_build() {
    let fx = LockFixture::new("adm-ext-capture");
    let budget = Some(HOST_BUDGET);
    let g1 = own(&fx.lock, LockClass::Capture, 3, budget);
    let g2 = own(&fx.lock, LockClass::Capture, 3, budget);
    let g3 = own(&fx.lock, LockClass::Capture, 3, budget);
    let ext = own(&fx.lock, LockClass::Extension, 3, budget);
    assert_eq!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(), 15);
    for g in [ext, g1, g2, g3] {
        g.release();
    }

    // Negative control: 12 + 7 = 19 > 16, so extension waits for build.
    let build = own(&fx.lock, LockClass::Build, 3, budget);
    let (ext_w, _) = queue_wait(&fx.lock, LockClass::Extension, 3, budget);
    build.release();
    retry_owned(ext_w).release();
}

#[test]
fn capture_arrival_queues_behind_build_head_waiting_for_units() {
    let fx = LockFixture::new("adm-head-units");
    let budget = Some(15); // extension (12) + python (3)
    let py = own(&fx.lock, LockClass::Python, 3, budget);
    let g1 = own(&fx.lock, LockClass::Capture, 3, budget);

    // Negative control: without an extension waiter at head, another capture fits immediately.
    own(&fx.lock, LockClass::Capture, 3, budget).release();

    // Extension (12) needs 1 more unit than the 11 free, so it queues at head.
    let (ext_w, _) = queue_wait(&fx.lock, LockClass::Extension, 3, budget);
    // Later capture (1) would fit in 11 free units, but queues behind extension.
    let (later_w, later_pos) = queue_wait(&fx.lock, LockClass::Capture, 3, budget);
    assert_eq!(later_pos.ahead, 1);
    g1.release();
    retry_owned(ext_w).release();
    retry_owned(later_w).release();
    py.release();
}

#[test]
fn failed_or_mismatched_take_rolls_back_slots_and_main_lock() {
    let fx = LockFixture::new("adm-rollback");
    let budget = 7;

    // All 7 units held -> capture take gets None and releases its slot.
    let units = take_files(
        &fx.lock,
        ResourceKind::BudgetUnit,
        budget,
        budget,
        Some(LockClass::Build),
    )
    .unwrap()
    .unwrap();
    let need = Need::of(LockClass::Capture, 1, 3, Some(budget));
    assert!(need.take(&fx.lock).unwrap().is_none());
    assert!(held_numbered_files(&fx.lock, CAPTURE_FILE_KIND).is_empty());
    drop(units);

    // Mismatch on units after taking slots rolls back slots AND main lock.
    let theirs = take_files(
        &fx.lock,
        ResourceKind::BudgetUnit,
        1,
        budget + 1,
        Some(LockClass::Build),
    )
    .unwrap()
    .unwrap();
    let err = try_grant(&fx.lock, &need).unwrap_err();
    assert!(matches!(err, AdmissionError::CapMismatch(_)));
    assert!(held_numbered_files(&fx.lock, CAPTURE_FILE_KIND).is_empty());
    assert!(is_lock_free_exclusive(&fx.lock));
    drop(theirs);

    // Negative control: when units are free, take keeps its slot.
    let taken = need.take(&fx.lock).unwrap().unwrap();
    assert_eq!(
        held_numbered_files(&fx.lock, CAPTURE_FILE_KIND),
        vec![format!("{HEAVY_LOCK_NAME}.capture0")]
    );
    drop(taken);
}

#[test]
fn cap_mismatch_refusals_and_matching_controls() {
    let fx = LockFixture::new("adm-cap-mismatch");

    // 1. Held empty `.capture3` refused under cap=3, accepted under cap=4.
    let slot3 = open_or_create_rw(&numbered_path(&fx.lock, CAPTURE_FILE_KIND, 3)).unwrap();
    assert!(try_lock_exclusive(&slot3).unwrap());
    let err = try_grant(&fx.lock, &Need::of(LockClass::Capture, 1, 3, None)).unwrap_err();
    assert!(
        err.to_string()
            .contains("every process must use the same value"),
        "{err}"
    );
    assert!(
        err.to_string()
            .contains("PSIV_CAPTURE_SLOTS=above 3, this one has 3"),
        "{err}"
    );
    try_grant(&fx.lock, &Need::of(LockClass::Capture, 1, 4, None))
        .unwrap()
        .unwrap()
        .release();
    drop(slot3);
    // Unheld stale `.capture3` is ignored under cap=3.
    try_grant(&fx.lock, &Need::of(LockClass::Capture, 1, 3, None))
        .unwrap()
        .unwrap()
        .release();

    // 2. Holder recording cap=3 refuses cap=5 arrival; matching cap=3 proceeds.
    let holder3 = try_grant(&fx.lock, &Need::of(LockClass::Capture, 1, 3, None))
        .unwrap()
        .unwrap();
    let err = try_grant(&fx.lock, &Need::of(LockClass::Capture, 1, 5, None)).unwrap_err();
    assert!(
        err.to_string()
            .contains("PSIV_CAPTURE_SLOTS=3, this one has 5"),
        "{err}"
    );
    try_grant(&fx.lock, &Need::of(LockClass::Capture, 1, 3, None))
        .unwrap()
        .unwrap()
        .release();
    holder3.release();

    // 3. Holder recording budget=16 refuses budget=20 arrival; matching budget=16 proceeds.
    let holder16 = try_grant(&fx.lock, &Need::of(LockClass::Build, 1, 3, Some(16)))
        .unwrap()
        .unwrap();
    let err = try_grant(&fx.lock, &Need::of(LockClass::Build, 1, 3, Some(20))).unwrap_err();
    assert!(
        err.to_string()
            .contains("PSIV_LOCK_UNITS=16, this one has 20"),
        "{err}"
    );
    try_grant(&fx.lock, &Need::of(LockClass::Build, 1, 3, Some(16)))
        .unwrap()
        .unwrap()
        .release();
    holder16.release();
}

#[test]
fn no_budget_shared_grants_class_files_and_budgeted_coexistence() {
    let fx = LockFixture::new("adm-no-budget");
    let ext = Need::of(LockClass::Extension, 1, 3, None);
    assert_eq!(ext.units, 0);

    // Shared holders with no budget never wait on one another and write `.classN`.
    let first = try_grant(&fx.lock, &ext).unwrap().unwrap();
    let second = try_grant(&fx.lock, &ext).unwrap().unwrap();
    let third = try_grant(&fx.lock, &Need::of(LockClass::Build, 1, 3, None))
        .unwrap()
        .unwrap();
    assert_eq!(
        held_numbered_files(&fx.lock, CLASS_FILE_KIND),
        vec![
            format!("{HEAVY_LOCK_NAME}.class0"),
            format!("{HEAVY_LOCK_NAME}.class1"),
            format!("{HEAVY_LOCK_NAME}.class2"),
        ]
    );
    assert_eq!(
        fs::read_to_string(numbered_path(&fx.lock, CLASS_FILE_KIND, 1)).unwrap(),
        "none extension"
    );
    assert!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).is_empty());

    // A holder with a budget does not count no-budget class files.
    let budgeted = own(&fx.lock, LockClass::Extension, 3, Some(HOST_BUDGET));
    assert_eq!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(), 12);
    // Negative control: under the host budget, a second budgeted extension waits.
    assert!(
        try_grant(
            &fx.lock,
            &Need::validated(LockClass::Extension, 1, 3, Some(HOST_BUDGET)).unwrap(),
        )
        .unwrap()
        .is_none()
    );
    for g in [budgeted, first, second, third] {
        g.release();
    }

    // Exclusive takes the main lock file alone (no class/slot/unit files).
    let excl = try_grant(&fx.lock, &Need::of(LockClass::Exclusive, 1, 3, None))
        .unwrap()
        .unwrap();
    assert_eq!(excl.files().len(), 1);
    assert!(excl.resources().is_empty());
    excl.release();
}

#[test]
fn multi_slot_capture_all_or_none_and_owned_fd_handoff() {
    let fx = LockFixture::new("adm-multi-slot");
    let one = own(&fx.lock, LockClass::Capture, 2, Some(HOST_BUDGET));

    // Requesting 2 slots when only 1 of 2 is free returns None and leaves 0 extra slots held.
    let two_need = Need::validated(LockClass::Capture, 2, 2, Some(HOST_BUDGET)).unwrap();
    assert!(try_grant(&fx.lock, &two_need).unwrap().is_none());
    assert_eq!(held_numbered_files(&fx.lock, CAPTURE_FILE_KIND).len(), 1);
    assert_eq!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(), 1);
    one.release();

    // With 2 slots free: takes 2 slot files + 2 unit files + main (5 fds total).
    let grant = try_grant(&fx.lock, &two_need).unwrap().unwrap();
    assert_eq!(grant.granted_slots(), 2);
    assert_eq!(grant.units(), 2);
    assert_eq!(grant.files().len(), 5);
    assert_eq!(held_numbered_files(&fx.lock, CAPTURE_FILE_KIND).len(), 2);
    assert_eq!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(), 2);

    // Converting to OwnedFd preserves every flock until dropped.
    let fds = grant.into_owned_fds();
    assert_eq!(fds.len(), 5);
    assert!(!is_lock_free_exclusive(&fx.lock));
    assert_eq!(held_numbered_files(&fx.lock, CAPTURE_FILE_KIND).len(), 2);
    assert_eq!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(), 2);
    drop(fds);
    assert!(is_lock_free_exclusive(&fx.lock));
    assert!(held_numbered_files(&fx.lock, CAPTURE_FILE_KIND).is_empty());
    assert!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).is_empty());

    // Multi-slot Capture with no budget takes 2 slot files + 1 class file + main (4 fds).
    let no_budget = Need::validated(LockClass::Capture, 2, 3, None).unwrap();
    let grant = try_grant(&fx.lock, &no_budget).unwrap().unwrap();
    assert_eq!(grant.files().len(), 4);
    assert_eq!(held_numbered_files(&fx.lock, CAPTURE_FILE_KIND).len(), 2);
    assert_eq!(held_numbered_files(&fx.lock, CLASS_FILE_KIND).len(), 1);
    assert_eq!(
        fs::read_to_string(numbered_path(&fx.lock, CLASS_FILE_KIND, 0)).unwrap(),
        "none capture"
    );
    grant.release();
}

struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = kill(Pid::from_raw(self.0.id() as i32), Signal::SIGKILL);
        let _ = self.0.wait();
    }
}

#[test]
fn killed_holder_units_return_while_live_holder_keeps_them() {
    let fx = ExclusiveLockFixture::new("adm-sigkill");
    let ready = fx.lock.with_file_name("ready");
    let mut child = KillOnDrop(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "admission::tests::killed_holder_helper_entrypoint",
            ])
            .env("PSIV_ADMISSION_TEST_KILL_LOCK", &fx.lock)
            .env("PSIV_ADMISSION_TEST_KILL_READY", &ready)
            .spawn()
            .unwrap(),
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "helper never signaled ready");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        held_numbered_files(&fx.lock, UNIT_FILE_KIND).len(),
        MAX_CLASS_UNITS
    );

    // Negative control: while the child is alive, another extension must wait.
    let need = Need::validated(LockClass::Extension, 1, 3, Some(MAX_CLASS_UNITS)).unwrap();
    assert!(try_grant(&fx.lock, &need).unwrap().is_none());

    // Kill holder with SIGKILL -> kernel releases all flocks immediately.
    kill(Pid::from_raw(child.0.id() as i32), Signal::SIGKILL).unwrap();
    let _ = child.0.wait().unwrap();
    assert!(held_numbered_files(&fx.lock, UNIT_FILE_KIND).is_empty());
    own(&fx.lock, LockClass::Extension, 3, Some(MAX_CLASS_UNITS)).release();
}
