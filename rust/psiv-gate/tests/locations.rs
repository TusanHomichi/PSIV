#![cfg(target_os = "linux")]

use psiv_gate::locations::LockPaths;
use psiv_testkit::scratch_dir;
use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, path::Path, process::Command};

fn git(dir: &Path, args: &[&OsStr]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
}

#[test]
fn the_two_paths_belong_to_the_main_checkout_even_in_a_linked_subdirectory() {
    let tmp = scratch_dir("gate-locations");
    let main = tmp.path().join(OsStr::from_bytes(b"main \xfe "));
    let linked = tmp.path().join("another checkout");
    fs::create_dir(&main).unwrap();
    git(&main, &["init".as_ref(), "-q".as_ref()]);
    git(
        &main,
        &["commit", "--no-gpg-sign", "--allow-empty", "-qm", "empty"].map(OsStr::new),
    );
    git(
        &main,
        &[
            "worktree".as_ref(),
            "add".as_ref(),
            "--detach".as_ref(),
            linked.as_os_str(),
        ],
    );
    let nested = linked.join("nested");
    fs::create_dir(&nested).unwrap();
    let expected = LockPaths {
        gate: main.join("build/gate/.lock"),
        heavy: main.join("build/continuation-heavy.lock"),
    };
    for start in [&main, &linked, &nested] {
        assert_eq!(LockPaths::at(start, None), expected);
        assert_eq!(LockPaths::at(start, Some(OsStr::new(""))), expected);
        let other = LockPaths::at(start, Some(OsStr::new("relative override")));
        assert_eq!(other.heavy, Path::new("relative override"));
        assert_eq!(other.gate, expected.gate);
        assert!(!start.join("build").exists());
    }
}

#[test]
fn a_separate_git_directory_does_not_make_its_parent_the_checkout() {
    let tmp = scratch_dir("gate-separate-git");
    let work = tmp.path().join("work");
    let gitdir = tmp.path().join("elsewhere");
    git(
        tmp.path(),
        &[
            "init".as_ref(),
            "--separate-git-dir".as_ref(),
            gitdir.as_os_str(),
            work.as_os_str(),
        ],
    );
    let sub = work.join("nested");
    fs::create_dir(&sub).unwrap();
    assert_eq!(
        LockPaths::at(&sub, None).gate,
        work.join("build/gate/.lock")
    );
}
