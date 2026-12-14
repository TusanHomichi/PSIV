use super::*;

#[test]
fn duration_formatting_matches_python() {
    assert_eq!(format_duration(Duration::from_secs(0)), "0s");
    assert_eq!(format_duration(Duration::from_secs(59)), "59s");
    assert_eq!(format_duration(Duration::from_secs(60)), "1m00s");
    assert_eq!(format_duration(Duration::from_secs(125)), "2m05s");
}

#[test]
fn owned_dot_dir_label_accepts_only_staging_and_removal_dirs() {
    assert_eq!(
        owned_dot_dir_label(".runtime-pack-abc.build-12"),
        Some("runtime-pack-abc")
    );
    assert_eq!(
        owned_dot_dir_label(".generated-z.removing-3"),
        Some("generated-z")
    );
    assert_eq!(owned_dot_dir_label(".git"), None);
    assert_eq!(owned_dot_dir_label(".keep"), None);
    assert_eq!(owned_dot_dir_label("..."), None);
    assert_eq!(owned_dot_dir_label("..foo.build-1"), None);
    assert_eq!(owned_dot_dir_label(".foo.bar.build-1"), None);
    assert_eq!(owned_dot_dir_label(".foo.build-"), None);
    assert_eq!(owned_dot_dir_label(".foo.build-abc"), None);
    assert_eq!(owned_dot_dir_label("runtime-pack-abc"), None);
}

#[test]
fn wildcard_matching_handles_stars_and_questions() {
    assert!(wildcard_match("*.png", "frame.png"));
    assert!(wildcard_match("*.png", ".png"));
    assert!(!wildcard_match("*.png", "frame.jpg"));
    assert!(wildcard_match("a?c*e", "abcdefe"));
    assert!(!wildcard_match("a?c*e", "acde"));
}

#[test]
fn abspath_normalizes_without_filesystem() {
    assert_eq!(
        abspath(
            Path::new("/elsewhere/heavy.lock"),
            Some(Path::new("/caller"))
        )
        .unwrap(),
        PathBuf::from("/elsewhere/heavy.lock")
    );
    assert_eq!(
        abspath(Path::new("custom.lock"), Some(Path::new("/caller"))).unwrap(),
        PathBuf::from("/caller/custom.lock")
    );
    assert_eq!(
        abspath(Path::new("../other/./a.lock"), Some(Path::new("/x/y"))).unwrap(),
        PathBuf::from("/x/other/a.lock")
    );
}

#[test]
fn owned_cache_dir_label_accepts_entry_names_and_rejects_dots_or_separators() {
    assert_eq!(
        owned_cache_dir_label("runtime-pack-0123456789abcdef01234567"),
        Some("runtime-pack-0123456789abcdef01234567")
    );
    assert_eq!(
        owned_cache_dir_label("generated-old"),
        Some("generated-old")
    );
    assert_eq!(owned_cache_dir_label(""), None);
    assert_eq!(owned_cache_dir_label(".keep"), None);
    assert_eq!(owned_cache_dir_label("my.dir"), None);
    assert_eq!(owned_cache_dir_label("a/b"), None);
    assert_eq!(owned_cache_dir_label("a\\b"), None);
    assert_eq!(owned_cache_dir_label("a\0b"), None);
}

#[test]
fn owner_uid_check_enforces_an_exact_match() {
    let own = nix::unistd::geteuid().as_raw();
    let temporary = psiv_testkit::scratch_dir("cache-owner");
    check_owner_uid(
        temporary.path(),
        fs::metadata(temporary.path()).unwrap().uid(),
        own,
    )
    .unwrap();
    check_owner_uid(Path::new("/cache"), 1001, 1001).unwrap();
    let err = check_owner_uid(Path::new("/cache"), 1002, 1001).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("uid 1002"), "{err}");
}

#[test]
fn copy_private_file_from_cleans_partial_copy_and_preserves_existing() {
    struct FailingReader {
        emitted: bool,
    }

    impl io::Read for FailingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.emitted {
                self.emitted = true;
                let n = buf.len().min(64);
                buf[..n].fill(b'x');
                Ok(n)
            } else {
                Err(io::Error::other("simulated mid-copy read failure"))
            }
        }
    }

    let dir = psiv_testkit::scratch_dir("fs-ops-partial-copy");
    let partial = dir.join("partial.bin");
    let mut failing = FailingReader { emitted: false };
    let err = copy_private_file_from(&mut failing, &partial).unwrap_err();
    assert!(err.to_string().contains("simulated mid-copy"), "{err}");
    assert!(
        fs::symlink_metadata(&partial).is_err(),
        "partial copy must be removed on read error"
    );

    // Negative control: existing destination is not deleted when create_new fails.
    let existing = dir.join("existing.bin");
    fs::write(&existing, b"keep").unwrap();
    let mut payload: &[u8] = b"overwrite";
    let err = copy_private_file_from(&mut payload, &existing).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&existing).unwrap(), b"keep");

    // Positive control: full copy succeeds with strict 0o600 mode.
    let ok_dst = dir.join("ok.bin");
    let mut good: &[u8] = b"synthetic-bytes";
    let n = copy_private_file_from(&mut good, &ok_dst).unwrap();
    assert_eq!(n, 15);
    assert_eq!(fs::read(&ok_dst).unwrap(), b"synthetic-bytes");
    assert_eq!(
        fs::symlink_metadata(&ok_dst).unwrap().mode() & 0o7777,
        PRIVATE_FILE_MODE
    );
}

#[test]
fn symlink_entry_repoints_loops_and_refuses_symlinked_parents() {
    let dir = psiv_testkit::scratch_dir("fs-ops-symlink-entry");
    let wt = dir.join("wt");
    let outside = dir.join("outside");
    let target = dir.join("target-pack");
    fs::create_dir_all(&wt).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&target).unwrap();

    // Self-loop repointed cleanly when repoint = true.
    symlink("runtime-pack", wt.join("runtime-pack")).unwrap();
    assert!(symlink_entry(&wt, Path::new("runtime-pack"), &target, true).unwrap());
    assert_eq!(fs::read_link(wt.join("runtime-pack")).unwrap(), target);

    // Two-hop cycle repointed cleanly when repoint = true.
    fs::remove_file(wt.join("runtime-pack")).unwrap();
    symlink("loop-b", wt.join("runtime-pack")).unwrap();
    symlink("runtime-pack", wt.join("loop-b")).unwrap();
    assert!(symlink_entry(&wt, Path::new("runtime-pack"), &target, true).unwrap());
    assert_eq!(fs::read_link(wt.join("runtime-pack")).unwrap(), target);
    assert!(wt.join("loop-b").is_symlink());

    // Self-loop preserved when repoint = false.
    symlink("reference", wt.join("reference")).unwrap();
    assert!(!symlink_entry(&wt, Path::new("reference"), &target, false).unwrap());
    assert_eq!(
        fs::read_link(wt.join("reference")).unwrap(),
        PathBuf::from("reference")
    );

    // Symlinked intermediate directory under worktree is refused without writing outside.
    fs::create_dir_all(wt.join("oracle/fixtures")).unwrap();
    symlink(&outside, wt.join("oracle/fixtures/battle_animation_art")).unwrap();
    let err = symlink_entry(
        &wt,
        Path::new("oracle/fixtures/battle_animation_art/frame.png"),
        &target,
        false,
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert!(fs::symlink_metadata(outside.join("frame.png")).is_err());

    // Parent traversal in relative path is refused.
    let err = symlink_entry(&wt, Path::new("../escape"), &target, false).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn zero_report_period_cannot_start_a_busy_wait() {
    let root = psiv_testkit::scratch_dir("zero-report");
    let path = root.join("cache.lock");
    let result = lock_file(&path, "pack", Duration::ZERO, &|_| {
        panic!("unexpected report")
    });
    assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
    assert!(!path.exists());
}
