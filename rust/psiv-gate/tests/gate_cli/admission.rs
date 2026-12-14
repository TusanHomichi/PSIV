//! Lock admission, queue rank, nested/unvalidated marker, raw-parent refusal,
//! regular-file / distinct-inode checks, and stop-signal cancellation tests for
//! `psiv-gate gate`.

use super::gate_support::{published_pid, scrub_gate_env};
use super::{
    EXE, HELPER, TIMEOUT, assert_locked, assert_unlocked, fixture_with_bin, gate_cmd, helper,
    init_git_repo, path_with_bin, read_until_line, script, spawn_holder, stop_holder,
};
use nix::sys::signal::{Signal, kill};
use nix::sys::stat::Mode;
use nix::unistd::{Pid, mkfifo};
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn busy_gate_lock_refuses_without_wait_and_proceeds_with_wait() {
    let (dir, bin) = fixture_with_bin();
    init_git_repo(&dir);
    let gate_lock = dir.join("build/gate/.lock");
    let holder = spawn_holder(&gate_lock, "hold-ex");
    let holder_pid = holder.id();

    let refused = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_GATE_RECEIPT", "build/refused")
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains(&format!("pid {holder_pid}")), "{stderr}");
    assert!(!dir.join("order").exists());
    assert!(!dir.join("build/refused").exists());

    // Now with --wait and PROJ_WAIT_DIR: notice appears while waiting and disappears after.
    let waits = dir.join("waits");
    fs::create_dir(&waits).unwrap();
    let mut waiting = gate_cmd(&dir, &bin, &["--fast", "--wait"])
        .env("PROJ_WAIT_DIR", &waits)
        .env("PSIV_GATE_RECEIPT", "build/waited")
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(waiting.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.starts_with("gate: waiting for "), "{line}");
    let wait_files: Vec<_> = fs::read_dir(&waits)
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(
        wait_files.len(),
        1,
        "expected PROJ_WAIT_DIR notice while waiting"
    );

    stop_holder(holder);
    let mut tail = String::new();
    std::io::Read::read_to_string(&mut reader, &mut tail).unwrap();
    let status = waiting.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{tail}");
    assert!(dir.join("build/waited/receipt.json").exists());
    assert!(fs::read_dir(&waits).unwrap().next().is_none());
    assert_unlocked(&gate_lock);
}

#[test]
fn wait_cannot_queue_behind_its_own_inherited_gate_lock() {
    for shared in [true, false] {
        let (dir, bin) = fixture_with_bin();
        init_git_repo(&dir);
        let lock = dir.join("build/gate/.lock");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let alias = dir.join("alias");
        let file = fs::File::create_new(&alias).unwrap();
        fs::hard_link(&alias, &lock).unwrap();
        if shared {
            file.lock_shared().unwrap();
        } else {
            file.lock().unwrap();
        }
        let waits = dir.join("waits");
        fs::create_dir(&waits).unwrap();
        // Transfer the only reference on stdin. No process can release
        // the lock for the gate. Refusal must precede the wait notice.
        let mut child = gate_cmd(&dir, &bin, &["--fast", "--wait"])
            .env("PROJ_WAIT_DIR", &waits)
            .env("PSIV_GATE_RECEIPT", "build/refused")
            .stdin(file)
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut first)
            .unwrap();
        if !first.is_empty() {
            let _ = child.kill();
        }
        let out = child.wait_with_output().unwrap();
        assert!(first.is_empty(), "unexpected wait notice: {first}");
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("inherited lock"), "{stderr}");
        assert!(!dir.join("order").exists());
        assert!(!dir.join("build/refused").exists());
        assert!(fs::read_dir(&waits).unwrap().next().is_none());
        assert_unlocked(&lock);
    }
}

#[test]
fn full_gate_queues_at_rank_0_and_fast_queues_at_rank_2_beside_python_holder() {
    for (args, expected_rank) in [(vec![], 0usize), (vec!["--fast"], 2usize)] {
        let (dir, bin) = fixture_with_bin();
        init_git_repo(&dir);
        let heavy = dir.join("build/continuation-heavy.lock");
        let mut py_holder = Command::new(EXE)
            .current_dir(&dir)
            .args([
                "lock",
                "run",
                "--class",
                "python",
                "--",
                "sh",
                "-c",
                "echo held; read line || true",
            ])
            .env("PSIV_HEAVY_LOCK", &heavy)
            .env_remove("PSIV_HEAVY_LOCK_HELD")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut holder_out = BufReader::new(py_holder.stdout.take().unwrap());
        let mut line = String::new();
        holder_out.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "held");

        let mut child = gate_cmd(&dir, &bin, &args)
            .env("PSIV_HEAVY_LOCK", &heavy)
            .env("PSIV_GATE_RECEIPT", "build/ranked")
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut notice = String::new();
        reader.read_line(&mut notice).unwrap();
        assert!(notice.contains("waiting for "), "{notice}");
        assert!(!dir.join("order").exists());

        let queue_dir = PathBuf::from(format!("{}.queue", heavy.display()));
        let entries: Vec<_> = fs::read_dir(&queue_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().into_string().unwrap())
            .filter(|name| name.ends_with("-exclusive"))
            .collect();
        assert_eq!(entries.len(), 1, "{entries:?}");
        let rank: usize = entries[0].split('-').next().unwrap().parse().unwrap();
        assert_eq!(rank, expected_rank, "entry {}", entries[0]);

        drop(py_holder.stdin.take());
        assert!(py_holder.wait().unwrap().success());
        let mut tail = String::new();
        std::io::Read::read_to_string(&mut reader, &mut tail).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(0), "{tail}");
        assert!(dir.join("build/ranked/receipt.json").exists());
    }
}

#[test]
fn gate_lock_before_heavy_lock_avoids_deadlock_with_old_gate() {
    let (dir, bin) = fixture_with_bin();
    init_git_repo(&dir);
    let gate_lock = dir.join("build/gate/.lock");
    let heavy_lock = dir.join("build/continuation-heavy.lock");
    fs::create_dir_all(gate_lock.parent().unwrap()).unwrap();
    let heavy_holder = spawn_holder(&heavy_lock, "hold-ex");

    let mut old_gate = helper()
        .env(HELPER, "old-gate")
        .env("GATE_LOCK", &gate_lock)
        .env("HEAVY_LOCK", &heavy_lock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut old_out = BufReader::new(old_gate.stdout.take().unwrap());
    read_until_line(&mut old_out, "gate");

    let mut new_gate = gate_cmd(&dir, &bin, &["--fast", "--wait"])
        .env("PSIV_GATE_RECEIPT", "build/new")
        .spawn()
        .unwrap();
    let mut new_out = BufReader::new(new_gate.stdout.take().unwrap());
    let mut line = String::new();
    new_out.read_line(&mut line).unwrap();
    assert!(line.contains("waiting for "), "{line}");

    // Free heavy lock; new gate waiting on gate lock must leave heavy lock completely free.
    stop_holder(heavy_holder);
    for _ in 0..5 {
        assert_unlocked(&heavy_lock);
        thread::sleep(Duration::from_millis(20));
    }

    writeln!(old_gate.stdin.as_mut().unwrap(), "go").unwrap();
    drop(old_gate.stdin.take());
    read_until_line(&mut old_out, "ran");
    assert!(old_gate.wait().unwrap().success());

    let mut tail = String::new();
    std::io::Read::read_to_string(&mut new_out, &mut tail).unwrap();
    assert_eq!(new_gate.wait().unwrap().code(), Some(0), "{tail}");
    assert!(dir.join("build/new/receipt.json").exists());
}

#[test]
fn nested_class_mismatch_busy_gate_lock_same_inode_and_non_regular_locks_refuse() {
    let (dir, bin) = fixture_with_bin();
    init_git_repo(&dir);
    let heavy = dir.join("build/continuation-heavy.lock");
    fs::create_dir_all(heavy.parent().unwrap()).unwrap();
    let canonical_heavy = fs::canonicalize(heavy.parent().unwrap())
        .unwrap()
        .join("continuation-heavy.lock");

    // 1. Nested under a build-class holder refuses with exit 2.
    let build_refused = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_HEAVY_LOCK_HELD", &canonical_heavy)
        .env("PSIV_HEAVY_LOCK_CLASS", "build")
        .output()
        .unwrap();
    assert_eq!(build_refused.status.code(), Some(2), "{build_refused:?}");
    assert!(
        String::from_utf8_lossy(&build_refused.stderr)
            .contains("an exclusive run was started under a build-class holder")
    );
    assert!(!dir.join("order").exists());
    assert_unlocked(&dir.join("build/gate/.lock"));

    // 2. Nested exclusive refuses a busy gate lock immediately even with --wait.
    let gate_lock = dir.join("build/gate/.lock");
    let holder = spawn_holder(&gate_lock, "hold-ex");
    let began = Instant::now();
    let busy_nested = gate_cmd(&dir, &bin, &["--fast", "--wait"])
        .env("PSIV_HEAVY_LOCK_HELD", &canonical_heavy)
        .env("PSIV_HEAVY_LOCK_CLASS", "exclusive")
        .output()
        .unwrap();
    assert!(began.elapsed() < Duration::from_secs(5));
    assert_eq!(busy_nested.status.code(), Some(2), "{busy_nested:?}");
    assert!(String::from_utf8_lossy(&busy_nested.stderr).contains(&format!("pid {}", holder.id())));
    assert!(!dir.join("order").exists());
    stop_holder(holder);

    // 3. PSIV_HEAVY_LOCK resolving to build/gate/.lock via direct path, symlink, or hardlink refuses.
    let sym_to_gate = dir.join("build/heavy-symlink.lock");
    symlink(&gate_lock, &sym_to_gate).unwrap();
    let hard_to_gate = dir.join("build/heavy-hardlink.lock");
    fs::hard_link(&gate_lock, &hard_to_gate).unwrap();
    for target in [&gate_lock, &sym_to_gate, &hard_to_gate] {
        let same = gate_cmd(&dir, &bin, &["--fast"])
            .env("PSIV_HEAVY_LOCK", target)
            .output()
            .unwrap();
        assert_eq!(same.status.code(), Some(2), "{target:?}: {same:?}");
        assert!(
            String::from_utf8_lossy(&same.stderr).contains("same file"),
            "{target:?}: {same:?}"
        );
        assert!(!dir.join("order").exists());
        assert_unlocked(&gate_lock);
    }

    // 4. Non-regular heavy lock file (FIFO) refuses cleanly without running commands.
    let fifo_heavy = dir.join("build/heavy.fifo");
    mkfifo(&fifo_heavy, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
    let non_regular_heavy = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_HEAVY_LOCK", &fifo_heavy)
        .output()
        .unwrap();
    assert_eq!(
        non_regular_heavy.status.code(),
        Some(2),
        "{non_regular_heavy:?}"
    );
    assert!(
        String::from_utf8_lossy(&non_regular_heavy.stderr).contains("expected a regular lock file"),
        "{non_regular_heavy:?}"
    );
    assert!(!dir.join("order").exists());
    assert_unlocked(&gate_lock);
    assert!(!dir.join("build/heavy.fifo.mutex").exists());

    // 5. Non-regular gate lock file (symlink to /dev/null) refuses cleanly.
    let (dev_dir, dev_bin) = fixture_with_bin();
    init_git_repo(&dev_dir);
    fs::create_dir_all(dev_dir.join("build/gate")).unwrap();
    symlink("/dev/null", dev_dir.join("build/gate/.lock")).unwrap();
    let non_regular_gate = gate_cmd(&dev_dir, &dev_bin, &["--fast"]).output().unwrap();
    assert_eq!(
        non_regular_gate.status.code(),
        Some(2),
        "{non_regular_gate:?}"
    );
    assert!(
        String::from_utf8_lossy(&non_regular_gate.stderr).contains("expected a regular lock file"),
        "{non_regular_gate:?}"
    );
    assert!(!dev_dir.join("order").exists());
}

#[test]
fn unvalidated_marker_is_never_trusted_for_gate_and_real_exclusive_ancestor_succeeds() {
    let (dir, bin) = fixture_with_bin();
    init_git_repo(&dir);
    fs::create_dir_all(dir.join("build")).unwrap();
    let heavy = fs::canonicalize(dir.join("build"))
        .unwrap()
        .join("continuation-heavy.lock");
    let path = path_with_bin(&bin);

    // 1. Forged marker with absent heavy lock file -> refused, file NOT created.
    let absent = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_HEAVY_LOCK_HELD", &heavy)
        .env("PSIV_HEAVY_LOCK_CLASS", "exclusive")
        .output()
        .unwrap();
    assert_eq!(absent.status.code(), Some(2), "{absent:?}");
    assert!(String::from_utf8_lossy(&absent.stderr).contains("without an exclusive ancestor lock"));
    assert!(!heavy.exists());
    assert!(!dir.join("order").exists());
    assert_unlocked(&dir.join("build/gate/.lock"));

    // 2. Forged marker with parent holding OPEN UNLOCKED heavy file -> refused.
    let mut unlocked_cmd = helper();
    scrub_gate_env(&mut unlocked_cmd);
    let unlocked_parent = unlocked_cmd
        .current_dir(&dir)
        .env(HELPER, "nested-parent")
        .env("LOCK_PATH", &heavy)
        .env("LOCK_MODE", "none")
        .env("GATE_ARGS", "--fast")
        .env("SET_HELD", &heavy)
        .env("SET_CLASS", "exclusive")
        .env("PATH", &path)
        .env("PSIV_GATE_RECEIPT", "build/nested-unlocked")
        .output()
        .unwrap();
    assert_eq!(
        unlocked_parent.status.code(),
        Some(2),
        "{unlocked_parent:?}"
    );
    assert!(
        String::from_utf8_lossy(&unlocked_parent.stderr)
            .contains("without an exclusive ancestor lock")
    );
    assert!(!dir.join("build/nested-unlocked").exists());
    assert_unlocked(&dir.join("build/gate/.lock"));

    // 3. Forged marker with parent holding EXCLUSIVE lock only on an UNRELATED inode -> refused.
    let unrelated_file = dir.join("build/unrelated.lock");
    let mut unrelated_cmd = helper();
    scrub_gate_env(&mut unrelated_cmd);
    let unrelated_parent = unrelated_cmd
        .current_dir(&dir)
        .env(HELPER, "nested-parent")
        .env("LOCK_PATH", &heavy)
        .env("LOCK_MODE", "none")
        .env("UNRELATED_LOCK_PATH", &unrelated_file)
        .env("GATE_ARGS", "--fast")
        .env("SET_HELD", &heavy)
        .env("SET_CLASS", "exclusive")
        .env("PATH", &path)
        .env("PSIV_GATE_RECEIPT", "build/nested-unrelated")
        .output()
        .unwrap();
    assert_eq!(
        unrelated_parent.status.code(),
        Some(2),
        "{unrelated_parent:?}"
    );
    assert!(
        String::from_utf8_lossy(&unrelated_parent.stderr)
            .contains("without an exclusive ancestor lock")
    );
    assert!(!dir.join("build/nested-unrelated").exists());

    // 4. Forged marker with an UNRELATED sibling process holding exclusive lock -> refused.
    let unrelated = spawn_holder(&heavy, "hold-ex");
    let sibling = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_HEAVY_LOCK_HELD", &heavy)
        .env("PSIV_HEAVY_LOCK_CLASS", "exclusive")
        .output()
        .unwrap();
    assert_eq!(sibling.status.code(), Some(2), "{sibling:?}");
    assert!(
        String::from_utf8_lossy(&sibling.stderr).contains("without an exclusive ancestor lock")
    );
    assert!(!dir.join("order").exists());
    stop_holder(unrelated);

    // 5. Forged marker with parent holding ONLY a shared lock -> refused.
    let mut sh_cmd = helper();
    scrub_gate_env(&mut sh_cmd);
    let shared_parent = sh_cmd
        .current_dir(&dir)
        .env(HELPER, "nested-parent")
        .env("LOCK_PATH", &heavy)
        .env("LOCK_MODE", "sh")
        .env("GATE_ARGS", "--fast")
        .env("SET_HELD", &heavy)
        .env("SET_CLASS", "exclusive")
        .env("PATH", &path)
        .env("PSIV_GATE_RECEIPT", "build/nested-sh")
        .output()
        .unwrap();
    assert_eq!(shared_parent.status.code(), Some(2), "{shared_parent:?}");
    assert!(
        String::from_utf8_lossy(&shared_parent.stderr)
            .contains("without an exclusive ancestor lock")
    );
    assert!(!dir.join("build/nested-sh").exists());
    assert_unlocked(&dir.join("build/gate/.lock"));

    // 6. Forged marker with self-only inherited exclusive lock (no ancestor holds it) -> refused.
    let mut self_cmd = helper();
    scrub_gate_env(&mut self_cmd);
    let self_only = self_cmd
        .current_dir(&dir)
        .env(HELPER, "self-locked-exec")
        .env("LOCK_PATH", &heavy)
        .env("GATE_ARGS", "--fast")
        .env("SET_HELD", &heavy)
        .env("SET_CLASS", "exclusive")
        .env("PATH", &path)
        .env("PSIV_GATE_RECEIPT", "build/nested-self")
        .output()
        .unwrap();
    assert_eq!(self_only.status.code(), Some(2), "{self_only:?}");
    assert!(
        String::from_utf8_lossy(&self_only.stderr).contains("without an exclusive ancestor lock"),
        "{self_only:?}"
    );
    assert!(!dir.join("build/nested-self").exists());
    assert_unlocked(&dir.join("build/gate/.lock"));

    // 7. Genuine exclusive ancestor + matching marker (with explicit and default class) -> succeeds.
    for (set_class, receipt_rel) in [
        (Some("exclusive"), "build/nested-ok"),
        (None, "build/nested-default-class"),
    ] {
        let mut valid_cmd = helper();
        scrub_gate_env(&mut valid_cmd);
        valid_cmd
            .current_dir(&dir)
            .env(HELPER, "nested-parent")
            .env("LOCK_PATH", &heavy)
            .env("LOCK_MODE", "ex")
            .env("GATE_ARGS", "--fast")
            .env("SET_HELD", &heavy)
            .env("PATH", &path)
            .env("PSIV_GATE_RECEIPT", receipt_rel);
        if let Some(class) = set_class {
            valid_cmd.env("SET_CLASS", class);
        }
        let valid_parent = valid_cmd.output().unwrap();
        assert_eq!(
            valid_parent.status.code(),
            Some(0),
            "{receipt_rel}: {valid_parent:?}"
        );
        let r: Value = serde_json::from_str(
            &fs::read_to_string(dir.join(receipt_rel).join("receipt.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(r["heavy_lock_class"], "exclusive");
        assert_unlocked(&dir.join("build/gate/.lock"));
        assert_unlocked(&heavy);
    }

    // 8. End-to-end nested exclusive through real `psiv-gate lock run --class exclusive` succeeds,
    // while `psiv-gate lock run --class build` refuses.
    let mut lock_ex_cmd = Command::new(EXE);
    scrub_gate_env(&mut lock_ex_cmd);
    let lock_ex = lock_ex_cmd
        .current_dir(&dir)
        .args([
            "lock",
            "run",
            "--class",
            "exclusive",
            "--",
            EXE,
            "gate",
            "--fast",
        ])
        .env("PATH", &path)
        .env("PSIV_GATE_RECEIPT", "build/nested-cli-ex")
        .output()
        .unwrap();
    assert_eq!(lock_ex.status.code(), Some(0), "{lock_ex:?}");
    assert!(dir.join("build/nested-cli-ex/receipt.json").exists());
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&heavy);

    let mut lock_build_cmd = Command::new(EXE);
    scrub_gate_env(&mut lock_build_cmd);
    let lock_build = lock_build_cmd
        .current_dir(&dir)
        .args([
            "lock", "run", "--class", "build", "--", EXE, "gate", "--fast",
        ])
        .env("PATH", &path)
        .env("PSIV_GATE_RECEIPT", "build/nested-cli-build")
        .output()
        .unwrap();
    assert_eq!(lock_build.status.code(), Some(2), "{lock_build:?}");
    assert!(
        String::from_utf8_lossy(&lock_build.stderr)
            .contains("an exclusive run was started under a build-class holder"),
        "{lock_build:?}"
    );
    assert!(!dir.join("build/nested-cli-build").exists());

    // 9. Fresh acquisition under an unrelated PSIV_HEAVY_LOCK_HELD + build class acquires its own
    // exclusive lock and stamps child env with the new lock path and exclusive class.
    let fresh = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_HEAVY_LOCK_HELD", dir.join("build/other-repo.lock"))
        .env("PSIV_HEAVY_LOCK_CLASS", "build")
        .env("PSIV_GATE_RECEIPT", "build/fresh-over-foreign")
        .output()
        .unwrap();
    assert_eq!(fresh.status.code(), Some(0), "{fresh:?}");
    let log = fs::read_to_string(dir.join("build/fresh-over-foreign/01-cargo-run.log")).unwrap();
    let expected_slots = psiv_gate::admission::DEFAULT_GODOT_SLOTS;
    assert!(
        log.contains(&format!(
            "class=exclusive slots={expected_slots} held={}",
            heavy.display()
        )),
        "{log}"
    );
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&heavy);
}

#[test]
fn raw_unmarked_parent_holding_heavy_lock_is_refused() {
    for mode in ["ex", "sh"] {
        let (dir, bin) = fixture_with_bin();
        init_git_repo(&dir);
        fs::create_dir_all(dir.join("build")).unwrap();
        let heavy = dir.join("build/continuation-heavy.lock");
        let path = path_with_bin(&bin);

        let mut cmd = helper();
        scrub_gate_env(&mut cmd);
        let out = cmd
            .current_dir(&dir)
            .env(HELPER, "nested-parent")
            .env("LOCK_PATH", &heavy)
            .env("LOCK_MODE", mode)
            .env("GATE_ARGS", "--fast --wait")
            .env("PATH", &path)
            .env("PSIV_GATE_RECEIPT", "build/raw-parent")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{mode}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("already held by your parent pid"),
            "{mode}: {out:?}"
        );
        assert!(!dir.join("order").exists());
        assert!(!dir.join("build/raw-parent").exists());
        assert_unlocked(&dir.join("build/gate/.lock"));
    }
}

#[test]
fn stop_signal_cancels_gate_wait_heavy_wait_and_preflight_promptly() {
    // 1. SIGTERM while waiting on busy gate lock.
    {
        let (dir, bin) = fixture_with_bin();
        init_git_repo(&dir);
        let gate_lock = dir.join("build/gate/.lock");
        let holder = spawn_holder(&gate_lock, "hold-ex");
        let mut child = gate_cmd(&dir, &bin, &["--fast", "--wait"])
            .env("PSIV_GATE_RECEIPT", "build/stopped-gate")
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("gate: waiting for "));

        let began = Instant::now();
        kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(out.status.code(), Some(143), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("stopped by signal 15"));
        assert!(!dir.join("build/stopped-gate").exists());
        stop_holder(holder);
    }

    // 2. SIGTERM while waiting on busy heavy lock: leaves queue, drops PROJ_WAIT_DIR, releases gate lock.
    {
        let (dir, bin) = fixture_with_bin();
        init_git_repo(&dir);
        let heavy = dir.join("build/continuation-heavy.lock");
        let waits = dir.join("waits");
        fs::create_dir(&waits).unwrap();
        let holder = spawn_holder(&heavy, "hold-ex");
        let mut child = gate_cmd(&dir, &bin, &["--fast", "--wait"])
            .env("PROJ_WAIT_DIR", &waits)
            .env("PSIV_GATE_RECEIPT", "build/stopped-heavy")
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("waiting for "));

        let began = Instant::now();
        kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(out.status.code(), Some(143), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("stopped by signal 15"));
        assert!(!dir.join("build/stopped-heavy").exists());
        assert_unlocked(&dir.join("build/gate/.lock"));
        assert!(fs::read_dir(&waits).unwrap().next().is_none());
        let queue_dir = PathBuf::from(format!("{}.queue", heavy.display()));
        let leftover: Vec<_> = fs::read_dir(&queue_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(leftover.is_empty(), "leftover queue entries: {leftover:?}");
        stop_holder(holder);
    }

    // 3. SIGINT during slow preflight probe reaps probe child and exits 130 (not 126).
    {
        let (dir, bin) = fixture_with_bin();
        script(
            &bin,
            "cargo",
            r#"
sleep 30 &
echo $! > sleeper.pid
echo $$ > probe.pid
wait
"#,
        );
        let child = gate_cmd(&dir, &bin, &["--fast"]).spawn().unwrap();
        let deadline = Instant::now() + TIMEOUT;
        let (probe, sleeper) = loop {
            if let (Some(probe), Some(sleeper)) = (
                published_pid(&dir.join("probe.pid")),
                published_pid(&dir.join("sleeper.pid")),
            ) {
                break (probe, sleeper);
            }
            assert!(Instant::now() < deadline, "probe never started");
            thread::sleep(Duration::from_millis(10));
        };
        kill(Pid::from_raw(child.id() as i32), Signal::SIGINT).unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(130), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("stopped by signal 2"));
        for pid in [probe, sleeper] {
            assert_eq!(
                kill(Pid::from_raw(pid), None),
                Err(nix::errno::Errno::ESRCH)
            );
        }
        assert!(!dir.join("build").exists());
    }
}

#[test]
fn stop_signals_during_lanes_reap_escapes_preserve_earliest_signal_and_hold_locks_through_grace() {
    let (dir, bin) = fixture_with_bin();
    init_git_repo(&dir);
    script(
        &bin,
        "cargo",
        r#"
if test "$1" = --version || test "$2" = --version; then exit 0; fi
case "$1" in
test)
    for way in grouped timed session orphaner zombie stubborn; do
        PSIV_GATE_CLI_TEST_CHILD="$way" "$TEST_EXE" --exact child --nocapture &
    done
    wait;;
run)
    sleep 30;;
clippy)
    touch after;;
esac
"#,
    );
    let mut child = gate_cmd(&dir, &bin, &[])
        .env("PSIV_GATE_RECEIPT", "build/stopped-lanes")
        .spawn()
        .unwrap();
    let names = [
        "grouped",
        "timed",
        "session",
        "orphan",
        "zombie",
        "zombie-child",
        "stubborn",
    ];
    let deadline = Instant::now() + TIMEOUT;
    let pids: Vec<i32> = loop {
        let ready: Option<Vec<_>> = names
            .iter()
            .map(|n| published_pid(&dir.join(format!("{n}.pid"))))
            .collect();
        if let Some(pids) = ready {
            break pids;
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "gate died during startup"
        );
        assert!(Instant::now() < deadline, "descendants never started");
        thread::sleep(Duration::from_millis(20));
    };

    let pid = Pid::from_raw(child.id() as i32);
    let began = Instant::now();
    kill(pid, Signal::SIGTERM).unwrap();
    thread::sleep(Duration::from_millis(500));
    // Follow-up signals must keep BOTH locks held through the 5s kill grace
    // and must NEVER overwrite the earliest stop signal (SIGTERM = 15).
    for sig in [Signal::SIGINT, Signal::SIGHUP] {
        assert_locked(&dir.join("build/gate/.lock"));
        assert_locked(&dir.join("build/continuation-heavy.lock"));
        kill(pid, sig).unwrap();
        thread::sleep(Duration::from_millis(100));
    }

    let out: Output = child.wait_with_output().unwrap();
    assert!(began.elapsed() >= Duration::from_secs(5));
    assert_eq!(out.status.code(), Some(143), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("stopped by signal 15"));
    for p in pids {
        assert_eq!(
            kill(Pid::from_raw(p), None),
            Err(nix::errno::Errno::ESRCH),
            "descendant {p} outlived gate"
        );
    }
    assert!(!dir.join("after").exists());
    assert!(!dir.join("woke").exists());
    assert!(!dir.join("build/stopped-lanes/receipt.json").exists());
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&dir.join("build/continuation-heavy.lock"));
}

#[test]
fn exited_probe_cannot_keep_the_gate_waiting_on_an_inherited_pipe() {
    let (dir, bin) = fixture_with_bin();
    init_git_repo(&dir);
    fs::rename(bin.join("cargo"), bin.join("real-cargo")).unwrap();
    script(
        &bin,
        "cargo",
        r#"
if test "$1" = --version; then
    sleep 12 &
    echo "$!" > leftover.pid
    exit 0
fi
exec real-cargo "$@"
"#,
    );
    let started = Instant::now();
    let out = gate_cmd(&dir, &bin, &["--fast"]).output().unwrap();
    let elapsed = started.elapsed();
    assert!(out.status.success(), "{out:?}");
    let pid = published_pid(&dir.join("leftover.pid")).unwrap();
    assert_eq!(
        kill(Pid::from_raw(pid), None),
        Err(nix::errno::Errno::ESRCH)
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "gate waited for the inherited pipe: {elapsed:?}"
    );
}

#[test]
fn git_directory_discovery_stops_before_admission() {
    let (dir, bin) = fixture_with_bin();
    script(
        &bin,
        "git",
        r#"
if test "$3" = --git-common-dir; then
    echo "$$" > discovery.pid
    exec sleep 12
fi
exit 1
"#,
    );
    let child = gate_cmd(&dir, &bin, &["--wait"]).spawn().unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let pid = loop {
        if let Some(pid) = published_pid(&dir.join("discovery.pid")) {
            break pid;
        }
        assert!(Instant::now() < deadline, "Git discovery never started");
        thread::sleep(Duration::from_millis(10));
    };
    let stopped = Instant::now();
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let out = child.wait_with_output().unwrap();
    let elapsed = stopped.elapsed();
    assert_eq!(out.status.code(), Some(143), "{out:?}");
    assert!(!dir.join("build").exists());
    assert!(!dir.join("order").exists());
    assert_eq!(
        kill(Pid::from_raw(pid), None),
        Err(nix::errno::Errno::ESRCH)
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "gate waited on Git after TERM: {elapsed:?}"
    );
}

#[test]
fn gate_accepts_forwarded_and_zero_count_nested_exclusive_grants_and_refuses_forged_build_grant() {
    use nix::sys::socket::{AddressFamily, SockFlag, SockType, socketpair};
    use psiv_gate::handoff::{ReceivedGrant, recv_grant};
    use std::os::fd::AsRawFd;
    use std::path::Path;

    fn acquire_grant(lock: &Path, class: &str, extra_env: &[(&str, &str)]) -> ReceivedGrant {
        let (parent_sock, child_sock) = socketpair(
            AddressFamily::Unix,
            SockType::SeqPacket,
            None,
            SockFlag::SOCK_CLOEXEC,
        )
        .expect("create seqpacket pair");
        let mut cmd = Command::new("sh");
        scrub_gate_env(&mut cmd);
        cmd.args([
            "-c",
            "exec 3<&0 0</dev/null; exec \"$1\" lock acquire --class \"$2\" 3",
            "_",
            EXE,
            class,
        ])
        .env("PSIV_HEAVY_LOCK", lock)
        .stdin(Stdio::from(child_sock))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        for &(k, v) in extra_env {
            cmd.env(k, v);
        }
        let child = cmd.spawn().expect("spawn lock acquire helper");
        drop(cmd);
        let received = recv_grant(parent_sock.as_raw_fd()).expect("receive forwarded grant");
        drop(parent_sock);
        let out = child.wait_with_output().expect("reap lock acquire helper");
        assert!(
            out.status.success(),
            "lock acquire failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        received
    }

    let (dir, bin) = fixture_with_bin();
    init_git_repo(&dir);
    fs::create_dir_all(dir.join("build")).unwrap();
    let heavy = fs::canonicalize(dir.join("build"))
        .unwrap()
        .join("continuation-heavy.lock");
    let heavy_str = heavy.to_string_lossy().into_owned();
    let path = path_with_bin(&bin);

    // 1. Forwarded `exclusive` grant (helper reaped): direct `gate --fast` and
    // zero-count nested `lock run --class exclusive -- gate --fast` both succeed.
    let forwarded_excl = acquire_grant(&heavy, "exclusive", &[]);
    assert_eq!(forwarded_excl.fds.len(), 1);
    let zero_nested = acquire_grant(
        &heavy,
        "exclusive",
        &[
            ("PSIV_HEAVY_LOCK_HELD", heavy_str.as_str()),
            ("PSIV_HEAVY_LOCK_CLASS", "exclusive"),
        ],
    );
    assert!(zero_nested.grant.nested && zero_nested.grant.count == 0);

    let direct = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_HEAVY_LOCK", &heavy)
        .env("PSIV_HEAVY_LOCK_HELD", &heavy)
        .env("PSIV_HEAVY_LOCK_CLASS", "exclusive")
        .env("PSIV_GATE_RECEIPT", "build/forwarded-excl")
        .output()
        .unwrap();
    assert_eq!(direct.status.code(), Some(0), "{direct:?}");
    assert!(dir.join("build/forwarded-excl/receipt.json").exists());

    let mut nested_cmd = Command::new(EXE);
    scrub_gate_env(&mut nested_cmd);
    let via_zero_nested = nested_cmd
        .current_dir(&dir)
        .args([
            "lock",
            "run",
            "--class",
            "exclusive",
            "--",
            EXE,
            "gate",
            "--fast",
        ])
        .env("PATH", &path)
        .env("PSIV_HEAVY_LOCK", &heavy)
        .env("PSIV_HEAVY_LOCK_HELD", &heavy)
        .env("PSIV_HEAVY_LOCK_CLASS", "exclusive")
        .env("PSIV_GATE_RECEIPT", "build/zero-nested-excl")
        .output()
        .unwrap();
    assert_eq!(
        via_zero_nested.status.code(),
        Some(0),
        "{via_zero_nested:?}"
    );
    assert!(dir.join("build/zero-nested-excl/receipt.json").exists());
    forwarded_excl.fds.close_all();
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&heavy);

    // 2. Forwarded `build` grant with forged `PSIV_HEAVY_LOCK_CLASS=exclusive` refuses.
    let forwarded_build = acquire_grant(&heavy, "build", &[("PSIV_LOCK_UNITS", "12")]);
    assert_eq!(forwarded_build.fds.len(), 8);
    let forged = gate_cmd(&dir, &bin, &["--fast"])
        .env("PSIV_HEAVY_LOCK", &heavy)
        .env("PSIV_LOCK_UNITS", "12")
        .env("PSIV_HEAVY_LOCK_HELD", &heavy)
        .env("PSIV_HEAVY_LOCK_CLASS", "exclusive")
        .env("PSIV_GATE_RECEIPT", "build/forged-excl")
        .output()
        .unwrap();
    assert_eq!(forged.status.code(), Some(2), "{forged:?}");
    assert!(
        String::from_utf8_lossy(&forged.stderr).contains("without an exclusive ancestor lock"),
        "{forged:?}"
    );
    assert!(!dir.join("build/forged-excl").exists());
    forwarded_build.fds.close_all();
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&heavy);
}
