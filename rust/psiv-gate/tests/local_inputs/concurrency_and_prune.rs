//! Concurrency, failure cleanup, pruning, snapshot isolation, and wait re-check tests.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use psiv_gate::local_inputs::{
    ATTEMPTS, ENTRIES, Error, KEY_FILE, LinkOptions, PRUNE_AFTER_S, PruneOptions, USED_FILE,
    link_with, prune, prune_with, snapshot_trees,
};

use super::support::{
    Builds, Event, ReadSnapshot, ScratchRepo, TIMEOUT, all_entry_names, dir_names, git,
    hold_entry_lock, seed_prune_entries, set_mtime,
};

// ---------------------------------------------------------------------------
// ConcurrentCase
// ---------------------------------------------------------------------------

#[test]
fn concurrent_second_job_waits_for_first_build_and_links_it() {
    let repo = ScratchRepo::new("li-concurrent");
    let gate = Arc::new(Event::default());
    let started = Arc::new(Event::default());
    let builds = Builds::with_sync(Arc::clone(&gate), Arc::clone(&started));
    let first = repo.worktree("first");
    let second = repo.worktree("second");

    let opts = LinkOptions {
        wait_report: Duration::from_millis(50),
        ..repo.options()
    };

    let b1 = builds.clone();
    let o1 = opts.clone();
    let f1 = first.clone();
    let t1 = thread::spawn(move || link_with(&f1, &o1, |e, w, s, o| b1.run(e, w, s, o)));
    assert!(started.wait(TIMEOUT), "first build did not start");

    let b2 = builds.clone();
    let o2 = opts.clone();
    let f2 = second.clone();
    let t2 = thread::spawn(move || link_with(&f2, &o2, |e, w, s, o| b2.run(e, w, s, o)));

    let deadline = Instant::now() + TIMEOUT;
    while !repo
        .said_lines()
        .iter()
        .any(|line| line.contains("still waiting"))
    {
        assert!(
            Instant::now() < deadline,
            "never saw still-waiting line: {:?}",
            repo.said_lines()
        );
        thread::sleep(Duration::from_millis(10));
    }

    gate.set();
    t1.join().unwrap().unwrap();
    t2.join().unwrap().unwrap();

    assert_eq!(builds.names(), vec!["runtime-pack"]);
    assert_eq!(builds.builder(&second, "runtime-pack"), "first");
}

// ---------------------------------------------------------------------------
// FailureCase
// ---------------------------------------------------------------------------

#[test]
fn failure_failed_build_caches_nothing() {
    let repo = ScratchRepo::new("li-failure");
    let worktree = repo.worktree("first");

    let err = link_with(&worktree, &repo.options(), |_e, _w, _s, output| {
        fs::create_dir_all(output)?;
        Err(Error::BuildExited { code: 1 })
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildExited { code: 1 }));
    assert_eq!(dir_names(&repo.cache()), Vec::<String>::new());

    let builds = Builds::new();
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert_eq!(builds.names(), vec!["runtime-pack"]);
}

// ---------------------------------------------------------------------------
// PruneCase
// ---------------------------------------------------------------------------

#[test]
fn prune_only_unused_unlocked_entries_and_abandoned_staging_go() {
    let repo = ScratchRepo::new("li-prune-basic");
    let now = SystemTime::now();
    let old = now - Duration::from_secs(PRUNE_AFTER_S + 60);

    seed_prune_entries(
        &repo.cache(),
        &[
            ("generated-old", old),
            ("generated-recent", now),
            ("runtime-pack-locked", old),
            ("runtime-pack-kept", old),
        ],
    );
    fs::create_dir(repo.cache().join(".generated-x.build-1")).unwrap();
    fs::create_dir(repo.cache().join(".generated-y.build-2")).unwrap();
    fs::create_dir(repo.cache().join(".generated-z.removing-3")).unwrap();

    let _lock1 = hold_entry_lock(&repo.cache(), "runtime-pack-locked");
    let _lock2 = hold_entry_lock(&repo.cache(), "generated-y");

    let kept = repo.cache().join("runtime-pack-kept");
    let mut removed = prune(&repo.cache(), Some(&kept), Some(now)).unwrap();
    removed.sort();
    assert_eq!(
        removed,
        vec![
            ".generated-x.build-1",
            ".generated-z.removing-3",
            "generated-old"
        ]
    );
    assert_eq!(
        dir_names(&repo.cache()),
        vec![
            ".generated-y.build-2",
            "generated-recent",
            "runtime-pack-kept",
            "runtime-pack-locked",
        ]
    );
}

#[test]
fn prune_use_before_lock_is_taken_keeps_entry() {
    let repo = ScratchRepo::new("li-prune-reuse-race");
    let now = SystemTime::now();
    let old = now - Duration::from_secs(PRUNE_AFTER_S + 60);
    seed_prune_entries(&repo.cache(), &[("generated-old", old)]);

    let used_path = repo.cache().join("generated-old").join(USED_FILE);
    let opts = PruneOptions {
        keep: Some(repo.cache().join("kept")),
        now: Some(now),
        reporter: Some(repo.reporter()),
        on_before_try_lock: Some(Arc::new(move |_| {
            set_mtime(&used_path, now);
        })),
        ..PruneOptions::default()
    };
    let removed = prune_with(&repo.cache(), &opts).unwrap();
    assert_eq!(removed, Vec::<String>::new());
    assert!(repo.cache().join("generated-old").is_dir());
}

#[test]
fn prune_entry_another_pruner_removed_is_passed_over() {
    let repo = ScratchRepo::new("li-prune-gone-race");
    let now = SystemTime::now();
    let old = now - Duration::from_secs(PRUNE_AFTER_S + 60);
    seed_prune_entries(&repo.cache(), &[("generated-old", old)]);

    let doomed = repo.cache().join("generated-old");
    let opts = PruneOptions {
        keep: Some(repo.cache().join("kept")),
        now: Some(now),
        reporter: Some(repo.reporter()),
        on_before_try_lock: Some(Arc::new(move |_| {
            let _ = fs::remove_dir_all(&doomed);
        })),
        ..PruneOptions::default()
    };
    assert_eq!(
        prune_with(&repo.cache(), &opts).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn prune_built_read_only_entry_is_removed() {
    let repo = ScratchRepo::new("li-prune-ro");
    let builds = Builds::with_contents();
    let worktree = repo.worktree("first");
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();

    let entry = repo.entry_of(&worktree, "runtime-pack");
    set_mtime(&entry.join(USED_FILE), UNIX_EPOCH);
    let kept = repo.cache().join("kept");
    let removed = prune(&repo.cache(), Some(&kept), None).unwrap();
    let entry_name = entry.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(removed, vec![entry_name]);
    assert!(fs::symlink_metadata(&entry).is_err());
}

// ---------------------------------------------------------------------------
// SnapshotCase
// ---------------------------------------------------------------------------

#[test]
fn snapshot_edit_during_build_does_not_reach_it() {
    let repo = ScratchRepo::new("li-snap-edit");
    let builds = Builds::new();
    let worktree = repo.worktree("first");

    let b = builds.clone();
    link_with(
        &worktree,
        &repo.options(),
        move |entry, wt, source, output| {
            let edited = [
                wt.join("tools/local_inputs.py"),
                wt.join("rust/psiv-pack/src/lib.rs"),
            ];
            let committed: Vec<String> = edited
                .iter()
                .map(|p| fs::read_to_string(p).unwrap())
                .collect();
            for path in &edited {
                fs::write(path, "uncommitted\n")?;
            }
            let res = b.run(entry, wt, source, output);
            for (path, text) in edited.iter().zip(committed.iter()) {
                fs::write(path, text)?;
            }
            res
        },
    )
    .unwrap();

    assert_eq!(
        builds.inputs(&worktree, "runtime-pack"),
        ReadSnapshot {
            extractor: "// 1\n".to_owned(),
            workspace: vec![
                "Cargo.lock".to_owned(),
                "Cargo.toml".to_owned(),
                "psiv-core".to_owned(),
                "psiv-data".to_owned(),
                "psiv-frame".to_owned(),
                "psiv-pack".to_owned(),
                "psiv-runtime".to_owned(),
            ],
            rom: b"not a cartridge".to_vec(),
            frames: BTreeMap::new(),
        }
    );
    assert_eq!(
        all_entry_names(&repo.entry_of(&worktree, "runtime-pack")),
        vec![KEY_FILE, "runtime-pack", USED_FILE]
    );
}

#[test]
fn snapshot_copy_not_holding_keyed_trees_fails_build() {
    let repo = ScratchRepo::new("li-snap-mismatch");
    let worktree = repo.worktree("first");
    let pack = ENTRIES.iter().find(|e| e.name == "runtime-pack").unwrap();
    let trees = pack.trees_at(&worktree).unwrap();

    let copy_ids = snapshot_trees(pack, &worktree, &trees).unwrap();
    let expected_copies: BTreeSet<String> = pack.copies.iter().map(|&c| c.to_owned()).collect();
    let actual_copies: BTreeSet<String> = copy_ids.keys().cloned().collect();
    assert_eq!(actual_copies, expected_copies);

    let moved = repo.commit("rust/psiv-pack/src/lib.rs", "// 2\n");
    git(&worktree, &["checkout", "-q", "--detach", &moved]);
    let err = snapshot_trees(pack, &worktree, &trees).unwrap_err();
    match err {
        Error::BuildFailed(msg) => assert!(msg.contains("changed while they were copied"), "{msg}"),
        other => panic!("expected BuildFailed, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// WaitCase
// ---------------------------------------------------------------------------

#[test]
fn wait_head_moved_while_waiting_is_served_its_own_pack() {
    let repo = ScratchRepo::new("li-wait-head");
    let builds = Builds::new();
    let first = repo.worktree("first");
    link_with(&first, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    let first_head = git(&first, &["rev-parse", "HEAD"]);
    let newer = repo.commit("rust/psiv-pack/src/lib.rs", "// 2\n");
    let second = repo.worktree_at("second", &first_head);

    let fired = Arc::new(AtomicBool::new(false));
    let wt_for_hook = second.clone();
    let newer_for_hook = newer.clone();
    let mut opts = repo.options();
    opts.on_before_lock = Some(Arc::new(move |_path, label| {
        if label.starts_with("runtime-pack-") && !fired.swap(true, Ordering::SeqCst) {
            git(
                &wt_for_hook,
                &["checkout", "-q", "--detach", &newer_for_hook],
            );
        }
    }));

    link_with(&second, &opts, |e, w, s, o| builds.run(e, w, s, o)).unwrap();
    assert_eq!(builds.inputs(&second, "runtime-pack").extractor, "// 2\n");
}

#[test]
fn wait_edit_while_waiting_is_refused() {
    let repo = ScratchRepo::new("li-wait-edit");
    let builds = Builds::new();
    let first = repo.worktree("first");
    link_with(&first, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    let second = repo.worktree("second");
    let fired = Arc::new(AtomicBool::new(false));
    let wt_for_hook = second.clone();
    let mut opts = repo.options();
    opts.on_before_lock = Some(Arc::new(move |_path, label| {
        if label.starts_with("runtime-pack-") && !fired.swap(true, Ordering::SeqCst) {
            fs::write(wt_for_hook.join("rust/psiv-pack/src/lib.rs"), "// 3\n").unwrap();
        }
    }));

    let err = link_with(&second, &opts, |e, w, s, o| builds.run(e, w, s, o)).unwrap_err();
    match err {
        Error::Refused(msg) => assert!(msg.contains("uncommitted changes"), "{msg}"),
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(fs::symlink_metadata(second.join("runtime-pack")).is_err());
}

#[test]
fn wait_inputs_changed_too_many_times_fails_after_attempts() {
    let repo = ScratchRepo::new("li-attempts");
    let worktree = repo.worktree("first");
    let builds = Builds::new();

    let commits: Vec<String> = (0..=ATTEMPTS)
        .map(|i| repo.commit("rust/psiv-pack/src/lib.rs", &format!("// {i}\n")))
        .collect();
    let idx = Arc::new(AtomicUsize::new(0));
    let wt_for_hook = worktree.clone();
    let mut opts = repo.options();
    opts.on_before_lock = Some(Arc::new(move |_path, label| {
        if label.starts_with("runtime-pack-") {
            let n = idx.fetch_add(1, Ordering::SeqCst);
            if let Some(sha) = commits.get(n) {
                git(&wt_for_hook, &["checkout", "-q", "--detach", sha]);
            }
        }
    }));

    let err = link_with(&worktree, &opts, |e, w, s, o| builds.run(e, w, s, o)).unwrap_err();
    match err {
        Error::BuildFailed(msg) => {
            assert!(msg.contains(&format!("changed {ATTEMPTS} times")), "{msg}");
        }
        other => panic!("expected BuildFailed, got {other:?}"),
    }
    assert!(builds.calls().is_empty());
}
