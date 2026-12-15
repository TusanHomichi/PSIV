#![cfg(unix)]
//! Hermetic behavioral subprocess tests for `psiv-native-verify godot run` (`#887`).
//!
//! Covers single-pass Godot resolution, verbatim forwarded argv, environment
//! pass-through, `--dir` / `--run-root` / default run-root lifecycle and
//! cleanup, `--replace`, `--keep`, `--profile`, `--library`, and old command
//! error / escape cases without real Godot, network access, or Python.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use psiv_native_verify::godot::VERSION_FILE;
use psiv_native_verify::run_root::{BuildProfile, EXTENSION_INDEX, RUN_ROOT_RECORD, library_path};
use psiv_native_verify::sha256;
use serde_json::{Value, json};

use crate::run_root_common::{Checkout, write_file};

pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");
pub(crate) const TEST_VERSION: &str = "4.7.1";

pub(crate) fn setup_checkout(label: &str) -> Checkout {
    let checkout = Checkout::new(label);
    write_file(
        &checkout.source.join(VERSION_FILE),
        format!("{TEST_VERSION}\n").as_bytes(),
    );
    write_file(
        &checkout.source.join("rust/Cargo.toml"),
        b"[workspace]\nmembers = []\n",
    );
    checkout
}

pub(crate) fn write_exec(path: &Path, body: &str) {
    write_file(path, body.as_bytes());
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

pub(crate) fn run_bin(args: &[&str], env: &[(&str, Option<&str>)], cwd: &Path) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.arg("godot")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("PSIV_GODOT");
    for (key, value) in env {
        match value {
            Some(val) => {
                cmd.env(key, val);
            }
            None => {
                cmd.env_remove(key);
            }
        }
    }
    cmd.output().expect("spawn psiv-native-verify godot")
}

#[test]
fn cli_run_resolves_once_forwards_argv_and_env_and_manages_run_root_lifecycle() {
    let checkout = setup_checkout("godot-cli-run");
    let root_str = checkout.source.to_str().unwrap();

    // Fake Godot that counts every `--version` call, logs every forwarded arg
    // one per line (with sentinel delimiters), logs env vars, checks that the
    // `--path` project has a prepared `extension_list.cfg`, and exits with
    // `FAKE_EXIT_CODE` (default 0).
    let version_count = checkout.dir.join("version.count");
    let launch_log = checkout.dir.join("launch.log");
    let env_log = checkout.dir.join("env.log");
    let fake = checkout.dir.join("bin/fake-godot");
    write_exec(
        &fake,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             if [ \"${{1:-}}\" = '--version' ]; then\n\
               printf 'v\\n' >> '{vcount}'\n\
               echo '{ver}.stable.official.synthetic'\n\
               exit 0\n\
             fi\n\
             : > '{llog}'\n\
             for arg in \"$@\"; do\n\
               printf '<%s>\\n' \"$arg\" >> '{llog}'\n\
             done\n\
             printf 'SAVE=%s\\nDBG=%s\\n' \"${{PSIV_SAVE_DIR:-}}\" \"${{PSIV_DEBUG_CUSTOM:-}}\" > '{elog}'\n\
             if [ \"${{1:-}}\" = '--path' ] && [ -f \"${{2:-}}/{ext}\" ]; then\n\
               printf 'PREPARED=yes\\n' >> '{elog}'\n\
             else\n\
               printf 'PREPARED=no\\n' >> '{elog}'\n\
             fi\n\
             printf 'godot-stdout-line\\n'\n\
             exit \"${{FAKE_EXIT_CODE:-0}}\"\n",
            vcount = version_count.display(),
            ver = TEST_VERSION,
            llog = launch_log.display(),
            elog = env_log.display(),
            ext = EXTENSION_INDEX,
        ),
    );

    // 1) Explicit `--run-root` alias, one-shot removal, single `--version` probe,
    //    verbatim forwarded argv (including `--help`, `--dir`, `--run-root`,
    //    spaces, shell metacharacters, and `-- --path user-val`), env pass-through,
    //    and nonzero exit propagation.
    let rr_alias = checkout.dir.join("via-run-root");
    let out = run_bin(
        &[
            "--root",
            root_str,
            "run",
            "--run-root",
            rr_alias.to_str().unwrap(),
            "--",
            "--headless",
            "--help",
            "--dir",
            "/not-consumed",
            "--run-root",
            "/also-not-consumed",
            "arg with spaces",
            "$HOME;'quoted';echo nope",
            "--",
            "--path",
            "user-arg",
        ],
        &[
            ("PSIV_GODOT", Some(fake.to_str().unwrap())),
            ("PSIV_SAVE_DIR", Some("/sandbox/saves")),
            ("PSIV_DEBUG_CUSTOM", Some("0x8005")),
            ("FAKE_EXIT_CODE", Some("7")),
        ],
        &checkout.dir,
    );
    assert_eq!(
        out.status.code(),
        Some(7),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "godot-stdout-line\n");
    let expected_sha = sha256(b"library v1");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!(
            "godot: run root {}, library sha256 {expected_sha}",
            rr_alias.display()
        )),
        "stderr={stderr}"
    );
    // Exactly ONE `--version` probe (no duplicate resolution).
    assert_eq!(
        fs::read_to_string(&version_count).unwrap().lines().count(),
        1
    );
    // One-shot run root removed even on nonzero Godot exit, and checkout `godot/.godot` untouched.
    assert!(!rr_alias.exists());
    assert!(!checkout.source.join("godot/.godot").exists());

    let recorded_args: Vec<String> = fs::read_to_string(&launch_log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        recorded_args,
        vec![
            "<--path>".to_owned(),
            format!("<{}>", rr_alias.join("godot").display()),
            "<--headless>".to_owned(),
            "<--help>".to_owned(),
            "<--dir>".to_owned(),
            "</not-consumed>".to_owned(),
            "<--run-root>".to_owned(),
            "</also-not-consumed>".to_owned(),
            "<arg with spaces>".to_owned(),
            "<$HOME;'quoted';echo nope>".to_owned(),
            "<-->".to_owned(),
            "<--path>".to_owned(),
            "<user-arg>".to_owned(),
        ]
    );
    assert_eq!(
        fs::read_to_string(&env_log).unwrap(),
        "SAVE=/sandbox/saves\nDBG=0x8005\nPREPARED=yes\n"
    );

    // 2) `--dir` + `--keep`, then `--replace` with `--profile release` and `--library`.
    let kept_dir = checkout.dir.join("kept-rr");
    let kept = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            kept_dir.to_str().unwrap(),
            "--keep",
            "--",
            "--headless",
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(kept.status.code(), Some(0));
    assert!(kept_dir.join(RUN_ROOT_RECORD).is_file());
    assert!(kept_dir.join("godot/project.godot").is_file());

    // Without `--replace`, reusing the existing directory fails cleanly.
    let conflict = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            kept_dir.to_str().unwrap(),
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(conflict.status.code(), Some(1));
    assert!(kept_dir.join(RUN_ROOT_RECORD).is_file());

    // `--replace` + `--library` replaces the kept run root and records the override sha256.
    let custom_lib = checkout.dir.join("custom-lib.so");
    write_file(&custom_lib, b"custom library bytes");
    let custom_sha = sha256(b"custom library bytes");
    let replaced = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            kept_dir.to_str().unwrap(),
            "--replace",
            "--keep",
            "--library",
            custom_lib.to_str().unwrap(),
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(
        replaced.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&replaced.stderr)
    );
    assert!(String::from_utf8_lossy(&replaced.stderr).contains(&custom_sha));
    let record: Value =
        serde_json::from_str(&fs::read_to_string(kept_dir.join(RUN_ROOT_RECORD)).unwrap()).unwrap();
    assert_eq!(record["library_sha256"], json!(custom_sha));

    // `--profile release` snapshots `rust/target/release/libpsiv_godot.so`.
    let release_lib = library_path(&checkout.source, BuildProfile::Release);
    let missing_rel = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            checkout.dir.join("rel-miss").to_str().unwrap(),
            "--profile",
            "release",
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(missing_rel.status.code(), Some(1));
    assert!(!checkout.dir.join("rel-miss").exists());

    write_file(&release_lib, b"release library v2");
    let rel_sha = sha256(b"release library v2");
    let rel_dir = checkout.dir.join("rel-ok");
    let ok_rel = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            rel_dir.to_str().unwrap(),
            "--profile",
            "release",
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(ok_rel.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&ok_rel.stderr).contains(&rel_sha));
    assert!(!rel_dir.exists());

    // 3) Default run root (no `--dir` / `--run-root`) creates under `<repo>/build/run-roots/`
    //    and cleans up on exit unless `--keep`.
    let default_run = run_bin(
        &["run", "--root", root_str],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(default_run.status.code(), Some(0));
    let default_stderr = String::from_utf8_lossy(&default_run.stderr);
    let default_prefix = checkout.source.join("build/run-roots/");
    assert!(
        default_stderr.contains(default_prefix.to_str().unwrap()),
        "stderr={default_stderr}"
    );
    let remaining: Vec<_> = fs::read_dir(checkout.source.join("build/run-roots"))
        .unwrap()
        .collect();
    assert!(
        remaining.is_empty(),
        "default one-shot run root was not cleaned up"
    );

    let default_kept = run_bin(
        &["run", "--root", root_str, "--keep"],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(default_kept.status.code(), Some(0));
    let kept_entries: Vec<_> = fs::read_dir(checkout.source.join("build/run-roots"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(kept_entries.len(), 1);
    assert!(kept_entries[0].join(RUN_ROOT_RECORD).is_file());
}

#[test]
fn cli_run_refuses_escape_cases_spawn_failures_and_preserves_exit_code_on_cleanup_error() {
    let checkout = setup_checkout("godot-cli-escapes");
    let root_str = checkout.source.to_str().unwrap();
    let invoked = checkout.dir.join("godot-invoked");
    let fake = checkout.dir.join("bin/fake-godot");
    write_exec(
        &fake,
        &format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = '--version' ]; then\n\
               echo '{TEST_VERSION}.stable.official.x'\n\
               exit 0\n\
             fi\n\
             printf 'ran\\n' > '{inv}'\n\
             exit 0\n",
            inv = invoked.display(),
        ),
    );

    // 1) `--path` and `--path=...` escapes are refused before probing Godot,
    //    creating a run root (even with `--keep`), or replacing an existing one.
    let existing_rr = checkout.dir.join("existing-rr");
    let seed = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            existing_rr.to_str().unwrap(),
            "--keep",
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(seed.status.code(), Some(0));
    let _ = fs::remove_file(&invoked);

    for bad_args in [
        &["--headless", "--path", "/checkout/godot"][..],
        &["--path=/checkout/godot"][..],
    ] {
        let fresh = checkout.dir.join("escape-fresh");
        let mut argv = vec![
            "run",
            "--root",
            root_str,
            "--dir",
            fresh.to_str().unwrap(),
            "--keep",
            "--",
        ];
        argv.extend_from_slice(bad_args);
        let refused = run_bin(
            &argv,
            &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
            &checkout.dir,
        );
        assert_eq!(refused.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&refused.stderr).contains("must not pass --path"));
        assert!(!fresh.exists(), "--path escape must leave no run root");
        assert!(!invoked.exists(), "--path escape must not launch Godot");

        let mut replace_argv = vec![
            "run",
            "--root",
            root_str,
            "--dir",
            existing_rr.to_str().unwrap(),
            "--replace",
            "--",
        ];
        replace_argv.extend_from_slice(bad_args);
        let refused_replace = run_bin(
            &replace_argv,
            &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
            &checkout.dir,
        );
        assert_eq!(refused_replace.status.code(), Some(1));
        assert!(existing_rr.join(RUN_ROOT_RECORD).is_file());
    }

    // 2) Missing Godot leaves no run root and leaves `--replace` target untouched.
    let absent_rr = checkout.dir.join("no-godot-rr");
    let no_godot = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            absent_rr.to_str().unwrap(),
        ],
        &[(
            "PSIV_GODOT",
            Some(checkout.dir.join("no-godot").to_str().unwrap()),
        )],
        &checkout.dir,
    );
    assert_eq!(no_godot.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&no_godot.stderr).contains("no-godot"));
    assert!(!absent_rr.exists());

    let no_godot_replace = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            existing_rr.to_str().unwrap(),
            "--replace",
        ],
        &[(
            "PSIV_GODOT",
            Some(checkout.dir.join("no-godot").to_str().unwrap()),
        )],
        &checkout.dir,
    );
    assert_eq!(no_godot_replace.status.code(), Some(1));
    assert!(existing_rr.join(RUN_ROOT_RECORD).is_file());

    // 3) `--replace` refuses foreign directory, regular file, and symlink without modifying them.
    let foreign_dir = checkout.dir.join("foreign-dir");
    write_file(&foreign_dir.join("precious.txt"), b"keep me");
    let refused_dir = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            foreign_dir.to_str().unwrap(),
            "--replace",
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(refused_dir.status.code(), Some(1));
    assert_eq!(
        fs::read_to_string(foreign_dir.join("precious.txt")).unwrap(),
        "keep me"
    );

    let foreign_file = checkout.dir.join("foreign-file");
    write_file(&foreign_file, b"keep file");
    let refused_file = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            foreign_file.to_str().unwrap(),
            "--replace",
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(refused_file.status.code(), Some(1));
    assert_eq!(fs::read_to_string(&foreign_file).unwrap(), "keep file");

    let sym_target = checkout.dir.join("sym-target");
    write_file(&sym_target.join("stay.txt"), b"stay");
    let foreign_sym = checkout.dir.join("foreign-symlink");
    std::os::unix::fs::symlink(&sym_target, &foreign_sym).unwrap();
    let refused_sym = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            foreign_sym.to_str().unwrap(),
            "--replace",
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(refused_sym.status.code(), Some(1));
    assert!(
        foreign_sym
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(sym_target.join("stay.txt")).unwrap(),
        "stay"
    );

    // 4) Run root inside checkout's `godot/` is refused.
    let inside_godot = checkout.source.join("godot").join("nested-rr");
    let refused_inside = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            inside_godot.to_str().unwrap(),
        ],
        &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(refused_inside.status.code(), Some(1));
    assert!(!inside_godot.exists());

    // 5) Spawn failure (executable vanishes after `--version`): prints `cannot start`,
    //    never prints `godot: run root`, cleans up the one-shot run root, exits 1.
    let vanishing = checkout.dir.join("bin/vanishing-godot");
    write_exec(
        &vanishing,
        &format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = '--version' ]; then\n\
               echo '{TEST_VERSION}.stable.official.x'\n\
               rm -f \"$0\"\n\
               exit 0\n\
             fi\n"
        ),
    );
    let spawn_fail_rr = checkout.dir.join("spawn-fail-rr");
    let spawn_fail = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            spawn_fail_rr.to_str().unwrap(),
        ],
        &[("PSIV_GODOT", Some(vanishing.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(spawn_fail.status.code(), Some(1));
    let sf_stderr = String::from_utf8_lossy(&spawn_fail.stderr);
    assert!(sf_stderr.contains("cannot start"), "stderr={sf_stderr}");
    assert!(
        !sf_stderr.contains("godot: run root "),
        "stderr={sf_stderr}"
    );
    assert!(!spawn_fail_rr.exists());

    // 6) Cleanup failure after Godot exits preserves Godot's exit code and warns on stderr.
    let sabotaging = checkout.dir.join("bin/sabotage-rr-godot");
    write_exec(
        &sabotaging,
        &format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = '--version' ]; then\n\
               echo '{TEST_VERSION}.stable.official.x'\n\
               exit 0\n\
             fi\n\
             rm -f \"$(dirname \"$2\")/{RUN_ROOT_RECORD}\"\n\
             exit 9\n"
        ),
    );
    let sabotage_rr = checkout.dir.join("sabotage-rr");
    let sabotage = run_bin(
        &[
            "run",
            "--root",
            root_str,
            "--dir",
            sabotage_rr.to_str().unwrap(),
        ],
        &[("PSIV_GODOT", Some(sabotaging.to_str().unwrap()))],
        &checkout.dir,
    );
    assert_eq!(sabotage.status.code(), Some(9));
    assert!(String::from_utf8_lossy(&sabotage.stderr).contains("could not remove"));
}

fn refused_replacement(label: &str, alias: Option<&str>, extra: &[&str], code: i32) {
    let checkout = setup_checkout(label);
    let fake = checkout.dir.join("bin/stub");
    write_exec(
        &fake,
        &format!("#!/bin/sh\necho '{TEST_VERSION}.stable.official.synthetic'\n"),
    );
    let env = [("PSIV_GODOT", fake.to_str())];
    let repo = checkout.source.to_str().unwrap();
    let kept = checkout.dir.join("kept");
    let made = run_bin(
        &["run", "--root", repo, "--dir", "kept", "--keep"],
        &env,
        &checkout.dir,
    );
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let snapshots = [
        kept.join(RUN_ROOT_RECORD),
        kept.join("godot/project.godot"),
        library_path(&kept, BuildProfile::Debug),
    ];
    let originals = snapshots.each_ref().map(|p| fs::read(p).unwrap());
    std::os::unix::fs::symlink(&kept, checkout.dir.join("alias")).unwrap();
    let mut args = vec![
        "run",
        "--root",
        repo,
        "--dir",
        alias.unwrap_or("kept"),
        "--replace",
    ];
    args.extend_from_slice(extra);
    let failed = run_bin(&args, &env, &checkout.dir);
    for (path, expected) in snapshots.iter().zip(originals) {
        assert_eq!(
            fs::read(path).ok(),
            Some(expected),
            "lost {} for {args:?}",
            path.display()
        );
    }
    assert_eq!(failed.status.code(), Some(code), "{args:?}: {failed:?}");
}

#[test]
fn replace_refuses_trailing_slash_and_dot_on_a_link_to_a_kept_root() {
    for name in ["alias/", "alias/.", "alias/./", "alias"] {
        refused_replacement("godot-link-alias", Some(name), &[], 1);
    }
}

#[test]
fn replace_refuses_option_names_instead_of_missing_values() {
    for opt in ["--help", "-h", "--keep", "--profile=debug"] {
        refused_replacement("godot-value-refusal", None, &["--library", opt], 2);
    }
}

#[test]
fn replace_refuses_missing_library_without_discarding_the_saved_snapshot() {
    refused_replacement("godot-library-refusal", None, &["--library", "gone"], 1);
}
