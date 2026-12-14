//! A transferred grant is held by this test process. Keep it in its own
//! executable so another test cannot fork with a copy as we close the
//! descriptors and probe for immediate kernel release.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

mod gate_support;

use gate_support::{
    EXE, assert_locked, assert_unlocked, fixture_with_bin, gate_cmd, init_git_repo, path_with_bin,
    scrub_gate_env,
};
use std::fs;
use std::process::{Command, Stdio};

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

    let (dir, bin) = fixture_with_bin("gate-forwarding");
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
    assert_locked(&heavy);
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
    let probe = fs::File::open(&heavy).unwrap();
    assert!(matches!(
        probe.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    forwarded_build.fds.close_all();
    probe.try_lock().expect("forwarded shared lock released");
    drop(probe);
    assert_unlocked(&dir.join("build/gate/.lock"));
    assert_unlocked(&heavy);
}
