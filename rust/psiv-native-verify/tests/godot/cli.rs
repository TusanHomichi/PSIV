//! Hermetic CLI parser and behavioral subprocess tests for
//! `psiv-native-verify godot` (bare resolve, `check`, `prepare`, `pin`, and
//! `exit-leaks`) (`#887`).
//!
//! `godot run` lifecycle, forwarded argv, `--dir`/`--run-root`, and escape
//! tests live in `run_cli.rs`; Linux signal supervision tests live in
//! `signals.rs`.

use std::path::PathBuf;

use psiv_native_verify::godot::{GodotAction, GodotPinArgs, GodotRunArgs, parse_godot_args};
use psiv_native_verify::run_root::BuildProfile;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn the_retired_json_protocol_cannot_prepare_or_change_a_project() {
    let dir = psiv_testkit::scratch_dir("retired-godot-bridge");
    std::fs::write(dir.join("project.godot"), "[application]\n").unwrap();
    let request = serde_json::json!({"operation":"run-root-prepare", "project":dir.path()});
    let error = psiv_native_verify::exchange(&request).expect_err("the operation was retired");
    assert_eq!(error.to_string(), "unknown native verification operation");
    assert!(!dir.join(".godot").exists());
}

#[test]
fn parse_godot_args_covers_all_modes_aliases_forwarding_and_errors() {
    assert_eq!(
        parse_godot_args(&strings(&[])),
        Ok(GodotAction::Resolve { root: None })
    );
    assert_eq!(
        parse_godot_args(&strings(&["--root", "/repo"])),
        Ok(GodotAction::Resolve {
            root: Some(PathBuf::from("/repo"))
        })
    );
    assert_eq!(
        parse_godot_args(&strings(&["--root=/repo", "check"])),
        Ok(GodotAction::Check {
            root: Some(PathBuf::from("/repo"))
        })
    );
    assert_eq!(
        parse_godot_args(&strings(&["prepare", "--root", "/repo"])),
        Ok(GodotAction::Prepare {
            root: Some(PathBuf::from("/repo"))
        })
    );
    assert_eq!(
        parse_godot_args(&strings(&["pin", "--sums-file=/tmp/sums.txt"])),
        Ok(GodotAction::Pin(GodotPinArgs {
            root: None,
            sums_file: Some(PathBuf::from("/tmp/sums.txt")),
            curl_bin: None,
        }))
    );
    assert_eq!(
        parse_godot_args(&strings(&[
            "--root",
            "/repo",
            "pin",
            "--curl-bin",
            "/bin/c"
        ])),
        Ok(GodotAction::Pin(GodotPinArgs {
            root: Some(PathBuf::from("/repo")),
            sums_file: None,
            curl_bin: Some(PathBuf::from("/bin/c")),
        }))
    );
    assert_eq!(
        parse_godot_args(&strings(&[
            "run",
            "--run-root",
            "/tmp/rr",
            "--replace",
            "--keep",
            "--profile=release",
            "--library",
            "/tmp/lib.so",
            "--",
            "--help",
            "--dir",
            "/ignored",
            "--",
            "--path",
            "user-arg",
        ])),
        Ok(GodotAction::Run(Box::new(GodotRunArgs {
            root: None,
            run_root: Some(PathBuf::from("/tmp/rr")),
            replace: true,
            keep: true,
            profile: BuildProfile::Release,
            library: Some(PathBuf::from("/tmp/lib.so")),
            godot_args: strings(&["--help", "--dir", "/ignored", "--", "--path", "user-arg"]),
        })))
    );
    assert_eq!(
        parse_godot_args(&strings(&["run", "--dir=/tmp/rr2"])),
        Ok(GodotAction::Run(Box::new(GodotRunArgs {
            run_root: Some(PathBuf::from("/tmp/rr2")),
            ..GodotRunArgs::default()
        })))
    );
    assert_eq!(
        parse_godot_args(&strings(&["exit-leaks", "--", "-leading.log", "b.log"])),
        Ok(GodotAction::ExitLeaks(vec![
            PathBuf::from("-leading.log"),
            PathBuf::from("b.log"),
        ]))
    );

    for help_argv in [
        &["-h"][..],
        &["--help"],
        &["check", "--help"],
        &["prepare", "-h"],
        &["pin", "--help"],
        &["run", "--help"],
        &["run", "-h", "--", "--headless"],
        &["exit-leaks", "--help"],
    ] {
        assert_eq!(
            parse_godot_args(&strings(help_argv)),
            Ok(GodotAction::Help),
            "help argv {help_argv:?}"
        );
    }

    for bad_argv in [
        &["bogus"][..],
        &["--bogus"],
        &["--root"],
        &["--root", ""],
        &["--root", "/a", "--root", "/b"],
        &["--root", "/a", "check", "--root", "/b"],
        &["--", "--headless"],
        &["check", "extra"],
        &["check", "--keep"],
        &["prepare", "extra"],
        &["prepare", "--dir", "/x"],
        &["pin", "extra"],
        &["pin", "--sums-file"],
        &["pin", "--sums-file", ""],
        &["pin", "--sums-file", "/a", "--sums-file", "/b"],
        &["pin", "--curl-bin", "/a", "--curl-bin", "/b"],
        &["pin", "--sums-file", "/a", "--curl-bin", "/b"],
        &["run", "positional"],
        &["run", "--headless"],
        &["run", "--dir"],
        &["run", "--dir="],
        &["run", "--run-root", ""],
        &["run", "--dir", "/a", "--dir", "/b"],
        &["run", "--dir", "/a", "--run-root", "/b"],
        &["run", "--replace=true"],
        &["run", "--keep=1"],
        &["run", "--profile"],
        &["run", "--profile", "fast"],
        &["run", "--profile", "debug", "--profile", "release"],
        &["run", "--library"],
        &["run", "--library", ""],
        &["run", "--library", "/a", "--library", "/b"],
        &["exit-leaks"],
        &["exit-leaks", "--bogus"],
        &["exit-leaks", ""],
        &["--root", "/repo", "exit-leaks", "a.log"],
    ] {
        assert!(
            parse_godot_args(&strings(bad_argv)).is_err(),
            "expected parse error for {bad_argv:?}"
        );
    }
}

#[cfg(unix)]
mod subprocess {
    use std::fs;
    use std::path::Path;

    use psiv_native_verify::godot::{
        DOWNLOADS_FILE, DownloadKind, GodotVersion, VERSION_FILE, sums_url,
    };
    use psiv_native_verify::run_root::EXTENSION_INDEX;
    use serde_json::{Value, json};

    use crate::helpers::FakeGodotFixture;
    use crate::run_cli::{TEST_VERSION, run_bin, setup_checkout, write_exec};
    use crate::run_root_common::write_file;

    #[test]
    fn cli_resolve_check_and_usage_errors() {
        let fixture = FakeGodotFixture::new("godot-cli-resolve");
        let good = fixture.fake_script(
            "named/godot",
            &format!("{TEST_VERSION}.stable.official.x"),
            0,
        );
        let path_good =
            fixture.fake_script("bin/godot", &format!("{TEST_VERSION}.stable.official.p"), 0);
        let wrong = fixture.fake_script("named/wrong", "4.6.1.stable.official.old", 0);
        let rc = fixture.fake_script("named/rc", &format!("{TEST_VERSION}.rc1.official.x"), 0);
        let failing = fixture.fake_script(
            "named/fail",
            &format!("{TEST_VERSION}.stable.official.x"),
            1,
        );
        let noisy = fixture.fake_script("named/noise", "Godot Engine", 0);
        let root_str = fixture.dir.to_str().unwrap();

        // Bare `godot` prints resolved path to stdout; `check` prints to stderr only.
        let ok = run_bin(
            &["--root", root_str],
            &[("PSIV_GODOT", Some(good.to_str().unwrap()))],
            &fixture.dir,
        );
        assert_eq!(ok.status.code(), Some(0));
        assert_eq!(
            String::from_utf8_lossy(&ok.stdout).trim(),
            good.to_str().unwrap()
        );
        assert_eq!(String::from_utf8_lossy(&ok.stderr), "");

        let checked = run_bin(
            &["check", "--root", root_str],
            &[("PSIV_GODOT", Some(good.to_str().unwrap()))],
            &fixture.dir,
        );
        assert_eq!(checked.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&checked.stdout), "");
        assert!(
            String::from_utf8_lossy(&checked.stderr)
                .contains(&format!("godot: {} is the pinned Godot", good.display()))
        );

        // Empty PSIV_GODOT falls back to PATH.
        let bin_dir = fixture.path_str("bin");
        let via_path = run_bin(
            &["--root", root_str],
            &[("PSIV_GODOT", Some("")), ("PATH", Some(&bin_dir))],
            &fixture.dir,
        );
        assert_eq!(via_path.status.code(), Some(0));
        assert_eq!(
            String::from_utf8_lossy(&via_path.stdout).trim(),
            path_good.to_str().unwrap()
        );

        // Missing PSIV_GODOT does NOT fall back to PATH.
        let missing_env = run_bin(
            &["--root", root_str],
            &[
                ("PSIV_GODOT", Some(fixture.path_str("missing").as_str())),
                ("PATH", Some(&bin_dir)),
            ],
            &fixture.dir,
        );
        assert_eq!(missing_env.status.code(), Some(1));
        assert_eq!(String::from_utf8_lossy(&missing_env.stdout), "");
        assert!(String::from_utf8_lossy(&missing_env.stderr).contains("is not an executable file"));

        // Wrong version, prerelease, failing probe, noisy probe, and missing Godot all exit 1.
        let empty_dir = fixture.path_str("empty");
        for (bin_opt, path_env, expected) in [
            (
                Some(wrong.as_path()),
                "",
                "is Godot 4.6.1; PSIV needs 4.7.1",
            ),
            (
                Some(rc.as_path()),
                "",
                "is Godot 4.7.1 rc1; PSIV needs the stable 4.7.1 release",
            ),
            (Some(failing.as_path()), "", "reported no version (exit 1)"),
            (Some(noisy.as_path()), "", "reported no version"),
            (None, empty_dir.as_str(), "no Godot: set PSIV_GODOT"),
        ] {
            let out = run_bin(
                &["--root", root_str],
                &[
                    ("PSIV_GODOT", bin_opt.and_then(Path::to_str)),
                    ("PATH", Some(path_env)),
                ],
                &fixture.dir,
            );
            assert_eq!(out.status.code(), Some(1), "expected exit 1 for {expected}");
            assert_eq!(String::from_utf8_lossy(&out.stdout), "");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains(expected),
                "stderr={stderr:?}, want {expected:?}"
            );
        }

        // `.0` release equivalence through the CLI.
        fixture.set_pinned_version("4.7.0\n");
        let dot_zero = fixture.fake_script("named/dotzero", "4.7.stable.official.abc", 0);
        let ok_zero = run_bin(
            &["--root", root_str],
            &[("PSIV_GODOT", Some(dot_zero.to_str().unwrap()))],
            &fixture.dir,
        );
        assert_eq!(ok_zero.status.code(), Some(0));
        assert_eq!(
            String::from_utf8_lossy(&ok_zero.stdout).trim(),
            dot_zero.to_str().unwrap()
        );

        // Malformed `.godot-version` exits 1.
        fixture.set_pinned_version("v4.7.1\n");
        let bad_ver = run_bin(&["--root", root_str], &[("PATH", Some(""))], &fixture.dir);
        assert_eq!(bad_ver.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&bad_ver.stderr).contains("must hold one version"));

        // Usage errors exit 2; `--help` exits 0 without touching Godot.
        let bad_cmd = run_bin(&["bogus"], &[("PATH", Some(""))], &fixture.dir);
        assert_eq!(bad_cmd.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&bad_cmd.stderr).contains("usage: psiv-native-verify godot")
        );

        let help = run_bin(&["--help"], &[("PATH", Some(""))], &fixture.dir);
        assert_eq!(help.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&help.stdout).contains("usage: psiv-native-verify godot"));
    }

    #[test]
    fn cli_prepare_requires_godot_is_idempotent_keeps_extensions_and_refuses_unwritable() {
        let checkout = setup_checkout("godot-cli-prepare");
        let fake = checkout.dir.join("bin/fake-godot");
        write_exec(
            &fake,
            &format!(
                "#!/bin/sh\n[ \"$1\" = --version ] && echo '{TEST_VERSION}.stable.official.x'\n"
            ),
        );
        let root_str = checkout.source.to_str().unwrap();
        let index = checkout.source.join("godot").join(EXTENSION_INDEX);

        // Discovering repo root from a subdirectory (`godot/`) without `--root`.
        let discovered = run_bin(
            &[],
            &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
            &checkout.source.join("godot"),
        );
        assert_eq!(discovered.status.code(), Some(0));
        assert_eq!(
            String::from_utf8_lossy(&discovered.stdout).trim(),
            fake.to_str().unwrap()
        );

        // Missing Godot fails before writing extension_list.cfg.
        let no_godot = run_bin(
            &["prepare", "--root", root_str],
            &[("PATH", Some(""))],
            &checkout.dir,
        );
        assert_eq!(no_godot.status.code(), Some(1));
        assert!(!index.exists());

        // First prepare writes the index; second is idempotent.
        let first = run_bin(
            &["prepare", "--root", root_str],
            &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
            &checkout.dir,
        );
        assert_eq!(
            first.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        assert!(String::from_utf8_lossy(&first.stderr).contains("godot: godot/ prepared"));
        assert_eq!(
            fs::read_to_string(&index).unwrap(),
            "res://psiv.gdextension\n"
        );

        let second = run_bin(
            &["prepare", "--root", root_str],
            &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
            &checkout.dir,
        );
        assert_eq!(second.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&second.stderr).contains("godot: godot/ already prepared"));

        // Other listed extensions are preserved.
        fs::write(&index, "res://field.tscn\n").unwrap();
        let kept = run_bin(
            &["prepare", "--root", root_str],
            &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
            &checkout.dir,
        );
        assert_eq!(kept.status.code(), Some(0));
        assert_eq!(
            fs::read_to_string(&index).unwrap(),
            "res://field.tscn\nres://psiv.gdextension\n"
        );

        // Unwritable `.godot` (a regular file where the directory goes) is refused.
        fs::remove_dir_all(checkout.source.join("godot/.godot")).unwrap();
        fs::write(checkout.source.join("godot/.godot"), "not a dir").unwrap();
        let unwritable = run_bin(
            &["prepare", "--root", root_str],
            &[("PSIV_GODOT", Some(fake.to_str().unwrap()))],
            &checkout.dir,
        );
        assert_eq!(unwritable.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&unwritable.stderr).contains("cannot write"));
    }

    #[test]
    fn cli_pin_writes_downloads_from_sums_file_or_curl_and_preserves_file_on_errors() {
        let checkout = setup_checkout("godot-cli-pin");
        let version = GodotVersion::parse("9.9.9").unwrap();
        write_file(&checkout.source.join(VERSION_FILE), b"9.9.9\n");
        let downloads = checkout.source.join(DOWNLOADS_FILE);
        write_file(&downloads, b"{\"1.0\": {}}\n");

        let editor = DownloadKind::Editor.file_name(&version);
        let templates = DownloadKind::Templates.file_name(&version);
        let sums_text = format!(
            "{a}  {editor}\n{b}  {mono}\n{c} *{templates}\n",
            a = "a".repeat(128),
            b = "b".repeat(128),
            mono = editor.replace("linux.x86_64", "mono_linux_x86_64"),
            c = "c".repeat(128),
        );
        let sums_file = checkout.dir.join("SHA512-SUMS.txt");
        write_file(&sums_file, sums_text.as_bytes());
        let root_str = checkout.source.to_str().unwrap();

        // 1) `--sums-file` works with zero Godot and empty PATH.
        let via_file = run_bin(
            &[
                "pin",
                "--root",
                root_str,
                "--sums-file",
                sums_file.to_str().unwrap(),
            ],
            &[("PATH", Some(""))],
            &checkout.dir,
        );
        assert_eq!(
            via_file.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&via_file.stderr)
        );
        let stderr = String::from_utf8_lossy(&via_file.stderr);
        assert!(
            stderr.contains(&format!(
                "godot: pinned {editor}, {templates} in {DOWNLOADS_FILE}"
            )),
            "stderr={stderr}"
        );
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&downloads).unwrap()).unwrap();
        assert_eq!(
            parsed,
            json!({
                "9.9.9": {
                    "editor": { "file": editor, "sha512": "a".repeat(128) },
                    "templates": { "file": templates, "sha512": "c".repeat(128) }
                }
            })
        );

        // 2) `--curl-bin` passes exact flags and release sums URL, and replaces old pins.
        fs::write(&downloads, "{\"0.1\": {}}\n").unwrap();
        let curl_argv_log = checkout.dir.join("curl.argv");
        let fake_curl = checkout.dir.join("bin/fake-curl");
        write_exec(
            &fake_curl,
            &format!(
                "#!/bin/sh\nset -eu\n: > '{log}'\nfor arg in \"$@\"; do\n  printf '%s\\n' \"$arg\" >> '{log}'\ndone\nwhile IFS= read -r line || [ -n \"$line\" ]; do\n  printf '%s\\n' \"$line\"\ndone < '{sums}'\n",
                log = curl_argv_log.display(),
                sums = sums_file.display(),
            ),
        );
        let via_curl = run_bin(
            &[
                "pin",
                "--root",
                root_str,
                "--curl-bin",
                fake_curl.to_str().unwrap(),
            ],
            &[("PATH", Some(""))],
            &checkout.dir,
        );
        assert_eq!(
            via_curl.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&via_curl.stderr)
        );
        let recorded_curl_args: Vec<String> = fs::read_to_string(&curl_argv_log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        let expected_url = sums_url(&version);
        assert_eq!(
            recorded_curl_args,
            [
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--max-time",
                "60",
                expected_url.as_str(),
            ]
        );
        let after_curl = fs::read_to_string(&downloads).unwrap();
        assert!(after_curl.contains("\"9.9.9\"") && !after_curl.contains("\"0.1\""));

        // 3) Negative controls: failing curl, non-UTF-8 curl output, and bad sums
        //    all exit 1 and leave the existing downloads file untouched.
        let failing_curl = checkout.dir.join("bin/fail-curl");
        write_exec(&failing_curl, "#!/bin/sh\necho 'HTTP 404' >&2\nexit 22\n");
        let err_curl = run_bin(
            &[
                "pin",
                "--root",
                root_str,
                "--curl-bin",
                failing_curl.to_str().unwrap(),
            ],
            &[("PATH", Some(""))],
            &checkout.dir,
        );
        assert_eq!(err_curl.status.code(), Some(1));
        let err_curl_stderr = String::from_utf8_lossy(&err_curl.stderr);
        assert!(err_curl_stderr.contains("cannot fetch") && err_curl_stderr.contains("HTTP 404"));
        assert_eq!(fs::read_to_string(&downloads).unwrap(), after_curl);

        let bad_utf8_curl = checkout.dir.join("bin/bad-utf8-curl");
        write_exec(&bad_utf8_curl, "#!/bin/sh\nprintf '\\377\\376'\n");
        let err_utf8 = run_bin(
            &[
                "pin",
                "--root",
                root_str,
                "--curl-bin",
                bad_utf8_curl.to_str().unwrap(),
            ],
            &[("PATH", Some(""))],
            &checkout.dir,
        );
        assert_eq!(err_utf8.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&err_utf8.stderr).contains("cannot fetch"));
        assert_eq!(fs::read_to_string(&downloads).unwrap(), after_curl);

        let bad_sums = checkout.dir.join("bad-sums.txt");
        write_file(
            &bad_sums,
            format!("{}  {editor}\n", "a".repeat(127)).as_bytes(),
        );
        let err_sums = run_bin(
            &[
                "pin",
                "--root",
                root_str,
                "--sums-file",
                bad_sums.to_str().unwrap(),
            ],
            &[("PATH", Some(""))],
            &checkout.dir,
        );
        assert_eq!(err_sums.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&err_sums.stderr).contains("lists no SHA-512 for"));
        assert_eq!(fs::read_to_string(&downloads).unwrap(), after_curl);
    }

    #[test]
    fn cli_exit_leaks_delegates_to_psiv_exit_leaks_for_clean_leaked_and_error_logs() {
        let fixture = FakeGodotFixture::new("godot-cli-exit-leaks");
        let clean = fixture.write_file("clean.log", b"Godot Engine\nall clear\n");
        let missing = fixture.dir.join("does-not-exist.log");
        let dir_log = fixture.dir.join("a-dir");
        fs::create_dir(&dir_log).unwrap();

        let ok = run_bin(
            &[
                "exit-leaks",
                clean.to_str().unwrap(),
                missing.to_str().unwrap(),
                dir_log.to_str().unwrap(),
            ],
            &[],
            &fixture.dir,
        );
        assert_eq!(ok.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&ok.stdout), "");

        let _leak_a = fixture.write_file(
            "-dash.log",
            b"WARNING: 2 ObjectDB instances were leaked at exit.\n\xff\xfe  Resource still in use: res://field.tscn (PackedScene)\n",
        );
        let leak_b = fixture.write_file(
            "second.log",
            b"WARNING: 2 ObjectDB instances were leaked at exit.\nPages in use exist at exit in PagedAllocator\n",
        );
        // Leading `-` filename requires `--` separator and resolves relative to cwd.
        let found = run_bin(
            &["exit-leaks", "--", "-dash.log", leak_b.to_str().unwrap()],
            &[],
            &fixture.dir,
        );
        assert_eq!(found.status.code(), Some(1));
        let lines: Vec<String> = String::from_utf8_lossy(&found.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            lines,
            [
                "WARNING: 2 ObjectDB instances were leaked at exit.",
                "\u{fffd}\u{fffd}  Resource still in use: res://field.tscn (PackedScene)",
                "Pages in use exist at exit in PagedAllocator",
            ]
        );

        // Unreadable path (symlink loop) exits 2 with diagnostic on stderr.
        let loop_link = fixture.dir.join("loop.log");
        std::os::unix::fs::symlink(&loop_link, &loop_link).unwrap();
        let bad = run_bin(
            &["exit-leaks", loop_link.to_str().unwrap()],
            &[],
            &fixture.dir,
        );
        assert_eq!(bad.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&bad.stderr).contains("psiv-exit-leaks:"));

        // Zero logs exits 2 with usage.
        let empty = run_bin(&["exit-leaks"], &[], &fixture.dir);
        assert_eq!(empty.status.code(), Some(2));
    }
}
