//! Controlled heavy-lock refusal, forged-marker, and contention tests for
//! `local_inputs::build_with_lock_options`.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use psiv_gate::admission::queue_dir;
use psiv_gate::local_inputs::{BuildOptions, ENTRIES, Entry, Error, build_with_lock_options};
use psiv_gate::reservation;

use super::support::{BuildCommandFixture, EXE, TIMEOUT, assert_unlocked, scrub_lock_env};

#[test]
fn build_command_refuses_incompatible_class_forged_markers_self_hold_and_bad_config() {
    let fx = BuildCommandFixture::new("li-build-refusals");
    let canonical_root = fs::canonicalize(&fx.repo.root).unwrap();
    let lock = canonical_root.join("locks/heavy.lock");
    let lock_os = lock.as_os_str().to_os_string();

    // 1. Incompatible outer class under matching HELD marker refuses before spawning.
    let opts_incompat = BuildOptions {
        heavy_lock_env: Some(Some(lock_os.clone())),
        extra_env: fx.base_env(&[
            (reservation::HELD, Some(lock_os.clone())),
            (reservation::CLASS, Some(OsString::from("python"))),
        ]),
        ..BuildOptions::default()
    };
    let err = build_with_lock_options(
        &ENTRIES[0],
        &fx.tree,
        &fx.source,
        &fx.output,
        &opts_incompat,
    )
    .unwrap_err();
    match err {
        Error::Refused(msg) => assert!(
            msg.contains("a build run was started under a python-class holder"),
            "{msg}"
        ),
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(!fx.record_dir.exists());
    assert!(!lock.exists());

    // 2. Forged HELD marker with absent lock file (both exclusive and build) refuses
    // without creating the lock file or running the pack command.
    for (outer_class, expected_needle) in [
        ("exclusive", "without an exclusive ancestor lock"),
        ("build", "without an ancestor lock"),
    ] {
        let opts = BuildOptions {
            heavy_lock_env: Some(Some(lock_os.clone())),
            extra_env: fx.base_env(&[
                (reservation::HELD, Some(lock_os.clone())),
                (reservation::CLASS, Some(OsString::from(outer_class))),
            ]),
            ..BuildOptions::default()
        };
        let err = build_with_lock_options(&ENTRIES[0], &fx.tree, &fx.source, &fx.output, &opts)
            .unwrap_err();
        match err {
            Error::Refused(msg) => assert!(msg.contains(expected_needle), "{outer_class}: {msg}"),
            other => panic!("{outer_class}: expected Refused, got {other:?}"),
        }
        assert!(!lock.exists(), "{outer_class}: must not create lock file");
        assert!(!fx.record_dir.exists());
    }

    // 3. Forged HELD marker with an existing unlocked lock file refuses.
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    File::create(&lock).unwrap();
    for (outer_class, expected_needle) in [
        ("exclusive", "without an exclusive ancestor lock"),
        ("build", "without an ancestor lock"),
    ] {
        let opts = BuildOptions {
            heavy_lock_env: Some(Some(lock_os.clone())),
            extra_env: fx.base_env(&[
                (reservation::HELD, Some(lock_os.clone())),
                (reservation::CLASS, Some(OsString::from(outer_class))),
            ]),
            ..BuildOptions::default()
        };
        let err = build_with_lock_options(&ENTRIES[0], &fx.tree, &fx.source, &fx.output, &opts)
            .unwrap_err();
        match err {
            Error::Refused(msg) => assert!(msg.contains(expected_needle), "{outer_class}: {msg}"),
            other => panic!("{outer_class}: expected Refused, got {other:?}"),
        }
        assert!(!fx.record_dir.exists());
    }

    // 4. Forged HELD marker while an unrelated sibling holds LOCK_EX refuses.
    let mut sibling_cmd = Command::new(EXE);
    scrub_lock_env(&mut sibling_cmd);
    let mut sibling = sibling_cmd
        .args([
            "lock",
            "run",
            "--class",
            "exclusive",
            "--",
            "sh",
            "-c",
            "echo held; read line || true",
        ])
        .env("PSIV_HEAVY_LOCK", &lock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut sibling_out = BufReader::new(sibling.stdout.take().unwrap());
    let mut line = String::new();
    sibling_out.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "held");

    for (outer_class, expected_needle) in [
        ("exclusive", "without an exclusive ancestor lock"),
        ("build", "without an ancestor lock"),
    ] {
        let opts = BuildOptions {
            heavy_lock_env: Some(Some(lock_os.clone())),
            extra_env: fx.base_env(&[
                (reservation::HELD, Some(lock_os.clone())),
                (reservation::CLASS, Some(OsString::from(outer_class))),
            ]),
            ..BuildOptions::default()
        };
        let err = build_with_lock_options(&ENTRIES[0], &fx.tree, &fx.source, &fx.output, &opts)
            .unwrap_err();
        match err {
            Error::Refused(msg) => assert!(msg.contains(expected_needle), "{outer_class}: {msg}"),
            other => panic!("{outer_class}: expected Refused, got {other:?}"),
        }
        assert!(!fx.record_dir.exists());
    }
    drop(sibling.stdin.take());
    assert!(sibling.wait().unwrap().success());

    // 5. Unmarked self-held lock refuses immediately without queueing.
    let self_held = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock)
        .unwrap();
    self_held.try_lock().unwrap();
    let opts_self = BuildOptions {
        heavy_lock_env: Some(Some(lock_os.clone())),
        extra_env: fx.base_env(&[]),
        ..BuildOptions::default()
    };
    let err = build_with_lock_options(&ENTRIES[0], &fx.tree, &fx.source, &fx.output, &opts_self)
        .unwrap_err();
    match err {
        Error::Refused(msg) => assert!(msg.contains("already held by your parent pid"), "{msg}"),
        other => panic!("expected Refused on self-held lock, got {other:?}"),
    }
    assert!(!fx.record_dir.exists());
    drop(self_held);

    // 6. Invalid lock configuration refuses with exact config error before spawning.
    for (env_key, env_val, expected_needle) in [
        ("PSIV_LOCK_UNITS", "4", "PSIV_LOCK_UNITS='4'"),
        ("PSIV_GODOT_SLOTS", "0", "PSIV_GODOT_SLOTS='0'"),
    ] {
        let opts = BuildOptions {
            heavy_lock_env: Some(Some(lock_os.clone())),
            extra_env: fx.base_env(&[(env_key, Some(OsString::from(env_val)))]),
            ..BuildOptions::default()
        };
        let err = build_with_lock_options(&ENTRIES[0], &fx.tree, &fx.source, &fx.output, &opts)
            .unwrap_err();
        match err {
            Error::Refused(msg) => assert!(msg.contains(expected_needle), "{env_key}: {msg}"),
            other => panic!("{env_key}: expected Refused, got {other:?}"),
        }
        assert!(!fx.record_dir.exists());
    }
    let bad_entry = Entry {
        lock_class: "bogus",
        ..ENTRIES[0]
    };
    let opts_bad_class = BuildOptions {
        heavy_lock_env: Some(Some(lock_os)),
        extra_env: fx.base_env(&[]),
        ..BuildOptions::default()
    };
    let err = build_with_lock_options(
        &bad_entry,
        &fx.tree,
        &fx.source,
        &fx.output,
        &opts_bad_class,
    )
    .unwrap_err();
    match err {
        Error::Refused(msg) => assert!(msg.contains("lock class 'bogus'"), "{msg}"),
        other => panic!("expected Refused on invalid lock class, got {other:?}"),
    }
    assert!(!fx.record_dir.exists());
    assert!(!fx.poison_marker.exists());
}

#[test]
fn build_command_waits_for_external_exclusive_holder_then_builds() {
    let fx = BuildCommandFixture::new("li-build-wait");
    let canonical_root = fs::canonicalize(&fx.repo.root).unwrap();
    let lock = canonical_root.join("locks/contended.lock");
    fs::create_dir_all(lock.parent().unwrap()).unwrap();

    let mut holder_cmd = Command::new(EXE);
    scrub_lock_env(&mut holder_cmd);
    let mut holder = holder_cmd
        .args([
            "lock",
            "run",
            "--class",
            "exclusive",
            "--",
            "sh",
            "-c",
            "echo held; read line || true",
        ])
        .env("PSIV_HEAVY_LOCK", &lock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut holder_out = BufReader::new(holder.stdout.take().unwrap());
    let mut line = String::new();
    holder_out.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "held");

    let opts = BuildOptions {
        heavy_lock_env: Some(Some(lock.as_os_str().to_os_string())),
        extra_env: fx.base_env(&[]),
        ..BuildOptions::default()
    };
    let tree = fx.tree.clone();
    let source = fx.source.clone();
    let output = fx.output.clone();
    let worker = thread::spawn(move || {
        build_with_lock_options(&ENTRIES[0], &tree, &source, &output, &opts).unwrap();
    });

    let qdir = queue_dir(&lock);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let queued = fs::read_dir(&qdir).ok().into_iter().flatten().any(|e| {
            e.ok()
                .and_then(|entry| entry.file_name().into_string().ok())
                .is_some_and(|name| name.ends_with("-build"))
        });
        if queued {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "build_with_lock_options did not queue behind exclusive holder"
        );
        thread::sleep(Duration::from_millis(15));
    }
    assert!(
        !fx.record_dir.exists(),
        "pack command must not run while exclusive lock is held"
    );

    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    worker.join().unwrap();

    assert_eq!(fx.recorded("class"), "build");
    assert_eq!(fx.recorded("held"), lock.to_string_lossy().as_ref());
    assert!(!fx.poison_marker.exists());
    assert_unlocked(&lock);
}
