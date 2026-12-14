//! Unit-level and synthetic `/proc` contract tests for `psiv_gate::flock` and
//! the extended `psiv_gate::procfs` helpers.
//!
//! Covers `/proc/locks` and `fdinfo` parsing, `mountinfo` octal escapes and
//! raw non-UTF-8/control bytes, btrfs/bind-mount device matching, non-UTF-8
//! process names and command lines, `auxv` clock ticks, synthetic orphan and
//! other-user wrappers, and fail-closed error propagation on admission paths.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use psiv_gate::flock::{
    AncestorHolder, AncestorScope, DeviceId, HeldLock, LockMode, LockSource, ParsedLock, ProcEnv,
    ProcLocksRead, mount_device_from_bytes, parse_lock_lines, parse_waiter_lines,
    unescape_mountinfo_path,
};
use psiv_gate::procfs::{
    ProcessStat, ancestor_chain, clock_ticks_per_second, cmdline_in, parse_stat_fields,
    process_age_in, process_age_with_clk_tck,
};
use psiv_testkit::scratch_dir;

const FOREIGN: DeviceId = DeviceId::new(0xfe, 0xfe);

fn write_stat(proc_root: &Path, pid: u32, comm: &[u8], state: &str, ppid: u32, start_ticks: u64) {
    let dir = proc_root.join(pid.to_string());
    fs::create_dir_all(&dir).unwrap();
    let mut stat = Vec::new();
    stat.extend_from_slice(pid.to_string().as_bytes());
    stat.extend_from_slice(b" (");
    stat.extend_from_slice(comm);
    stat.extend_from_slice(format!(") {state} {ppid}").as_bytes());
    // Fields 5..=21 (17 placeholders) then field 22 (starttime).
    for _ in 0..17 {
        stat.extend_from_slice(b" 0");
    }
    stat.extend_from_slice(format!(" {start_ticks} 0\n").as_bytes());
    fs::write(dir.join("stat"), stat).unwrap();
}

fn write_mountinfo(path: &Path, lines: &[&[u8]]) {
    let mut raw = Vec::new();
    for line in lines {
        raw.extend_from_slice(line);
        raw.push(b'\n');
    }
    fs::write(path, raw).unwrap();
}

fn mountinfo_line(id: u32, dev: DeviceId, mountpoint_escaped: &[u8]) -> Vec<u8> {
    let mut line = format!("{id} 1 {}:{} / ", dev.major, dev.minor).into_bytes();
    line.extend_from_slice(mountpoint_escaped);
    line.extend_from_slice(b" rw - zfs pool rw");
    line
}

fn escape_mountinfo_bytes(path: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(path.len());
    for &b in path {
        match b {
            b' ' | b'\t' | b'\n' | b'\\' => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
            other => out.push(other),
        }
    }
    out
}

#[cfg(unix)]
fn real_dev_ino(path: &Path) -> (DeviceId, u64) {
    let meta = fs::metadata(path).unwrap();
    (DeviceId::from_raw_dev(meta.dev()), meta.ino())
}

#[test]
fn parse_lock_lines_filters_flock_advisory_devices_waiters_and_malformed_lines() {
    let raw = b"\
1: FLOCK  ADVISORY  WRITE 10 00:02:77 0 EOF\n\
2: FLOCK  ADVISORY  READ 11 00:09:77 0 EOF\n\
3: FLOCK  ADVISORY  READ 12 103:0A:78 0 EOF\n\
4: -> FLOCK  ADVISORY  WRITE 13 00:02:77 0 EOF\n\
5: POSIX  ADVISORY  WRITE 14 00:02:77 0 EOF\n\
6: OFDLCK ADVISORY  WRITE -1 00:02:77 0 EOF\n\
7: LEASE  ACTIVE    READ 15 00:02:77 0 EOF\n\
8: FLOCK  MANDATORY WRITE 16 00:02:77 0 EOF\n\
9: FLOCK  ADVISORY  NONE 17 00:02:77 0 EOF\n\
10: FLOCK ADVISORY  WRITE -1 00:02:79 0 EOF\n\
11: FLOCK ADVISORY  WRITE 0 00:02:80 0 EOF\n\
12: FLOCK ADVISORY  WRITE -2 00:02:81 0 EOF\n\
13: FLOCK ADVISORY  WRITE +12 00:02:82 0 EOF\n\
14: FLOCK ADVISORY  WRITE 18 0x00:02:83 0 EOF\n\
15: FLOCK ADVISORY  WRITE 19 00:02:84:extra 0 EOF\n\
bad \xff\xfe garbage line\n\
not-a-serial FLOCK ADVISORY WRITE 20 00:02:85 0 EOF\n";

    let all = parse_lock_lines(raw, b"", None);
    assert_eq!(
        all,
        vec![
            ParsedLock {
                lock_pid: Some(10),
                device: DeviceId::new(0, 2),
                inode: 77,
                mode: LockMode::Write,
            },
            ParsedLock {
                lock_pid: Some(11),
                device: DeviceId::new(0, 9),
                inode: 77,
                mode: LockMode::Read,
            },
            ParsedLock {
                lock_pid: Some(12),
                device: DeviceId::new(0x103, 0x0a),
                inode: 78,
                mode: LockMode::Read,
            },
            ParsedLock {
                lock_pid: None,
                device: DeviceId::new(0, 2),
                inode: 79,
                mode: LockMode::Write,
            },
        ]
    );

    let allowed = BTreeSet::from([DeviceId::new(0, 2)]);
    let filtered = parse_lock_lines(raw, b"", Some(&allowed));
    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0].lock_pid, Some(10));
    assert_eq!(filtered[1].lock_pid, None);
    assert_eq!(filtered[1].inode, 79);

    let waiters = parse_waiter_lines(raw, Some(&allowed));
    assert_eq!(
        waiters,
        vec![ParsedLock {
            lock_pid: Some(13),
            device: DeviceId::new(0, 2),
            inode: 77,
            mode: LockMode::Write,
        }]
    );
}

#[test]
fn parse_lock_lines_reads_fdinfo_prefix_and_ignores_other_fields() {
    let fdinfo = b"\
pos:\t0\n\
flags:\t0100002\n\
mnt_id:\t30\n\
ino:\t679042\n\
lock:\t1: FLOCK  ADVISORY  WRITE 1234 00:1e:679042 0 EOF\n\
lock:\t2: -> FLOCK  ADVISORY  READ 5678 00:1e:679042 0 EOF\n\
lock:\t3: POSIX  ADVISORY  WRITE 1234 00:1e:679042 0 EOF\n";
    let parsed = parse_lock_lines(fdinfo, b"lock:", None);
    assert_eq!(
        parsed,
        vec![ParsedLock {
            lock_pid: Some(1234),
            device: DeviceId::new(0, 0x1e),
            inode: 679_042,
            mode: LockMode::Write,
        }]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn device_id_from_raw_dev_decodes_extended_major_and_minor() {
    for (major, minor) in [(0, 30), (8, 1), (259, 300), (0x123, 0x4567)] {
        let raw = nix::sys::stat::makedev(major, minor);
        assert_eq!(
            DeviceId::from_raw_dev(raw),
            DeviceId::new(major as u32, minor as u32)
        );
    }
}

#[test]
fn mountinfo_unescaping_and_longest_latest_mount_matching() {
    assert_eq!(
        unescape_mountinfo_path(b"/a\\040b\\011c\\012d\\134040e\\12\\"),
        b"/a b\tc\nd\\040e\\12\\"
    );

    let mountinfo = [
        mountinfo_line(30, DeviceId::new(0, 1), b"/"),
        mountinfo_line(31, DeviceId::new(0, 7), b"/media/\xff\xfename"),
        mountinfo_line(32, DeviceId::new(0, 2), b"/base/sub\\040vol"),
        mountinfo_line(33, DeviceId::new(0, 3), b"/base/sub"),
        mountinfo_line(34, DeviceId::new(0, 4), b"/base/sub\\040vol/build/x"),
        mountinfo_line(35, DeviceId::new(0, 8), b"/mnt/\xff"),
    ]
    .join(&b'\n');

    assert_eq!(
        mount_device_from_bytes(b"/base/sub vol/build", &mountinfo).unwrap(),
        Some(DeviceId::new(0, 2))
    );
    // Negative control: string prefix `/base/sub` is not a path ancestor of `/base/sub vol`.
    let prefix_only = [
        mountinfo_line(30, DeviceId::new(0, 1), b"/"),
        mountinfo_line(31, DeviceId::new(0, 3), b"/base/sub"),
    ]
    .join(&b'\n');
    assert_eq!(
        mount_device_from_bytes(b"/base/sub vol/build", &prefix_only).unwrap(),
        Some(DeviceId::new(0, 1))
    );

    // Later mount stacked over the same point wins.
    let stacked = [
        mountinfo_line(30, DeviceId::new(0, 2), b"/base/sub\\040vol"),
        mountinfo_line(31, DeviceId::new(0, 5), b"/base/sub\\040vol"),
    ]
    .join(&b'\n');
    assert_eq!(
        mount_device_from_bytes(b"/base/sub vol/build", &stacked).unwrap(),
        Some(DeviceId::new(0, 5))
    );

    // Raw form feed, vertical tab, carriage return stay intact (fields split on ASCII space only).
    let raw_ws = [
        mountinfo_line(30, DeviceId::new(0, 1), b"/"),
        mountinfo_line(31, DeviceId::new(0, 9), b"/base/ff\x0cvt\x0bcr\rdir"),
    ]
    .join(&b'\n');
    assert_eq!(
        mount_device_from_bytes(b"/base/ff\x0cvt\x0bcr\rdir/build", &raw_ws).unwrap(),
        Some(DeviceId::new(0, 9))
    );
    assert_eq!(
        mount_device_from_bytes(b"/base/ff vt cr dir/build", &raw_ws).unwrap(),
        Some(DeviceId::new(0, 1))
    );

    // Escaped backslash before octal digits is literal backslash + digits, not double-decoded.
    let escaped = [
        mountinfo_line(30, DeviceId::new(0, 1), b"/"),
        mountinfo_line(31, DeviceId::new(0, 4), b"/base/a\\011b\\012c\\134040d"),
        mountinfo_line(32, DeviceId::new(0, 6), b"/base/a\\011b\\012c d"),
    ]
    .join(&b'\n');
    assert_eq!(
        mount_device_from_bytes(b"/base/a\tb\nc\\040d/build", &escaped).unwrap(),
        Some(DeviceId::new(0, 4))
    );

    // Non-UTF-8 mount target matches raw bytes.
    let non_utf8 = mountinfo_line(30, DeviceId::new(0, 12), b"/base/vol\xff");
    assert_eq!(
        mount_device_from_bytes(b"/base/vol\xff/build", &non_utf8).unwrap(),
        Some(DeviceId::new(0, 12))
    );

    // Empty mountpoint field must never falsely match `/...`.
    let empty_mp = b"30 1 0:99 /  rw - tmpfs tmpfs rw\n";
    assert_eq!(
        mount_device_from_bytes(b"/anything", empty_mp).unwrap(),
        None
    );

    // Malformed major:minor on the winning matching mount must error, not silently drop.
    let bad_dev = b"30 1 bad:dev / /base rw - tmpfs tmpfs rw\n";
    let err = mount_device_from_bytes(b"/base/lock", bad_dev).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[cfg(unix)]
#[test]
fn lock_devices_and_file_devices_handle_bind_mounts_nonexistent_and_non_utf8_dirs() {
    let tmp = scratch_dir("flock-devices");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let lockdir = base.join("sub vol").join("build");
    fs::create_dir_all(&lockdir).unwrap();
    let lock = lockdir.join("heavy.lock");
    File::create(&lock).unwrap();
    let (own, _) = real_dev_ino(&lock);
    assert_ne!(own, FOREIGN);

    let mountinfo = base.join("mountinfo");
    let lock_escaped = escape_mountinfo_bytes(lock.as_os_str().as_bytes());
    let dir_escaped = escape_mountinfo_bytes(lockdir.as_os_str().as_bytes());
    let sibling_escaped = [lock_escaped.as_slice(), b".x"].concat();
    write_mountinfo(
        &mountinfo,
        &[
            &mountinfo_line(30, DeviceId::new(0, 1), b"/"),
            &mountinfo_line(31, FOREIGN, &dir_escaped),
            &mountinfo_line(32, DeviceId::new(0, 77), &lock_escaped),
            &mountinfo_line(33, DeviceId::new(0, 88), &sibling_escaped),
        ],
    );
    let env = ProcEnv::live().with_mountinfo(&mountinfo);
    assert_eq!(
        env.lock_devices(&lock).unwrap(),
        BTreeSet::from([own, FOREIGN])
    );
    assert_eq!(
        env.file_devices(&lock).unwrap(),
        BTreeSet::from([own, DeviceId::new(0, 77)])
    );

    // Nonexistent directory/file yields empty set rather than error.
    assert!(
        env.lock_devices(&base.join("gone").join("heavy.lock"))
            .unwrap()
            .is_empty()
    );
    assert!(env.file_devices(&base.join("gone")).unwrap().is_empty());

    // Non-UTF-8 directory name on disk (skip only if underlying FS rejects non-UTF-8 names).
    let raw_non_utf8 = [base.as_os_str().as_bytes(), b"/vol\xff"].concat();
    let non_utf8_root = PathBuf::from(OsStr::from_bytes(&raw_non_utf8));
    if fs::create_dir_all(non_utf8_root.join("build")).is_ok() {
        let non_utf8_mi = base.join("mountinfo-non-utf8");
        write_mountinfo(
            &non_utf8_mi,
            &[&mountinfo_line(
                40,
                DeviceId::new(0, 2),
                &escape_mountinfo_bytes(non_utf8_root.as_os_str().as_bytes()),
            )],
        );
        let env2 = ProcEnv::live().with_mountinfo(&non_utf8_mi);
        let found = env2
            .lock_devices(&non_utf8_root.join("build").join("heavy.lock"))
            .unwrap();
        assert!(found.contains(&DeviceId::new(0, 2)));
    }
}

#[test]
fn procfs_stat_ancestors_age_auxv_and_cmdline_handle_non_utf8_and_adverse_cases() {
    let tmp = scratch_dir("flock-procfs");
    let proc_root = tmp.path();

    // Non-UTF-8 comm with spaces and embedded parens.
    let parsed = parse_stat_fields(
        b"42 (bad\xff\xfe)name (2)) S 10 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 500 0\n",
    )
    .unwrap();
    assert_eq!(
        parsed,
        ProcessStat {
            ppid: 10,
            state: "S".to_owned(),
            start_ticks: Some(500),
        }
    );
    assert!(parse_stat_fields(b"42 no-open-paren) S 1\n").is_none());
    assert!(parse_stat_fields(b"42 (bad) S -1\n").is_none());
    assert!(parse_stat_fields(b"42 (bad) \xff 1\n").is_none());

    // Valid chain with non-UTF-8 comms: 300 -> 200 -> 1 (ppid 0).
    write_stat(proc_root, 1, b"init", "S", 0, 10);
    write_stat(proc_root, 200, b"wrap) \xff (1)", "S", 1, 250);
    write_stat(proc_root, 300, b"child\xfe", "R", 200, 500);
    assert_eq!(
        ancestor_chain(300, proc_root, true).unwrap(),
        vec![300, 200, 1]
    );
    assert_eq!(ancestor_chain(300, proc_root, false).unwrap(), vec![200, 1]);
    assert_eq!(
        ancestor_chain(1, proc_root, false).unwrap(),
        Vec::<u32>::new()
    );
    assert_eq!(
        ancestor_chain(0, proc_root, true).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );

    // Synthetic auxv with AT_CLKTCK = 250 Hz, plus AT_NULL terminator.
    fs::create_dir_all(proc_root.join("self")).unwrap();
    let mut auxv = Vec::new();
    for (k, v) in [
        (3usize, 4096usize),
        (17usize, 250usize),
        (0usize, 0usize),
        (17usize, 999usize),
    ] {
        auxv.extend_from_slice(&k.to_ne_bytes());
        auxv.extend_from_slice(&v.to_ne_bytes());
    }
    fs::write(proc_root.join("self/auxv"), auxv).unwrap();
    assert_eq!(clock_ticks_per_second(proc_root), Some(250));

    fs::write(proc_root.join("uptime"), "10.00 5.00\n").unwrap();
    // 500 ticks / 250 Hz = 2.0 s -> age = 8.0 s.
    let age = process_age_in(300, proc_root).unwrap();
    assert!((age - 8.0).abs() < 1e-6, "age={age}");
    assert_eq!(process_age_with_clk_tck(300, proc_root, 0), None);
    // Future start_ticks clamps to 0.0.
    write_stat(proc_root, 301, b"future", "R", 1, 999_999);
    assert_eq!(process_age_in(301, proc_root), Some(0.0));

    // A missing clock frequency precludes a reliable age.
    let mut zero_auxv = Vec::new();
    for (k, v) in [(17usize, 0usize), (0usize, 0usize)] {
        zero_auxv.extend_from_slice(&k.to_ne_bytes());
        zero_auxv.extend_from_slice(&v.to_ne_bytes());
    }
    fs::write(proc_root.join("self/auxv"), zero_auxv).unwrap();
    assert_eq!(clock_ticks_per_second(proc_root), None);
    assert_eq!(process_age_in(300, proc_root), None);

    // Non-UTF-8 cmdline, empty cmdline, missing cmdline.
    fs::write(proc_root.join("300/cmdline"), b"prog\0--arg\xffval\0\0").unwrap();
    assert_eq!(
        cmdline_in(300, proc_root).as_deref(),
        Some("prog --arg\u{fffd}val")
    );
    fs::write(proc_root.join("200/cmdline"), b"").unwrap();
    assert_eq!(cmdline_in(200, proc_root).as_deref(), Some(""));
    assert_eq!(cmdline_in(999, proc_root), None);
    let env = ProcEnv::synthetic(proc_root, 300);
    assert_eq!(env.cmdline(999), "?");
}

#[cfg(unix)]
#[test]
fn synthetic_held_here_btrfs_bind_mount_orphan_and_no_fd_stat() {
    let tmp = scratch_dir("flock-synth-held");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let proc_root = base.join("proc");
    let lock_dir = base.join("build");
    fs::create_dir_all(&lock_dir).unwrap();
    let lock = lock_dir.join("continuation-heavy.lock");
    File::create(&lock).unwrap();
    let (real_dev, lock_ino) = real_dev_ino(&lock);
    let mount_dev = if real_dev == DeviceId::new(0, 253) {
        DeviceId::new(0, 254)
    } else {
        DeviceId::new(0, 253)
    };
    let dir_mount_dev = DeviceId::new(0, 250);

    // Single-file bind mount: lock mounted on `mount_dev`, directory on `dir_mount_dev`.
    let mountinfo = proc_root.join("self/mountinfo");
    fs::create_dir_all(mountinfo.parent().unwrap()).unwrap();
    write_mountinfo(
        &mountinfo,
        &[
            &mountinfo_line(1, DeviceId::new(0, 1), b"/"),
            &mountinfo_line(
                2,
                dir_mount_dev,
                &escape_mountinfo_bytes(lock_dir.as_os_str().as_bytes()),
            ),
            &mountinfo_line(
                3,
                mount_dev,
                &escape_mountinfo_bytes(lock.as_os_str().as_bytes()),
            ),
        ],
    );

    let self_pid = 500;
    let fdinfo_dir = proc_root.join(format!("{self_pid}/fdinfo"));
    let fd_dir = proc_root.join(format!("{self_pid}/fd"));
    fs::create_dir_all(&fdinfo_dir).unwrap();
    fs::create_dir_all(&fd_dir).unwrap();
    // Put a symlink to `lock` in fd/4 with NO lock in fdinfo/4, plus another file's lock in fdinfo/5.
    symlink(&lock, fd_dir.join("4")).unwrap();
    fs::write(fdinfo_dir.join("4"), b"pos:\t0\n").unwrap();
    fs::write(
        fdinfo_dir.join("5"),
        format!(
            "pos:\t0\nlock:\t1: FLOCK ADVISORY READ {self_pid} {}:{lock_ino} 0 EOF\n",
            dir_mount_dev.to_hex_string()
        ),
    )
    .unwrap();
    let env = ProcEnv::synthetic(&proc_root, self_pid);
    // Neither an unlocked fd nor a lock on the directory's foreign mount counts.
    assert!(!env.held_here(&lock).unwrap());

    // A reaped or out-of-namespace acquirer can have a zero PID in fdinfo.
    // The fd owner remains identifiable, even with no global record.
    for printed in ["-1", "0"] {
        fs::write(
            fdinfo_dir.join("6"),
            format!(
                "pos:\t0\nlock:\t1: FLOCK ADVISORY READ {printed} {}:{lock_ino} 0 EOF\n",
                mount_dev.to_hex_string()
            ),
        )
        .unwrap();
        assert!(env.held_here(&lock).unwrap(), "fdinfo PID {printed}");
        let holders = env.held_by_pid(self_pid, &lock).unwrap();
        assert_eq!(holders.len(), 1);
        assert_eq!(holders[0].pid, Some(self_pid));
        assert_eq!(holders[0].lock_pid, None);
        assert_eq!(holders[0].mode, LockMode::Read);
    }
}

#[cfg(unix)]
#[test]
fn synthetic_orphan_parent_other_user_ancestor_and_nearest_ordering() {
    let tmp = scratch_dir("flock-synth-ancestors");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let proc_root = base.join("proc");
    let lock = base.join("heavy.lock");
    File::create(&lock).unwrap();
    let (dev, ino) = real_dev_ino(&lock);

    fs::create_dir_all(proc_root.join("self")).unwrap();
    write_mountinfo(
        &proc_root.join("self/mountinfo"),
        &[&mountinfo_line(1, dev, b"/")],
    );

    // Chain: child (300) -> orphan_parent (200) -> root_gp (150) -> init (1).
    // Dead original acquirer 100 does not exist in proc_root.
    write_stat(&proc_root, 1, b"init", "S", 0, 1);
    write_stat(&proc_root, 150, b"sudo", "S", 1, 10);
    write_stat(&proc_root, 200, b"orphan-wrap", "S", 150, 20);
    write_stat(&proc_root, 300, b"child", "R", 200, 30);

    // Orphan parent 200 holds inherited fd whose fl_pid is dead 100.
    fs::create_dir_all(proc_root.join("200/fdinfo")).unwrap();
    fs::write(
        proc_root.join("200/fdinfo/3"),
        format!(
            "lock:\t1: FLOCK ADVISORY WRITE 100 {}:{ino} 0 EOF\n",
            dev.to_hex_string()
        ),
    )
    .unwrap();
    // Self 300 holds no lock; init 1 holds no lock.
    fs::create_dir_all(proc_root.join("300/fdinfo")).unwrap();
    fs::create_dir_all(proc_root.join("1/fdinfo")).unwrap();

    // Another user's ancestor 150 has unreadable fdinfo (0o000), visible only in /proc/locks.
    let gp_fdinfo = proc_root.join("150/fdinfo");
    fs::create_dir_all(&gp_fdinfo).unwrap();
    fs::set_permissions(&gp_fdinfo, fs::Permissions::from_mode(0o000)).unwrap();

    // /proc/locks has dead 100 (for orphan 200) and live other-user 150.
    fs::write(
        proc_root.join("locks"),
        format!(
            "1: FLOCK ADVISORY WRITE 100 {}:{ino} 0 EOF\n\
             2: FLOCK ADVISORY READ 150 {}:{ino} 0 EOF\n",
            dev.to_hex_string(),
            dev.to_hex_string()
        ),
    )
    .unwrap();

    let env = ProcEnv::synthetic(&proc_root, 300);
    let holders = env
        .ancestor_holders(&lock, 300, AncestorScope::ExcludeSelf)
        .unwrap();
    // Restore permissions before assertions so scratch cleanup always succeeds.
    fs::set_permissions(&gp_fdinfo, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(
        holders,
        vec![
            AncestorHolder {
                pid: 200,
                lock_pid: Some(100),
                mode: LockMode::Write,
                source: LockSource::Fdinfo,
            },
            AncestorHolder {
                pid: 150,
                lock_pid: Some(150),
                mode: LockMode::Read,
                source: LockSource::ProcLocks,
            },
        ]
    );
    assert_eq!(
        env.raw_flock_parent(&lock, AncestorScope::ExcludeSelf)
            .unwrap(),
        Some(holders[0])
    );

    // Also verify held_locks deduplicates dead ghost 100 once fdinfo attributes it to live 200.
    fs::create_dir_all(proc_root.join("200/fd")).unwrap();
    symlink(&lock, proc_root.join("200/fd/3")).unwrap();
    fs::create_dir_all(proc_root.join("300/fd")).unwrap();
    fs::create_dir_all(proc_root.join("150/fd")).unwrap();
    fs::create_dir_all(proc_root.join("1/fd")).unwrap();

    let all = env.held_locks(&lock, ProcLocksRead::Always).unwrap();
    assert_eq!(
        all,
        vec![
            HeldLock {
                pid: Some(200),
                lock_pid: Some(100),
                device: dev,
                inode: ino,
                mode: LockMode::Write,
                source: LockSource::Fdinfo,
            },
            HeldLock {
                pid: Some(150),
                lock_pid: Some(150),
                device: dev,
                inode: ino,
                mode: LockMode::Read,
                source: LockSource::ProcLocks,
            },
        ]
    );
}

#[cfg(unix)]
#[test]
fn admission_errors_never_silently_weaken_checks() {
    let tmp = scratch_dir("flock-fail-closed");
    let base = fs::canonicalize(tmp.path()).unwrap();
    let proc_root = base.join("proc");
    let lock = base.join("heavy.lock");
    File::create(&lock).unwrap();
    let (dev, _ino) = real_dev_ino(&lock);

    fs::create_dir_all(proc_root.join("self")).unwrap();
    write_mountinfo(
        &proc_root.join("self/mountinfo"),
        &[&mountinfo_line(1, dev, b"/")],
    );
    write_stat(&proc_root, 1, b"init", "S", 0, 1);
    write_stat(&proc_root, 100, b"self", "R", 1, 10);
    fs::create_dir_all(proc_root.join("100/fd")).unwrap();
    fs::create_dir_all(proc_root.join("100/fdinfo")).unwrap();
    fs::create_dir_all(proc_root.join("1/fd")).unwrap();
    fs::create_dir_all(proc_root.join("1/fdinfo")).unwrap();
    fs::write(proc_root.join("locks"), b"").unwrap();

    let env = ProcEnv::synthetic(&proc_root, 100);
    // Sanity baseline: everything works when proc_root is intact.
    assert!(!env.held_here(&lock).unwrap());
    assert!(
        env.held_locks(&lock, ProcLocksRead::Always)
            .unwrap()
            .is_empty()
    );
    assert!(
        env.raw_flock_parent(&lock, AncestorScope::IncludeSelf)
            .unwrap()
            .is_none()
    );

    // 1. Missing or unreadable /proc/locks must error on Always and ancestor_holders,
    // while Never succeeds without touching /proc/locks.
    let missing_locks = env.clone().with_proc_locks(base.join("no-such-locks"));
    assert!(
        missing_locks
            .held_locks(&lock, ProcLocksRead::Never)
            .is_ok()
    );
    assert!(
        missing_locks
            .held_locks(&lock, ProcLocksRead::Always)
            .is_err()
    );
    assert!(
        missing_locks
            .raw_flock_parent(&lock, AncestorScope::IncludeSelf)
            .is_err()
    );
    // Directory as /proc/locks fails even as root (EISDIR).
    let dir_locks = env.clone().with_proc_locks(&base);
    assert!(
        dir_locks
            .raw_flock_parent(&lock, AncestorScope::ExcludeSelf)
            .is_err()
    );

    // 2. Missing or unreadable mountinfo must error on lock_devices, file_devices, held_here, ancestor_holders.
    let bad_mi = env.clone().with_mountinfo(base.join("no-such-mountinfo"));
    assert!(bad_mi.lock_devices(&lock).is_err());
    assert!(bad_mi.file_devices(&lock).is_err());
    assert!(bad_mi.held_here(&lock).is_err());
    assert!(
        bad_mi
            .raw_flock_parent(&lock, AncestorScope::IncludeSelf)
            .is_err()
    );

    // 3. Missing /proc/<self>/fd or /proc/<self>/fdinfo must error on fdinfo_locks, held_here,
    // and ancestor_holders(IncludeSelf).
    let broken_fdinfo_proc = base.join("proc-no-fdinfo");
    fs::create_dir_all(broken_fdinfo_proc.join("self")).unwrap();
    write_mountinfo(
        &broken_fdinfo_proc.join("self/mountinfo"),
        &[&mountinfo_line(1, dev, b"/")],
    );
    write_stat(&broken_fdinfo_proc, 1, b"init", "S", 0, 1);
    write_stat(&broken_fdinfo_proc, 100, b"self", "R", 1, 10);
    fs::write(broken_fdinfo_proc.join("locks"), b"").unwrap();
    let no_fdinfo_env = ProcEnv::synthetic(&broken_fdinfo_proc, 100);
    assert!(no_fdinfo_env.fdinfo_locks(&lock).is_err());
    assert!(no_fdinfo_env.held_here(&lock).is_err());
    assert!(
        no_fdinfo_env
            .raw_flock_parent(&lock, AncestorScope::IncludeSelf)
            .is_err()
    );

    // 4. Non-NotFound error on an individual self fdinfo entry (EISDIR) must error on held_here.
    fs::create_dir_all(proc_root.join("100/fdinfo/7")).unwrap();
    assert!(env.held_here(&lock).is_err());
    fs::remove_dir(proc_root.join("100/fdinfo/7")).unwrap();

    // 5. Non-NotFound error on stat(lock): regular file used as parent directory (ENOTDIR).
    let impossible_lock = lock.join("child.lock");
    assert!(env.held_here(&impossible_lock).is_err());
    assert!(env.file_devices(&impossible_lock).is_err());
    assert!(
        env.raw_flock_parent(&impossible_lock, AncestorScope::IncludeSelf)
            .is_err()
    );

    // 6. Ancestor chain failures: cycle, self-cycle, malformed stat, missing parent, unreadable stat.
    let cycle_proc = base.join("proc-cycle");
    fs::create_dir_all(cycle_proc.join("self")).unwrap();
    write_mountinfo(
        &cycle_proc.join("self/mountinfo"),
        &[&mountinfo_line(1, dev, b"/")],
    );
    fs::write(cycle_proc.join("locks"), b"").unwrap();
    write_stat(&cycle_proc, 10, b"a", "S", 20, 1);
    write_stat(&cycle_proc, 20, b"b", "S", 10, 1);
    write_stat(&cycle_proc, 30, b"self", "S", 30, 1);
    write_stat(&cycle_proc, 40, b"dangling", "S", 999, 1);
    fs::create_dir_all(cycle_proc.join("50")).unwrap();
    fs::write(cycle_proc.join("50/stat"), b"50 (corrupt-no-paren S 1\n").unwrap();
    let cycle_env = ProcEnv::synthetic(&cycle_proc, 10);
    for pid in [10, 30, 40, 50] {
        assert!(
            cycle_env
                .ancestor_pids(pid, AncestorScope::IncludeSelf)
                .is_err(),
            "pid {pid} must fail closed"
        );
        assert!(
            cycle_env
                .ancestor_holders(&lock, pid, AncestorScope::ExcludeSelf)
                .is_err(),
            "ancestor_holders for pid {pid} must fail closed"
        );
    }

    // 7. Unreadable proc_root fails fdinfo_locks.
    let bad_proc_env = ProcEnv::synthetic(base.join("missing-proc"), 100);
    assert!(bad_proc_env.fdinfo_locks(&lock).is_err());
}
