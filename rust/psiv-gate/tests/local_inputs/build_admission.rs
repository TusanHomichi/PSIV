//! Controlled heavy-lock refusal, forged-marker, and contention tests for
//! `local_inputs::build_with_lock_options`.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use psiv_gate::admission::queue_dir;
use psiv_gate::handoff::{ReceivedGrant, recv_grant};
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

#[test]
fn build_command_refuses_forged_build_class_under_non_build_shared_ancestor() {
    let fx = BuildCommandFixture::new("li-forged-shared-class");
    let canonical_root = fs::canonicalize(&fx.repo.root).unwrap();
    let lock = canonical_root.join("locks/heavy.lock");
    let bin_dir = fx.repo.root.join("fake-bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let ran_marker = fx.repo.root.join("cargo-ran");
    let fake_cargo = bin_dir.join("cargo");
    fs::write(
        &fake_cargo,
        format!(
            "#!/bin/sh\nset -eu\ntouch '{}'\nmkdir -p \"$1\" 2>/dev/null || true\n",
            ran_marker.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o700)).unwrap();
    }

    // Acquire a legitimate 3-unit `python` ancestor reservation (LOCK_SH on
    // `heavy.lock` + `.unit*` files recording `python`), then forge
    // `PSIV_HEAVY_LOCK_CLASS=build` (7 units) when running `local-inputs link`.
    let mut cmd = Command::new(EXE);
    scrub_lock_env(&mut cmd);
    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = cmd
        .args([
            "lock",
            "run",
            "--class",
            "python",
            "--",
            "env",
            "PSIV_HEAVY_LOCK_CLASS=build",
            EXE,
            "local-inputs",
            "link",
        ])
        .current_dir(&fx.tree)
        .env("PATH", path_env)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "12")
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "forged build class under python ancestor must fail"
    );
    assert!(
        !ran_marker.exists(),
        "builder must not run under a python-class ancestor"
    );
}

fn write_link_fake_cargo(bin_dir: &Path) -> OsString {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(bin_dir).unwrap();
    let cargo = bin_dir.join("cargo");
    fs::write(
        &cargo,
        r#"#!/bin/sh
set -eu
out=""
for arg in "$@"; do
    out="$arg"
done
mkdir -p "$out"
printf 'built\n' > "$out/pack.txt"
if [ -n "${PSIV_TEST_CARGO_RECORD-}" ]; then
    printf '%s\n%s\n%s\n' "${PSIV_HEAVY_LOCK_HELD-}" "${PSIV_HEAVY_LOCK_CLASS-}" "${PSIV_HEAVY_LOCK_SLOTS-}" > "$PSIV_TEST_CARGO_RECORD"
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).unwrap();
    format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    )
    .into()
}

fn acquire_forwarded_grant(lock: &Path, class: &str, extra_env: &[(&str, &str)]) -> ReceivedGrant {
    use nix::sys::socket::{AddressFamily, SockFlag, SockType, socketpair};

    let (parent_sock, child_sock) = socketpair(
        AddressFamily::Unix,
        SockType::SeqPacket,
        None,
        SockFlag::SOCK_CLOEXEC,
    )
    .expect("create seqpacket pair");
    let mut cmd = Command::new("sh");
    scrub_lock_env(&mut cmd);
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
    let received = recv_grant(parent_sock.as_raw_fd()).expect("receive forwarded lock grant");
    drop(parent_sock);
    let output = child.wait_with_output().expect("reap lock acquire helper");
    assert!(
        output.status.success(),
        "lock acquire helper failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    received
}

#[test]
fn build_command_enforces_ancestor_class_and_budget_across_forgeries() {
    let fx = BuildCommandFixture::new("li-ancestor-budget-forgeries");
    let canonical_root = fs::canonicalize(&fx.repo.root).unwrap();
    let lock = canonical_root.join("locks/heavy.lock");
    let path_env = write_link_fake_cargo(&fx.repo.root.join("fake-bin"));
    let record = fx.repo.root.join("cargo-ran");

    // 1. Forged `build` under unbudgeted `python` ancestor (`.classN`) refuses.
    let mut unbudgeted_py = Command::new(EXE);
    scrub_lock_env(&mut unbudgeted_py);
    let out = unbudgeted_py
        .args([
            "lock",
            "run",
            "--class",
            "python",
            "--",
            "env",
            "PSIV_HEAVY_LOCK_CLASS=build",
            EXE,
            "local-inputs",
            "link",
        ])
        .current_dir(&fx.tree)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("without an ancestor lock"),
        "{out:?}"
    );
    assert!(!record.exists());

    // 2. Unbudgeted `build` ancestor (`.classN`, 0 units) refuses when child requires PSIV_LOCK_UNITS=12.
    let mut unbudgeted_build = Command::new(EXE);
    scrub_lock_env(&mut unbudgeted_build);
    let out = unbudgeted_build
        .args([
            "lock",
            "run",
            "--class",
            "build",
            "--",
            "env",
            "PSIV_LOCK_UNITS=12",
            EXE,
            "local-inputs",
            "link",
        ])
        .current_dir(&fx.tree)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("PSIV_LOCK_UNITS=12"),
        "{out:?}"
    );
    assert!(!record.exists());

    // 3. Budget-mismatched `build` ancestor (PSIV_LOCK_UNITS=16) refuses under PSIV_LOCK_UNITS=12.
    let mut mismatch = Command::new(EXE);
    scrub_lock_env(&mut mismatch);
    let out = mismatch
        .args([
            "lock",
            "run",
            "--class",
            "build",
            "--",
            "env",
            "PSIV_LOCK_UNITS=12",
            EXE,
            "local-inputs",
            "link",
        ])
        .current_dir(&fx.tree)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "16")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("PSIV_LOCK_UNITS=12"),
        "{out:?}"
    );
    assert!(!record.exists());

    // 4. Unrelated sibling holding a real 7-unit `build` lock while ancestor holds 3-unit `python`
    // + forged `CLASS=build` (including via a zero-count nested intermediate `lock run --class build`)
    // must refuse rather than borrowing the sibling's budget.
    let mut sibling_cmd = Command::new(EXE);
    scrub_lock_env(&mut sibling_cmd);
    let mut sibling = sibling_cmd
        .args([
            "lock",
            "run",
            "--class",
            "build",
            "--",
            "sh",
            "-c",
            "echo held; read line || true",
        ])
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "12")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut sibling_out = BufReader::new(sibling.stdout.take().unwrap());
    let mut line = String::new();
    sibling_out.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "held");

    let mut nested_forged = Command::new(EXE);
    scrub_lock_env(&mut nested_forged);
    let out = nested_forged
        .args([
            "lock",
            "run",
            "--class",
            "python",
            "--",
            "env",
            "PSIV_HEAVY_LOCK_CLASS=build",
            EXE,
            "lock",
            "run",
            "--class",
            "build",
            "--",
            EXE,
            "local-inputs",
            "link",
        ])
        .current_dir(&fx.tree)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "12")
        .output()
        .unwrap();
    drop(sibling.stdin.take());
    assert!(sibling.wait().unwrap().success());
    assert!(!out.status.success(), "{out:?}");
    assert!(!record.exists());
    assert_unlocked(&lock);
}

#[test]
fn build_command_accepts_forwarded_grants_and_zero_count_nested_ancestors() {
    let fx = BuildCommandFixture::new("li-forwarded-and-zero-nested");
    let canonical_root = fs::canonicalize(&fx.repo.root).unwrap();
    let lock = canonical_root.join("locks/heavy.lock");
    let lock_str = lock.to_string_lossy().into_owned();
    let path_env = write_link_fake_cargo(&fx.repo.root.join("fake-bin"));
    let record = fx.repo.root.join("cargo-ran");

    // 1. Forwarded budgeted `build` grant via SCM_RIGHTS (original acquirer helper reaped):
    // direct child with matching PSIV_LOCK_UNITS=12 succeeds.
    let forwarded_build = acquire_forwarded_grant(&lock, "build", &[("PSIV_LOCK_UNITS", "12")]);
    assert_eq!(forwarded_build.grant.lock_class, "build");
    assert!(!forwarded_build.grant.nested);
    assert_eq!(forwarded_build.fds.len(), 8);

    // Zero-count nested `lock acquire` under the forwarded grant transfers 0 FDs.
    let zero_nested = acquire_forwarded_grant(
        &lock,
        "build",
        &[
            ("PSIV_LOCK_UNITS", "12"),
            (reservation::HELD, lock_str.as_str()),
            (reservation::CLASS, "build"),
        ],
    );
    assert!(zero_nested.grant.nested);
    assert_eq!(zero_nested.grant.count, 0);
    assert!(zero_nested.fds.is_empty());

    let mut direct = Command::new(EXE);
    scrub_lock_env(&mut direct);
    let out = direct
        .args(["local-inputs", "link"])
        .current_dir(&fx.tree)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "12")
        .env(reservation::HELD, &lock)
        .env(reservation::CLASS, "build")
        .env(reservation::SLOTS, "0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let rec = fs::read_to_string(&record).unwrap();
    assert!(rec.contains("\nbuild\n0\n"), "{rec}");

    // 2. Zero-count nested intermediate `lock run --class build` (holds 0 FDs itself;
    // grandparent test process holds the 8 forwarded FDs) succeeds on a new revision.
    fx.repo.commit("rust/psiv-pack/src/lib.rs", "// rev 2\n");
    let wt2 = fx.repo.worktree("wt-zero-nested");
    let _ = fs::remove_file(&record);
    let mut via_zero_nested = Command::new(EXE);
    scrub_lock_env(&mut via_zero_nested);
    let out = via_zero_nested
        .args([
            "lock",
            "run",
            "--class",
            "build",
            "--",
            EXE,
            "local-inputs",
            "link",
        ])
        .current_dir(&wt2)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "12")
        .env(reservation::HELD, &lock)
        .env(reservation::CLASS, "build")
        .env(reservation::SLOTS, "0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(record.exists());

    // 3. Budgeted forwarded `build` ancestor also satisfies an unbudgeted child (`PSIV_LOCK_UNITS` unset).
    fx.repo.commit("rust/psiv-pack/src/lib.rs", "// rev 3\n");
    let wt3 = fx.repo.worktree("wt-budget-to-unbudgeted");
    let _ = fs::remove_file(&record);
    let mut unbudgeted_child = Command::new(EXE);
    scrub_lock_env(&mut unbudgeted_child);
    let out = unbudgeted_child
        .args(["local-inputs", "link"])
        .current_dir(&wt3)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env(reservation::HELD, &lock)
        .env(reservation::CLASS, "build")
        .env(reservation::SLOTS, "0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(record.exists());
    forwarded_build.fds.close_all();
    assert_unlocked(&lock);

    // 4. Forwarded unbudgeted `build` grant (1 main + 1 `.classN`) succeeds without budget,
    // and refuses when child requests `PSIV_LOCK_UNITS=12`.
    let forwarded_nobudget = acquire_forwarded_grant(&lock, "build", &[]);
    assert_eq!(forwarded_nobudget.fds.len(), 2);
    fx.repo.commit("rust/psiv-pack/src/lib.rs", "// rev 4\n");
    let wt4 = fx.repo.worktree("wt-nobudget");
    let _ = fs::remove_file(&record);
    let mut budgeted_rejected = Command::new(EXE);
    scrub_lock_env(&mut budgeted_rejected);
    let out = budgeted_rejected
        .args(["local-inputs", "link"])
        .current_dir(&wt4)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "12")
        .env(reservation::HELD, &lock)
        .env(reservation::CLASS, "build")
        .env(reservation::SLOTS, "0")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(!record.exists());

    let mut unbudgeted_ok = Command::new(EXE);
    scrub_lock_env(&mut unbudgeted_ok);
    let out = unbudgeted_ok
        .args(["local-inputs", "link"])
        .current_dir(&wt4)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env(reservation::HELD, &lock)
        .env(reservation::CLASS, "build")
        .env(reservation::SLOTS, "0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(record.exists());
    forwarded_nobudget.fds.close_all();
    assert_unlocked(&lock);

    // 5. Forwarded `exclusive` grant (1 main `LOCK_EX`) satisfies nested `build` even with budget.
    let forwarded_excl = acquire_forwarded_grant(&lock, "exclusive", &[("PSIV_LOCK_UNITS", "12")]);
    assert_eq!(forwarded_excl.fds.len(), 1);
    fx.repo.commit("rust/psiv-pack/src/lib.rs", "// rev 5\n");
    let wt5 = fx.repo.worktree("wt-forwarded-excl");
    let _ = fs::remove_file(&record);
    let mut under_excl = Command::new(EXE);
    scrub_lock_env(&mut under_excl);
    let out = under_excl
        .args(["local-inputs", "link"])
        .current_dir(&wt5)
        .env("PATH", &path_env)
        .env("PSIV_TEST_CARGO_RECORD", &record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "12")
        .env(reservation::HELD, &lock)
        .env(reservation::CLASS, "exclusive")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let rec = fs::read_to_string(&record).unwrap();
    assert!(rec.contains("\nexclusive\n"), "{rec}");
    forwarded_excl.fds.close_all();
    assert_unlocked(&lock);
}

const INHERITED_HELPER_ENV: &str = "PSIV_LI_TEST_INHERITED_HELPER";
const INHERITED_MODE_ENV: &str = "PSIV_LI_TEST_INHERITED_MODE";
const INHERITED_LOCK_ENV: &str = "PSIV_LI_TEST_INHERITED_LOCK";
const INHERITED_WORKTREE_ENV: &str = "PSIV_LI_TEST_INHERITED_WORKTREE";
const INHERITED_PATH_ENV: &str = "PSIV_LI_TEST_INHERITED_PATH";
const INHERITED_RECORD_ENV: &str = "PSIV_LI_TEST_INHERITED_RECORD";

/// Self-spawned single-threaded helper for testing inherited (non-CLOEXEC)
/// grant descriptors across `exec` without leaking open descriptors in the
/// parallel test runner. Does nothing when invoked directly by `cargo test`.
#[test]
fn inherited_grant_helper() {
    if std::env::var_os(INHERITED_HELPER_ENV).is_none() {
        return;
    }
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    use std::os::unix::process::CommandExt;

    let mode = std::env::var(INHERITED_MODE_ENV).expect("mode");
    let lock = PathBuf::from(std::env::var_os(INHERITED_LOCK_ENV).expect("lock"));
    let worktree = PathBuf::from(std::env::var_os(INHERITED_WORKTREE_ENV).expect("worktree"));
    let path_env = std::env::var_os(INHERITED_PATH_ENV).expect("path");
    let record = std::env::var_os(INHERITED_RECORD_ENV).expect("record");

    let received = acquire_forwarded_grant(&lock, "build", &[("PSIV_LOCK_UNITS", "12")]);
    assert_eq!(received.fds.len(), 8);
    for &fd in received.fds.as_slice() {
        fcntl(fd, FcntlArg::F_SETFD(FdFlag::empty())).expect("clear FD_CLOEXEC");
    }
    // Keep the inherited descriptors open across `exec()`.
    std::mem::forget(received);

    let mut cmd = match mode.as_str() {
        "parent-shell" => {
            // Trailing status assignment disables dash/bash implicit-exec so
            // `sh` remains alive as the parent holding the inherited FDs.
            let mut c = Command::new("sh");
            c.args([
                "-c",
                "\"$1\" local-inputs link; rc=$?; exit \"$rc\"",
                "_",
                EXE,
            ]);
            c
        }
        "self-exec" => {
            let mut c = Command::new(EXE);
            c.args(["local-inputs", "link"]);
            c
        }
        other => panic!("unknown helper mode: {other}"),
    };
    scrub_lock_env(&mut cmd);
    cmd.current_dir(&worktree)
        .env("PATH", path_env)
        .env("PSIV_TEST_CARGO_RECORD", record)
        .env("PSIV_HEAVY_LOCK", &lock)
        .env("PSIV_LOCK_UNITS", "12")
        .env(reservation::HELD, &lock)
        .env(reservation::CLASS, "build")
        .env(reservation::SLOTS, "0");
    let err = cmd.exec();
    panic!("exec failed: {err}");
}

#[test]
fn build_command_accepts_inherited_grant_in_parent_and_refuses_self_only_exec() {
    let fx = BuildCommandFixture::new("li-inherited-grant");
    let canonical_root = fs::canonicalize(&fx.repo.root).unwrap();
    let lock = canonical_root.join("locks/heavy.lock");
    let path_env = write_link_fake_cargo(&fx.repo.root.join("fake-bin"));
    let record = fx.repo.root.join("cargo-ran");
    let test_exe = std::env::current_exe().expect("current test executable");

    // 1. Self-only inherited build FDs (helper exec'd directly into `local-inputs link`
    // with no ancestor holding the lock) must refuse.
    let mut self_only = Command::new(&test_exe);
    scrub_lock_env(&mut self_only);
    let out = self_only
        .args([
            "--exact",
            "build_admission::inherited_grant_helper",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(INHERITED_HELPER_ENV, "1")
        .env(INHERITED_MODE_ENV, "self-exec")
        .env(INHERITED_LOCK_ENV, &lock)
        .env(INHERITED_WORKTREE_ENV, &fx.tree)
        .env(INHERITED_PATH_ENV, &path_env)
        .env(INHERITED_RECORD_ENV, &record)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("without an ancestor lock"),
        "{out:?}"
    );
    assert!(!record.exists());
    assert_unlocked(&lock);

    // 2. Parent `sh` holding inherited build FDs across `exec` (original acquirer dead)
    // satisfies nested admission for its child `local-inputs link`.
    let mut parent_inherited = Command::new(&test_exe);
    scrub_lock_env(&mut parent_inherited);
    let out = parent_inherited
        .args([
            "--exact",
            "build_admission::inherited_grant_helper",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(INHERITED_HELPER_ENV, "1")
        .env(INHERITED_MODE_ENV, "parent-shell")
        .env(INHERITED_LOCK_ENV, &lock)
        .env(INHERITED_WORKTREE_ENV, &fx.tree)
        .env(INHERITED_PATH_ENV, &path_env)
        .env(INHERITED_RECORD_ENV, &record)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(record.exists());
    assert_unlocked(&lock);
}
