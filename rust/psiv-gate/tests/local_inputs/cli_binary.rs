//! Real `psiv-gate local-inputs` binary CLI, trust-boundary, failure-path,
//! and `.gitignore` coverage (synthetic inputs only).

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::UNIX_EPOCH;

use psiv_gate::admission::HEAVY_LOCK_NAME;
use psiv_gate::local_inputs::{
    CACHE_DIR, ENTRIES, EXIT_FAILED, EXIT_OK, EXIT_REFUSED, KEY_FILE, LINKED_INPUT_GLOBS,
    LINKED_INPUTS, ROM_NAME, USED_FILE, key_digest,
};
use psiv_gate::reservation;
use psiv_testkit::{repo_root, scratch_dir};
use serde_json::Value;

use super::support::{
    EXE, FRAMES, ScratchRepo, all_entry_names, assert_unlocked, collect_paths, dir_names, git,
    init_scratch_git, path_with_bin, scrub_lock_env, set_mtime, write_poison_heavy_lock,
};

fn run_psiv_gate(cwd: &Path, args: &[&str]) -> Output {
    Command::new(EXE)
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run psiv-gate")
}

#[test]
fn psiv_gate_local_inputs_help_and_usage_errors() {
    let dir = scratch_dir("li-cli-help");

    let top = run_psiv_gate(dir.path(), &["--help"]);
    assert_eq!(top.status.code(), Some(i32::from(EXIT_OK)));
    let top_out = String::from_utf8_lossy(&top.stdout);
    assert!(top_out.contains("local-inputs"), "stdout: {top_out}");

    for args in [
        &["local-inputs", "--help"][..],
        &["local-inputs", "-h"][..],
        &["local-inputs", "link", "--help"][..],
        &["local-inputs", "prune", "-h"][..],
        &["local-inputs", "inputs", "--help"][..],
    ] {
        let out = run_psiv_gate(dir.path(), args);
        assert_eq!(out.status.code(), Some(i32::from(EXIT_OK)), "{args:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("usage: psiv-gate local-inputs")
                && stdout.contains("link")
                && stdout.contains("prune")
                && stdout.contains("inputs"),
            "{args:?} stdout: {stdout}"
        );
    }

    let missing = run_psiv_gate(dir.path(), &["local-inputs"]);
    assert_eq!(missing.status.code(), Some(i32::from(EXIT_REFUSED)));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("missing required command"),
        "stderr: {}",
        String::from_utf8_lossy(&missing.stderr)
    );

    let unknown = run_psiv_gate(dir.path(), &["local-inputs", "bogus"]);
    assert_eq!(unknown.status.code(), Some(i32::from(EXIT_REFUSED)));
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("unknown command bogus"),
        "stderr: {}",
        String::from_utf8_lossy(&unknown.stderr)
    );

    let extra = run_psiv_gate(dir.path(), &["local-inputs", "link", "extra"]);
    assert_eq!(extra.status.code(), Some(i32::from(EXIT_REFUSED)));
    assert!(
        String::from_utf8_lossy(&extra.stderr).contains("unexpected argument extra"),
        "stderr: {}",
        String::from_utf8_lossy(&extra.stderr)
    );
}

#[test]
fn psiv_gate_local_inputs_inputs_json_matches_declared_lists_and_gitignore() {
    let dir = scratch_dir("li-cli-inputs");
    let out = run_psiv_gate(dir.path(), &["local-inputs", "inputs"]);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let linked: Vec<&str> = payload["linked_inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let globs: Vec<&str> = payload["linked_input_globs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(linked, LINKED_INPUTS);
    assert_eq!(globs, LINKED_INPUT_GLOBS);

    // Verify the repository's `.gitignore` ignores every linked input and glob
    // even as a non-directory (symlink). Copy `.gitignore` into a throwaway Git
    // repository so this works both locally and in the Nix sandbox (no `.git`).
    init_scratch_git(dir.path());
    fs::copy(
        repo_root().join(".gitignore"),
        dir.path().join(".gitignore"),
    )
    .unwrap();
    for path in LINKED_INPUTS {
        let status = Command::new("git")
            .args(["check-ignore", "--no-index", "-q", path])
            .current_dir(dir.path())
            .status()
            .expect("git check-ignore");
        assert!(status.success(), "{path} would be staged as a symlink");
    }
    for pattern in LINKED_INPUT_GLOBS {
        let sample = pattern.replace('*', "any");
        let status = Command::new("git")
            .args(["check-ignore", "--no-index", "-q", &sample])
            .current_dir(dir.path())
            .status()
            .expect("git check-ignore");
        assert!(status.success(), "{sample} would be staged as a symlink");
    }
}

#[test]
fn psiv_gate_local_inputs_cli_refusals_exit_2() {
    let repo = ScratchRepo::new("li-cli-refusals");

    // Main checkout -> exit 2
    let main_out = run_psiv_gate(&repo.main, &["local-inputs", "link"]);
    assert_eq!(main_out.status.code(), Some(i32::from(EXIT_REFUSED)));
    assert!(
        String::from_utf8_lossy(&main_out.stderr).contains("main checkout"),
        "stderr: {}",
        String::from_utf8_lossy(&main_out.stderr)
    );

    // Dirty worktree -> exit 2
    let dirty_wt = repo.worktree("dirty");
    fs::write(dirty_wt.join("rust/psiv-pack/src/lib.rs"), "// dirty\n").unwrap();
    let dirty_out = run_psiv_gate(&dirty_wt, &["local-inputs", "link"]);
    assert_eq!(dirty_out.status.code(), Some(i32::from(EXIT_REFUSED)));
    assert!(
        String::from_utf8_lossy(&dirty_out.stderr).contains("uncommitted changes"),
        "stderr: {}",
        String::from_utf8_lossy(&dirty_out.stderr)
    );

    // Missing ROM -> exit 2
    let clean_wt = repo.worktree("no-rom");
    fs::remove_file(repo.main.join(ROM_NAME)).unwrap();
    let rom_out = run_psiv_gate(&clean_wt, &["local-inputs", "link"]);
    assert_eq!(rom_out.status.code(), Some(i32::from(EXIT_REFUSED)));
    assert!(
        String::from_utf8_lossy(&rom_out.stderr).contains("no ROM"),
        "stderr: {}",
        String::from_utf8_lossy(&rom_out.stderr)
    );

    // Non-git directory -> exit 2 for both link and prune
    let nongit = scratch_dir("li-cli-nongit");
    for subcmd in ["link", "prune"] {
        let out = run_psiv_gate(nongit.path(), &["local-inputs", subcmd]);
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_REFUSED)),
            "{subcmd} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("git rev-parse"),
            "{subcmd} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn psiv_gate_local_inputs_cli_build_failure_exits_1_and_cleans_staging() {
    let repo = ScratchRepo::new("li-cli-build-fail");
    let poison_marker = repo.root.join("poison-executed");
    write_poison_heavy_lock(&repo.main, &poison_marker);
    git(&repo.main, &["add", "tools/heavy_lock.py"]);
    git(
        &repo.main,
        &["commit", "-q", "-m", "add poison lock script"],
    );

    let bin = repo.root.join("bin");
    fs::create_dir(&bin).unwrap();
    let fake_cargo = bin.join("cargo");
    fs::write(&fake_cargo, "#!/bin/sh\nexit 7\n").unwrap();
    fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();

    let wt = repo.worktree("fail-wt");
    let mut cmd = Command::new(EXE);
    scrub_lock_env(&mut cmd);
    let out = cmd
        .args(["local-inputs", "link"])
        .current_dir(&wt)
        .env("PATH", path_with_bin(&bin))
        .output()
        .expect("run psiv-gate local-inputs link");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_FAILED)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("the build exited 7; its output is above, and nothing was cached"),
        "stderr: {stderr}"
    );
    assert!(
        !poison_marker.exists(),
        "candidate tools/heavy_lock.py must never be executed"
    );
    assert_unlocked(&repo.main.join("build").join(HEAVY_LOCK_NAME));
    assert!(dir_names(&repo.cache()).is_empty());
    for entry in collect_paths(&repo.cache()) {
        assert_ne!(
            entry.file_name().and_then(|n| n.to_str()),
            Some(ROM_NAME),
            "copied ROM leaked after CLI failure: {}",
            entry.display()
        );
        assert!(
            !entry.to_string_lossy().ends_with(".index"),
            "temporary git index leaked after CLI failure: {}",
            entry.display()
        );
    }
}

#[test]
fn psiv_gate_local_inputs_cli_nesting_forged_marker_and_poison_lock_script() {
    let repo = ScratchRepo::new("li-cli-nesting");
    let poison_marker = repo.root.join("poison-executed");
    write_poison_heavy_lock(&repo.main, &poison_marker);
    git(&repo.main, &["add", "tools/heavy_lock.py"]);
    git(
        &repo.main,
        &["commit", "-q", "-m", "add poison lock script"],
    );

    let bin = repo.root.join("bin");
    fs::create_dir(&bin).unwrap();
    let record = repo.root.join("cargo-env");
    let fake_cargo = bin.join("cargo");
    fs::write(
        &fake_cargo,
        r#"#!/bin/sh
set -eu
out=""
for arg in "$@"; do
    out="$arg"
done
mkdir -p "$out"
printf '%s\n%s\n%s\n%s\n' \
    "${PSIV_HEAVY_LOCK-}" \
    "${PSIV_HEAVY_LOCK_HELD-}" \
    "${PSIV_HEAVY_LOCK_CLASS-}" \
    "${PSIV_HEAVY_LOCK_SLOTS-}" > "${PSIV_FAKE_CARGO_RECORD:?}"
printf 'built\n' > "$out/marker"
"#,
    )
    .unwrap();
    fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();

    let canonical_heavy = fs::canonicalize(&repo.main)
        .unwrap()
        .join("build")
        .join(HEAVY_LOCK_NAME);
    let path_env = path_with_bin(&bin);

    // 1. Genuine exclusive ancestor (`psiv-gate lock run --class exclusive`) nests safely.
    let wt1 = repo.worktree("nest-excl");
    let mut excl_cmd = Command::new(EXE);
    scrub_lock_env(&mut excl_cmd);
    let excl_out = excl_cmd
        .args([
            "lock",
            "run",
            "--class",
            "exclusive",
            "--",
            EXE,
            "local-inputs",
            "link",
        ])
        .current_dir(&wt1)
        .env("PATH", &path_env)
        .env("PSIV_FAKE_CARGO_RECORD", &record)
        .output()
        .expect("run nested exclusive local-inputs link");
    assert_eq!(
        excl_out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&excl_out.stderr)
    );
    let excl_lines: Vec<String> = fs::read_to_string(&record)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let expected_heavy = canonical_heavy.to_string_lossy().into_owned();
    assert_eq!(excl_lines[0], expected_heavy);
    assert_eq!(excl_lines[1], expected_heavy);
    assert_eq!(excl_lines[2], "exclusive");
    assert!(!poison_marker.exists());
    assert_unlocked(&canonical_heavy);

    // 2. Genuine build-class ancestor (`psiv-gate lock run --class build`) nests safely.
    repo.commit("rust/psiv-pack/src/lib.rs", "// rev 2\n");
    let wt2 = repo.worktree("nest-build");
    let _ = fs::remove_file(&record);
    let mut build_cmd = Command::new(EXE);
    scrub_lock_env(&mut build_cmd);
    let build_out = build_cmd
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
        .env("PSIV_FAKE_CARGO_RECORD", &record)
        .output()
        .expect("run nested build local-inputs link");
    assert_eq!(
        build_out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    let build_lines: Vec<String> = fs::read_to_string(&record)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(build_lines[0], expected_heavy);
    assert_eq!(build_lines[1], expected_heavy);
    assert_eq!(build_lines[2], "build");
    assert_eq!(build_lines[3], "0");
    assert!(!poison_marker.exists());
    assert_unlocked(&canonical_heavy);

    // 3. Incompatible ancestor (`python`) refuses with exit 2 and cleans staging.
    repo.commit("rust/psiv-pack/src/lib.rs", "// rev 3\n");
    let wt3 = repo.worktree("nest-refuse");
    let _ = fs::remove_file(&record);
    let mut py_cmd = Command::new(EXE);
    scrub_lock_env(&mut py_cmd);
    let py_out = py_cmd
        .args([
            "lock",
            "run",
            "--class",
            "python",
            "--",
            EXE,
            "local-inputs",
            "link",
        ])
        .current_dir(&wt3)
        .env("PATH", &path_env)
        .env("PSIV_FAKE_CARGO_RECORD", &record)
        .output()
        .expect("run nested python local-inputs link");
    assert_eq!(
        py_out.status.code(),
        Some(i32::from(EXIT_REFUSED)),
        "stderr: {}",
        String::from_utf8_lossy(&py_out.stderr)
    );
    let py_stderr = String::from_utf8_lossy(&py_out.stderr);
    assert!(
        py_stderr.contains("local inputs: refused:")
            && py_stderr.contains("a build run was started under a python-class holder"),
        "stderr: {py_stderr}"
    );
    assert!(!record.exists(), "refused build must not spawn cargo");

    // 4. Forged exclusive class under a shared-only (`build`) ancestor refuses with exit 2.
    let mut forged_ex_cmd = Command::new(EXE);
    scrub_lock_env(&mut forged_ex_cmd);
    let forged_ex = forged_ex_cmd
        .args([
            "lock",
            "run",
            "--class",
            "build",
            "--",
            "sh",
            "-c",
            "PSIV_HEAVY_LOCK_CLASS=exclusive exec \"$1\" local-inputs link",
            "_",
            EXE,
        ])
        .current_dir(&wt3)
        .env("PATH", &path_env)
        .env("PSIV_FAKE_CARGO_RECORD", &record)
        .output()
        .expect("run forged exclusive under shared ancestor");
    assert_eq!(
        forged_ex.status.code(),
        Some(i32::from(EXIT_REFUSED)),
        "stderr: {}",
        String::from_utf8_lossy(&forged_ex.stderr)
    );
    assert!(
        String::from_utf8_lossy(&forged_ex.stderr).contains("without an exclusive ancestor lock"),
        "stderr: {}",
        String::from_utf8_lossy(&forged_ex.stderr)
    );
    assert!(!record.exists());

    // 5. Forged build marker with no ancestor lock refuses with exit 2.
    let mut forged_build_cmd = Command::new(EXE);
    scrub_lock_env(&mut forged_build_cmd);
    let forged_build = forged_build_cmd
        .args(["local-inputs", "link"])
        .current_dir(&wt3)
        .env("PATH", &path_env)
        .env("PSIV_FAKE_CARGO_RECORD", &record)
        .env(reservation::HELD, &canonical_heavy)
        .env(reservation::CLASS, "build")
        .output()
        .expect("run forged build marker without ancestor");
    assert_eq!(
        forged_build.status.code(),
        Some(i32::from(EXIT_REFUSED)),
        "stderr: {}",
        String::from_utf8_lossy(&forged_build.stderr)
    );
    assert!(
        String::from_utf8_lossy(&forged_build.stderr).contains("without an ancestor lock"),
        "stderr: {}",
        String::from_utf8_lossy(&forged_build.stderr)
    );
    assert!(!record.exists());
    assert!(!poison_marker.exists());
    for entry in collect_paths(&repo.cache()) {
        assert_ne!(
            entry.file_name().and_then(|n| n.to_str()),
            Some(ROM_NAME),
            "copied ROM leaked after refusal: {}",
            entry.display()
        );
    }
}

#[test]
fn psiv_gate_local_inputs_cli_link_reuse_and_prune_end_to_end() {
    let dir = scratch_dir("li-cli-e2e");
    let root = dir.path();
    let main = root.join("main");
    let rust = main.join("rust");

    for crate_name in ["psiv-core", "psiv-data", "psiv-pack", "psiv-runtime"] {
        fs::create_dir_all(rust.join(crate_name).join("src")).unwrap();
    }
    fs::create_dir_all(main.join(FRAMES)).unwrap();
    fs::write(main.join("oracle/fixtures/receipt.json"), "{}\n").unwrap();
    fs::write(
        main.join(".gitignore"),
        "/runtime-pack\n/reference\n/build\nPhantasy Star IV*.md\noracle/fixtures/battle_animation_art/*.png\n",
    )
    .unwrap();
    fs::write(
        rust.join("Cargo.toml"),
        "[workspace]\nmembers = [\"psiv-core\", \"psiv-data\", \"psiv-pack\", \"psiv-runtime\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::write(
        rust.join("psiv-core/Cargo.toml"),
        "[package]\nname = \"psiv-core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        rust.join("psiv-core/src/lib.rs"),
        "pub const CORE: u8 = 1;\n",
    )
    .unwrap();
    fs::write(
        rust.join("psiv-data/Cargo.toml"),
        "[package]\nname = \"psiv-data\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        rust.join("psiv-data/src/lib.rs"),
        "pub const REVISION: &str = \"a\";\n",
    )
    .unwrap();
    fs::write(
        rust.join("psiv-runtime/Cargo.toml"),
        "[package]\nname = \"psiv-runtime\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\npsiv-data = { path = \"../psiv-data\" }\n",
    )
    .unwrap();
    fs::write(
        rust.join("psiv-runtime/src/lib.rs"),
        "pub use psiv_data::REVISION;\n",
    )
    .unwrap();
    fs::write(
        rust.join("psiv-pack/Cargo.toml"),
        "[package]\nname = \"psiv-pack\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\npsiv-runtime = { path = \"../psiv-runtime\" }\n",
    )
    .unwrap();
    fs::write(
        rust.join("psiv-pack/src/main.rs"),
        "fn main() {\n    let out = std::env::args().nth(2).unwrap();\n    std::fs::create_dir_all(&out).unwrap();\n    std::fs::write(format!(\"{out}/revision\"), psiv_runtime::REVISION).unwrap();\n}\n",
    )
    .unwrap();

    let lockfile = Command::new("cargo")
        .args([
            "generate-lockfile",
            "--offline",
            "--manifest-path",
            rust.join("Cargo.toml").to_str().unwrap(),
        ])
        .output()
        .expect("cargo generate-lockfile");
    assert!(
        lockfile.status.success(),
        "cargo generate-lockfile failed: {}",
        String::from_utf8_lossy(&lockfile.stderr)
    );

    init_scratch_git(&main);
    let poison_marker = root.join("e2e-poison-executed");
    write_poison_heavy_lock(&main, &poison_marker);
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-q", "-m", "synthetic workspace"]);

    fs::write(main.join(ROM_NAME), b"synthetic").unwrap();
    fs::create_dir(main.join("reference")).unwrap();
    fs::write(main.join(FRAMES).join("frame.png"), b"png").unwrap();

    let first = root.join("wt1");
    let second = root.join("wt2");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            first.to_str().unwrap(),
            "HEAD",
        ],
    );
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            second.to_str().unwrap(),
            "HEAD",
        ],
    );

    let mut cmd1 = Command::new(EXE);
    scrub_lock_env(&mut cmd1);
    let out1 = cmd1
        .args(["local-inputs", "link"])
        .current_dir(&first)
        .env("RUSTC_WRAPPER", "")
        .output()
        .expect("run psiv-gate local-inputs link (wt1)");
    assert_eq!(
        out1.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(
        !poison_marker.exists(),
        "candidate tools/heavy_lock.py must never be executed"
    );
    assert_unlocked(&main.join("build").join(HEAVY_LOCK_NAME));
    assert!(
        String::from_utf8_lossy(&out1.stdout).contains("local inputs: runtime-pack: built "),
        "stdout: {}",
        String::from_utf8_lossy(&out1.stdout)
    );
    assert_eq!(
        fs::read_to_string(first.join("runtime-pack/revision")).unwrap(),
        "a"
    );
    assert_eq!(
        fs::read(first.join(FRAMES).join("frame.png")).unwrap(),
        b"png"
    );
    let entry_dir: PathBuf = fs::canonicalize(first.join("runtime-pack"))
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    assert_eq!(
        all_entry_names(&entry_dir),
        vec![KEY_FILE, "runtime-pack", USED_FILE]
    );

    let mut cmd2 = Command::new(EXE);
    scrub_lock_env(&mut cmd2);
    let out2 = cmd2
        .args(["local-inputs", "link"])
        .current_dir(&second)
        .env("RUSTC_WRAPPER", "")
        .output()
        .expect("run psiv-gate local-inputs link (wt2)");
    assert_eq!(
        out2.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out2.stdout).contains("local inputs: runtime-pack: reusing "),
        "stdout: {}",
        String::from_utf8_lossy(&out2.stdout)
    );
    assert_eq!(
        fs::canonicalize(second.join("runtime-pack")).unwrap(),
        fs::canonicalize(first.join("runtime-pack")).unwrap()
    );

    // Age and prune via CLI from the main checkout.
    set_mtime(&entry_dir.join(USED_FILE), UNIX_EPOCH);
    let prune_out = run_psiv_gate(&main, &["local-inputs", "prune"]);
    assert_eq!(
        prune_out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&prune_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&prune_out.stdout).contains("local inputs: removed runtime-pack-"),
        "stdout: {}",
        String::from_utf8_lossy(&prune_out.stdout)
    );
    assert!(fs::symlink_metadata(&entry_dir).is_err());
    assert!(dir_names(&main.join(CACHE_DIR)).is_empty());
}

#[test]
fn psiv_gate_local_inputs_cli_enforces_private_modes_under_umask_000_and_022() {
    for mask in ["000", "022"] {
        let repo = ScratchRepo::new(&format!("li-cli-umask-{mask}"));
        let rom_path = repo.main.join(ROM_NAME);
        fs::set_permissions(&rom_path, fs::Permissions::from_mode(0o600)).unwrap();

        let bin = repo.root.join("bin");
        fs::create_dir(&bin).unwrap();
        let fake_cargo = bin.join("cargo");
        let modes_file = repo.root.join("staging-modes.txt");
        fs::write(
            &fake_cargo,
            r#"#!/bin/sh
set -eu
out=""
for arg in "$@"; do
    out="$arg"
done
src="$(pwd)"
staging="$(dirname "$src")"
cache="$(dirname "$staging")"
printf 'cache=%s\nstaging=%s\nsource=%s\nrom=%s\ncargo_toml=%s\nlock=%s\n' \
    "$(stat -c '%a' "$cache")" \
    "$(stat -c '%a' "$staging")" \
    "$(stat -c '%a' "$src")" \
    "$(stat -c '%a' "$src/Phantasy Star IV (USA).md")" \
    "$(stat -c '%a' "$src/rust/Cargo.toml")" \
    "$(stat -c '%a' "${PSIV_FAKE_CARGO_LOCK:?}")" > "${PSIV_FAKE_CARGO_MODES:?}"
mkdir -p "$out/sub"
printf 'built\n' > "$out/marker"
printf '{}\n' > "$out/sub/data.json"
"#,
        )
        .unwrap();
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();

        let wt = repo.worktree("wt");
        let pack = &ENTRIES[0];
        let trees = pack.trees_at(&wt).unwrap();
        let key = pack.key(trees, &rom_path).unwrap();
        let label = format!("runtime-pack-{}", key_digest(&key));
        let lock_path = repo.cache().join(format!(".{label}.lock"));

        let mut cmd = Command::new("sh");
        scrub_lock_env(&mut cmd);
        let out = cmd
            .args([
                "-c",
                "umask \"$1\"; exec \"$2\" local-inputs link",
                "_",
                mask,
                EXE,
            ])
            .current_dir(&wt)
            .env("PATH", path_with_bin(&bin))
            .env("PSIV_FAKE_CARGO_LOCK", &lock_path)
            .env("PSIV_FAKE_CARGO_MODES", &modes_file)
            .output()
            .expect("run psiv-gate local-inputs link under explicit umask");
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_OK)),
            "umask {mask} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let recorded = fs::read_to_string(&modes_file).unwrap();
        assert_eq!(
            recorded, "cache=700\nstaging=700\nsource=700\nrom=600\ncargo_toml=600\nlock=600\n",
            "umask {mask} exposed staging modes"
        );

        let entry_dir = repo.entry_of(&wt, "runtime-pack");
        assert_eq!(
            fs::symlink_metadata(repo.cache()).unwrap().mode() & 0o7777,
            0o700,
            "umask {mask}: cache dir"
        );
        assert_eq!(
            fs::symlink_metadata(&entry_dir).unwrap().mode() & 0o7777,
            0o700,
            "umask {mask}: entry dir"
        );
        assert_eq!(
            fs::symlink_metadata(entry_dir.join(KEY_FILE))
                .unwrap()
                .mode()
                & 0o7777,
            0o400,
            "umask {mask}: key.json"
        );
        assert_eq!(
            fs::read_to_string(entry_dir.join(KEY_FILE)).unwrap(),
            format!("{}\n", key.to_pretty_json()),
            "umask {mask}: key.json bytes"
        );
        assert_eq!(
            fs::symlink_metadata(entry_dir.join(USED_FILE))
                .unwrap()
                .mode()
                & 0o7777,
            0o600,
            "umask {mask}: used"
        );
        assert_eq!(
            fs::symlink_metadata(entry_dir.join("runtime-pack"))
                .unwrap()
                .mode()
                & 0o7777,
            0o500,
            "umask {mask}: runtime-pack dir"
        );
        assert_eq!(
            fs::symlink_metadata(entry_dir.join("runtime-pack/sub"))
                .unwrap()
                .mode()
                & 0o7777,
            0o500,
            "umask {mask}: runtime-pack/sub dir"
        );
        assert_eq!(
            fs::symlink_metadata(entry_dir.join("runtime-pack/marker"))
                .unwrap()
                .mode()
                & 0o7777,
            0o400,
            "umask {mask}: runtime-pack/marker"
        );
        assert_eq!(
            fs::symlink_metadata(entry_dir.join("runtime-pack/sub/data.json"))
                .unwrap()
                .mode()
                & 0o7777,
            0o400,
            "umask {mask}: runtime-pack/sub/data.json"
        );
        assert!(!entry_dir.join("source").exists());
    }
}
