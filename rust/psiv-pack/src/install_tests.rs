//! `install`'s unit tests: names, stamps, liveness, retention, staging
//! cleanup and the install itself.

use super::*;
use crate::test_support::scratch;

fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    found.sort();
    found
}

fn write_marker(dir: &Path, text: &str) -> Result<(), PackError> {
    std::fs::write(dir.join("marker"), text).map_err(|e| io_error("write", dir, e))
}

#[test]
fn names_match_the_python_patterns() {
    assert_eq!(classify("p", ".p.build-12-0af3"), Some((Kind::Build, 12)));
    assert_eq!(classify("p", ".p.link-7-ff"), Some((Kind::Link, 7)));
    assert_eq!(
        classify("p", ".p.v20261028T120000123456Z-99"),
        Some((Kind::Version, 99))
    );
    for other in [
        ".p.build-12-0AF3",
        ".p.build-12-",
        ".p.build--ab",
        ".p.v20261028T1200001234Z-99",
        ".p.v20261028T120000123456Z-",
        ".q.v20261028T120000123456Z-1",
        "p",
        ".pp.build-1-a",
    ] {
        assert_eq!(classify("p", other), None, "{other}");
    }
}

#[test]
fn stamp_is_utc_with_microseconds() {
    let when = UNIX_EPOCH + std::time::Duration::from_micros(1_761_652_800_000_123);
    assert_eq!(stamp_of(when), "20251028T120000000123Z");
    assert_eq!(stamp_of(UNIX_EPOCH), "19700101T000000000000Z");
    let name = format!(".p.v{}-1", stamp());
    assert_eq!(classify("p", &name), Some((Kind::Version, 1)));
}

#[test]
fn stamps_in_one_process_strictly_increase() {
    // Two installs in one microsecond must not share a version name, nor
    // may a replaced directory's name equal the new version's.
    let stamps: Vec<String> = (0..10_000).map(|_| stamp()).collect();
    for pair in stamps.windows(2) {
        assert!(pair[0] < pair[1], "{} then {}", pair[0], pair[1]);
        let name = format!(".p.v{}-1", pair[1]);
        assert_eq!(classify("p", &name), Some((Kind::Version, 1)), "{name}");
    }
}

#[test]
fn pid_zero_is_never_alive() {
    // kill(0, 0) asks about the caller's process group, which always
    // exists: a name carrying pid 0 must read as abandoned, not live.
    assert!(!alive(0));
}

#[test]
fn a_failure_before_the_commit_removes_the_finished_version() {
    let root = scratch("precommit");
    let output = root.join("pack");
    install_atomically(&output, |dir| write_marker(dir, "old")).unwrap();
    let before = names(&root);
    let panicked = std::panic::catch_unwind(|| {
        install_with(
            &output,
            |dir| write_marker(dir, "new"),
            || panic!("failed between the version and the commit"),
        )
    });
    assert!(panicked.is_err());
    assert_eq!(names(&root), before, "no full pack is left beside it");
    assert_eq!(
        std::fs::read_to_string(output.join("marker")).unwrap(),
        "old"
    );
    let here = dir_id(&root);
    assert!(PENDING.lock().unwrap().iter().all(|key| key.parent != here));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn installs_and_keeps_three_versions() {
    let root = scratch("install");
    let output = root.join("pack");
    for i in 0..5 {
        install_atomically(&output, |dir| write_marker(dir, &i.to_string())).unwrap();
        assert_eq!(
            std::fs::read_to_string(output.join("marker")).unwrap(),
            i.to_string()
        );
    }
    if LINKS {
        assert!(is_symlink(&output));
        assert_eq!(versions(&output).unwrap().len(), KEEP_VERSIONS);
    } else {
        assert!(versions(&output).unwrap().is_empty());
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn failure_leaves_output_and_no_staging() {
    let root = scratch("failure");
    let output = root.join("pack");
    install_atomically(&output, |dir| write_marker(dir, "old")).unwrap();
    let before = names(&root);
    let error = install_atomically(&output, |dir| -> Result<(), PackError> {
        write_marker(dir, "new")?;
        Err(PackError("boom".into()))
    })
    .unwrap_err();
    assert_eq!(error.0, "boom");
    assert_eq!(names(&root), before);
    assert_eq!(
        std::fs::read_to_string(output.join("marker")).unwrap(),
        "old"
    );
    let panicked = std::panic::catch_unwind(|| {
        install_atomically(&output, |dir| -> Result<(), PackError> {
            write_marker(dir, "new")?;
            panic!("a section bug")
        })
    });
    assert!(panicked.is_err());
    assert_eq!(names(&root), before);
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn real_directory_is_exchanged_and_kept() {
    let root = scratch("exchange");
    let output = root.join("pack");
    std::fs::create_dir_all(&output).unwrap();
    std::fs::write(output.join("marker"), "real").unwrap();
    install_atomically(&output, |dir| write_marker(dir, "new")).unwrap();
    assert!(is_symlink(&output));
    let kept = versions(&output).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(
        std::fs::read_to_string(kept[0].join("marker")).unwrap(),
        "real"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn abandoned_entries_of_dead_processes_go() {
    let root = scratch("abandoned");
    let output = root.join("pack");
    install_atomically(&output, |dir| write_marker(dir, "1")).unwrap();
    // No process has this id: Linux caps pids at 2^22, macOS at 99,999,
    // and a Windows id is a multiple of 4.
    let dead = 4_194_305u32;
    assert!(!alive(dead));
    let me = std::process::id();
    std::fs::create_dir(root.join(format!(".pack.build-{dead}-ab"))).unwrap();
    std::fs::create_dir(root.join(format!(".pack.build-{me}-cd"))).unwrap();
    std::fs::create_dir(root.join(format!(".pack.link-{dead}-ef"))).unwrap();
    std::fs::write(root.join(format!(".pack.link-{dead}-01")), "").unwrap();
    let mut removed = remove_abandoned(&output).unwrap();
    removed.sort();
    assert_eq!(
        removed,
        vec![
            format!(".pack.build-{dead}-ab"),
            format!(".pack.link-{dead}-01"),
            format!(".pack.link-{dead}-ef"),
        ]
    );
    assert!(root.join(format!(".pack.build-{me}-cd")).exists());
    // The real directory under a link name became a version, not deleted.
    let expected = if LINKS { 2 } else { 1 };
    assert_eq!(versions(&output).unwrap().len(), expected);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn prune_spares_a_live_process_pending_version() {
    let root = scratch("prune");
    let output = root.join("pack");
    // pid 1 is alive on every unix; on Windows the System process is 4.
    let live = if cfg!(windows) { 4 } else { 1 };
    std::fs::create_dir_all(root.join(format!(".pack.v20000101T000000000000Z-{live}"))).unwrap();
    for _ in 0..4 {
        install_atomically(&output, |dir| write_marker(dir, "x")).unwrap();
    }
    assert!(
        root.join(format!(".pack.v20000101T000000000000Z-{live}"))
            .exists()
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn prune_rereads_the_current_version_after_a_build_ends() {
    // Another build made an old version, paused, then installed it and
    // exited while this prune ran: pruning must not delete what
    // `output` names by then.
    let root = scratch("race");
    let output = root.join("pack");
    let other = 4_194_305u32;
    for _ in 0..KEEP_VERSIONS {
        install_atomically(&output, |dir| write_marker(dir, "x")).unwrap();
    }
    // Oldest by name, so the next prune considers it.
    let late = root.join(format!(".pack.v20000101T000000000000Z-{other}"));
    std::fs::create_dir_all(&late).unwrap();
    let installs_then_exits = |pid: u32| {
        if pid == other && LINKS {
            let link = root.join(".pack.link-1-ab");
            #[cfg(unix)]
            std::os::unix::fs::symlink(late.file_name().unwrap(), &link).unwrap();
            std::fs::rename(&link, &output).unwrap();
        }
        false
    };
    prune_with(&output, KEEP_VERSIONS, installs_then_exits).unwrap();
    if LINKS {
        assert!(late.exists(), "the newly current version survives");
        assert_eq!(
            std::fs::canonicalize(&output).unwrap(),
            std::fs::canonicalize(&late).unwrap()
        );
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn prune_spares_a_version_pending_in_this_process() {
    // One install paused between its version and its commit while
    // others in this process installed and pruned: its version must
    // survive, and it installs it (#225 review).
    let root = scratch("pending");
    let output = root.join("pack");
    let installed = install_with(
        &output,
        |dir| write_marker(dir, "paused"),
        || {
            for i in 0..=KEEP_VERSIONS {
                install_atomically(&output, |dir| write_marker(dir, &i.to_string())).unwrap();
            }
        },
    )
    .unwrap();
    assert!(installed.warnings.is_empty(), "{:?}", installed.warnings);
    assert_eq!(
        std::fs::read_to_string(output.join("marker")).unwrap(),
        "paused"
    );
    // Once committed it is current, and the next installs prune it.
    for i in 0..KEEP_VERSIONS {
        install_atomically(&output, |dir| write_marker(dir, &i.to_string())).unwrap();
    }
    let expected = if LINKS { KEEP_VERSIONS } else { 0 };
    assert_eq!(versions(&output).unwrap().len(), expected);
    let here = dir_id(&root);
    assert!(PENDING.lock().unwrap().iter().all(|key| key.parent != here));
    std::fs::remove_dir_all(&root).unwrap();
}

/// One install paused under `spelling` while others used `output`.
fn paused_under(root: &Path, output: &Path, spelling: &Path) {
    let installed = install_with(
        spelling,
        |dir| write_marker(dir, "paused"),
        || {
            for i in 0..=KEEP_VERSIONS {
                install_atomically(output, |dir| write_marker(dir, &i.to_string())).unwrap();
            }
        },
    )
    .unwrap();
    assert!(installed.warnings.is_empty(), "{:?}", installed.warnings);
    assert_eq!(
        std::fs::read_to_string(output.join("marker")).unwrap(),
        "paused"
    );
    let here = dir_id(root);
    assert!(PENDING.lock().unwrap().iter().all(|key| key.parent != here));
}

#[test]
fn a_pending_version_is_protected_under_any_spelling() {
    // #225 review: the registry matched spellings, so `sub/../pack`
    // paused beside `pack` lost its version.
    let root = scratch("spelling");
    let output = root.join("pack");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    paused_under(&root, &output, &root.join("sub").join("..").join("pack"));
    #[cfg(unix)]
    {
        let alias = scratch("spelling-alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        paused_under(&root, &output, &alias.join("pack"));
        std::fs::remove_file(&alias).unwrap();
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn spellings_of_one_directory_share_a_key() {
    let root = scratch("key");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let plain = pending_key(&root.join(".pack.v1"));
    assert_eq!(
        pending_key(&root.join("sub").join("..").join(".pack.v1")),
        plain
    );
    assert_ne!(pending_key(&root.join("sub").join(".pack.v1")), plain);
    assert_ne!(pending_key(&root.join(".pack.v2")), plain);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn prune_removes_this_process_version_once_not_pending() {
    // Negative control: the same version, not registered, is pruned.
    let root = scratch("unpending");
    let output = root.join("pack");
    for i in 0..KEEP_VERSIONS {
        install_atomically(&output, |dir| write_marker(dir, &i.to_string())).unwrap();
    }
    let own = root.join(format!(
        ".pack.v20000101T000000000000Z-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&own).unwrap();
    let held = Pending::register(&own);
    prune_with(&output, 0, |_| false).unwrap();
    assert!(own.exists(), "a pending version was pruned");
    drop(held);
    prune_with(&output, 0, |_| false).unwrap();
    assert!(!own.exists(), "a finished version of this process survived");
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn replacing_a_directory_warns_when_the_old_one_stays() {
    // The directory install (Windows) commits at its second rename; an
    // old directory it cannot remove after that is a warning.
    use std::os::unix::fs::PermissionsExt as _;
    let root = scratch("replace");
    let output = root.join("pack");
    std::fs::create_dir_all(output.join("locked")).unwrap();
    std::fs::write(output.join("locked").join("f"), "").unwrap();
    std::fs::set_permissions(
        output.join("locked"),
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let version = root.join(".pack.v20000101T000000000000Z-1");
    std::fs::create_dir_all(&version).unwrap();
    write_marker(&version, "new").unwrap();
    let old = root.join(".pack.link-1-ab");
    let warned = replace_directory(&output, &version, &old).unwrap();
    assert_eq!(
        std::fs::read_to_string(output.join("marker")).unwrap(),
        "new"
    );
    if old.exists() {
        assert!(
            warned.iter().any(|w| w.starts_with("installed, but")),
            "{warned:?}"
        );
        std::fs::set_permissions(old.join("locked"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    } // else privileged: nothing to warn about
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn cleanup_after_the_commit_point_warns() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = scratch("commit");
    let output = root.join("pack");
    install_atomically(&output, |dir| write_marker(dir, "1")).unwrap();
    // An old version the pruner cannot empty: a read-only directory
    // holding a file.
    let stuck = root.join(".pack.v20000101T000000000000Z-1");
    std::fs::create_dir_all(stuck.join("locked")).unwrap();
    std::fs::write(stuck.join("locked").join("f"), "").unwrap();
    std::fs::set_permissions(stuck.join("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();
    // pid 1 is alive, so rename the version to a dead build's.
    let dead = root.join(".pack.v20000101T000000000000Z-4194305");
    std::fs::rename(&stuck, &dead).unwrap();
    let mut warned = Vec::new();
    for i in 0..KEEP_VERSIONS {
        let installed =
            install_atomically(&output, |dir| write_marker(dir, &i.to_string())).unwrap();
        warned.extend(installed.warnings);
    }
    // The install succeeded either way.
    assert_eq!(
        std::fs::read_to_string(output.join("marker")).unwrap(),
        (KEEP_VERSIONS - 1).to_string()
    );
    // Read what happened rather than guess privilege: root (a cloud
    // container) can empty the read-only directory, and then nothing
    // is left to warn about.
    if dead.exists() {
        assert!(
            warned
                .iter()
                .any(|w| w.starts_with("installed, but pruning")),
            "{warned:?}"
        );
    } else {
        assert!(warned.is_empty(), "{warned:?}");
    }
    let _ = std::fs::set_permissions(dead.join("locked"), std::fs::Permissions::from_mode(0o755));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_file_at_output_is_refused() {
    let root = scratch("file");
    std::fs::create_dir_all(&root).unwrap();
    let output = root.join("pack");
    std::fs::write(&output, "").unwrap();
    let error = install_atomically(&output, |_| Ok(())).unwrap_err();
    assert!(
        error.0.ends_with("exists and is not a directory"),
        "{}",
        error.0
    );
    std::fs::remove_dir_all(&root).unwrap();
}
