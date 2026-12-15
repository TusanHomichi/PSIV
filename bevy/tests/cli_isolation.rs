//! Non-GPU CLI integration tests verifying that EVERY subcommand refuses pack
//! overlap, pre-existing scratch directories, and symlink surprises before any
//! filesystem write or GPU initialization.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_bevy_preview::isolation::hash_directory_tree;

const ALL_SUBCOMMANDS: &[&[&str]] = &[
    &["verify-all"],
    &["title-field-dialogue"],
    &["fast-vs-dense"],
    &["save-continue"],
    &["cache-lifecycle"],
    &["live-planes-flow"],
    &["save-writer", "--slot", "0"],
    &["continue-reader", "--expect", "refuse-at-title"],
    &["neg-unsupported-battle"],
    &["neg-stale-observation"],
    &["neg-scratch-in-pack"],
    &["neg-existing-scratch"],
    &["neg-corrupted-readback"],
    &["neg-no-store-save"],
    &["neg-save-mutations"],
    &["neg-live-planes-errors"],
];

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-bevy-preview")
}

fn unique_temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-cli-iso-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

fn run_cli(pack: &Path, scratch: &Path, subcmd: &[&str]) -> std::process::Output {
    Command::new(bin())
        .arg("--pack")
        .arg(pack)
        .arg("--scratch")
        .arg(scratch)
        .args(subcmd)
        .output()
        .expect("spawn psiv-bevy-preview")
}

#[test]
fn every_cli_subcommand_refuses_pack_overlap_and_existing_dirs_before_writes() {
    let root = unique_temp("overlap-existing");
    let pack = root.join("synthetic-pack");
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("manifest.json"), b"{\"synthetic\":true}").unwrap();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();

    let existing = root.join("existing-scratch");
    fs::create_dir(&existing).unwrap();
    let sentinel = existing.join("sentinel.sram");
    fs::write(&sentinel, b"must-not-change").unwrap();

    let inside_pack = pack.join("illegal-sub");

    for subcmd in ALL_SUBCOMMANDS {
        // 1. Inside pack -> refused without creating directory.
        let out_inside = run_cli(&pack, &inside_pack, subcmd);
        assert!(
            !out_inside.status.success(),
            "subcommand {subcmd:?} unexpectedly accepted scratch inside pack"
        );
        assert!(
            !inside_pack.exists(),
            "subcommand {subcmd:?} created directory inside pack"
        );

        // 2. Exact pack directory -> refused.
        let out_exact = run_cli(&pack, &pack, subcmd);
        assert!(
            !out_exact.status.success(),
            "subcommand {subcmd:?} unexpectedly accepted pack as scratch"
        );

        // 3. Parent directory containing pack -> refused.
        let out_parent = run_cli(&pack, &root, subcmd);
        assert!(
            !out_parent.status.success(),
            "subcommand {subcmd:?} unexpectedly accepted pack parent as scratch"
        );

        // 4. Existing scratch directory -> refused without touching sentinel.
        let out_existing = run_cli(&pack, &existing, subcmd);
        assert!(
            !out_existing.status.success(),
            "subcommand {subcmd:?} unexpectedly accepted existing scratch"
        );
        assert_eq!(
            fs::read(&sentinel).unwrap(),
            b"must-not-change",
            "subcommand {subcmd:?} altered sentinel inside existing scratch"
        );

        assert_eq!(
            hash_directory_tree(&pack).unwrap(),
            initial_pack_hash,
            "subcommand {subcmd:?} mutated pack directory"
        );
    }

    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn every_cli_subcommand_refuses_symlink_surprises_before_writes() {
    use std::os::unix::fs::symlink;

    let root = unique_temp("symlinks");
    let pack = root.join("synthetic-pack");
    let outside = root.join("outside");
    fs::create_dir_all(&pack).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(pack.join("manifest.json"), b"{\"synthetic\":true}").unwrap();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();

    let dangling = root.join("dangling-link");
    symlink(root.join("never-existed"), &dangling).unwrap();

    let live = root.join("live-link");
    symlink(&outside, &live).unwrap();

    let pack_link = root.join("pack-link");
    symlink(&pack, &pack_link).unwrap();
    let via_pack_link = pack_link.join("escape-sub");

    for subcmd in ALL_SUBCOMMANDS {
        for (label, target) in [
            ("dangling", dangling.as_path()),
            ("live", live.as_path()),
            ("via-pack-link", via_pack_link.as_path()),
        ] {
            let output = run_cli(&pack, target, subcmd);
            assert!(
                !output.status.success(),
                "subcommand {subcmd:?} unexpectedly accepted {label} symlink scratch"
            );
        }
        assert!(!pack.join("escape-sub").exists());
        assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn non_gpu_negative_isolation_controls_pass_via_cli_on_fresh_scratch() {
    let root = unique_temp("neg-pass");
    let pack = root.join("synthetic-pack");
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("manifest.json"), b"{\"synthetic\":true}").unwrap();
    let initial_pack_hash = hash_directory_tree(&pack).unwrap();

    let out_in_pack = run_cli(&pack, &root.join("run-in-pack"), &["neg-scratch-in-pack"]);
    assert!(
        out_in_pack.status.success(),
        "neg-scratch-in-pack failed: {}",
        String::from_utf8_lossy(&out_in_pack.stderr)
    );

    let out_existing = run_cli(&pack, &root.join("run-existing"), &["neg-existing-scratch"]);
    assert!(
        out_existing.status.success(),
        "neg-existing-scratch failed: {}",
        String::from_utf8_lossy(&out_existing.stderr)
    );

    assert_eq!(hash_directory_tree(&pack).unwrap(), initial_pack_hash);
    fs::remove_dir_all(&root).unwrap();
}
