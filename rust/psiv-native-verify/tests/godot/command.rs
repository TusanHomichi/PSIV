//! Tests for safe `godot_command` construction, `RunRootView` compatibility,
//! project membership enforcement, and argument safety controls.

use std::ffi::OsStr;
#[cfg(unix)]
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use psiv_native_verify::godot::godot_command;
use psiv_native_verify::godot::{
    GodotCommandOptions, GodotEnv, RunRootPaths, RunRootView, godot_command_for,
    godot_command_with, resolve_with,
};

use crate::helpers::{FakeGodotFixture, probe_returning};

/// Minimal stand-in mirroring `crate::run_root::RunRoot`'s `root` and
/// `projects` layout from commit `a9a814a5`.
struct FakeRunRoot {
    root: PathBuf,
    projects: Vec<PathBuf>,
}

impl RunRootView for FakeRunRoot {
    fn root(&self) -> &Path {
        &self.root
    }

    fn projects(&self) -> &[PathBuf] {
        &self.projects
    }
}

#[test]
fn godot_command_binds_default_or_selected_project_with_optional_prefix() {
    let fixture = FakeGodotFixture::new("godot-cmd-ok");
    let fake = fixture.make_executable_placeholder("bin/godot", "#!/bin/sh\n");
    let run_root = FakeRunRoot {
        root: fixture.dir.join("run"),
        projects: vec![
            fixture.dir.join("run/godot"),
            fixture.dir.join("run/godot-1"),
        ],
    };
    let env = GodotEnv::new().with_godot(fake.to_string_lossy().as_ref());

    // Default project (`projects[0]`), no prefix.
    let options = GodotCommandOptions::new()
        .with_args(["--headless", "--audio-driver", "Dummy"])
        .arg("--quit-after")
        .arg("30");
    let cmd = godot_command_with(
        &run_root,
        &options,
        &env,
        &fixture.version_file,
        |_, _| None,
        probe_returning("4.7.1.stable.official.cmd\n", Some(0)),
    )
    .expect("build default command");

    assert_eq!(cmd.program(), fake.as_os_str());
    assert_eq!(cmd.project(), run_root.projects[0].as_path());
    assert_eq!(cmd.godot().path(), fake.as_path());
    assert_eq!(
        cmd.argv_utf8().expect("utf8 argv"),
        vec![
            fake.to_string_lossy().into_owned(),
            "--path".to_owned(),
            run_root.projects[0].to_string_lossy().into_owned(),
            "--headless".to_owned(),
            "--audio-driver".to_owned(),
            "Dummy".to_owned(),
            "--quit-after".to_owned(),
            "30".to_owned(),
        ]
    );
    let std_cmd = cmd.to_std_command();
    assert_eq!(std_cmd.get_program(), fake.as_os_str());

    // Explicit worker project (`projects[1]`) and wrapper prefix using `RunRootPaths`.
    let borrowed = RunRootPaths::new(&run_root.root, &run_root.projects);
    let prefixed_options = GodotCommandOptions::new()
        .with_project(&run_root.projects[1])
        .with_prefix(["timeout", "9s"])
        .with_args(["--headless", "--", "--path", "user-arg-allowed"]);
    let verified = resolve_with(
        &env,
        &fixture.version_file,
        |_, _| None,
        probe_returning("4.7.1.stable.official.cmd\n", Some(0)),
    )
    .expect("resolve executable");
    let prefixed = godot_command_for(&borrowed, verified, &prefixed_options)
        .expect("build prefixed worker command");

    assert_eq!(prefixed.program(), OsStr::new("timeout"));
    assert_eq!(prefixed.project(), run_root.projects[1].as_path());
    assert_eq!(
        prefixed.argv_utf8().expect("utf8 prefixed argv"),
        vec![
            "timeout".to_owned(),
            "9s".to_owned(),
            fake.to_string_lossy().into_owned(),
            "--path".to_owned(),
            run_root.projects[1].to_string_lossy().into_owned(),
            "--headless".to_owned(),
            "--".to_owned(),
            "--path".to_owned(),
            "user-arg-allowed".to_owned(),
        ]
    );
}

#[test]
fn godot_command_refuses_foreign_project_empty_root_and_unsafe_arguments() {
    let fixture = FakeGodotFixture::new("godot-cmd-neg");
    let fake = fixture.make_executable_placeholder("bin/godot", "#!/bin/sh\n");
    let run_root = FakeRunRoot {
        root: fixture.dir.join("run"),
        projects: vec![fixture.dir.join("run/godot")],
    };
    let env = GodotEnv::new().with_godot(fake.to_string_lossy().as_ref());

    // Foreign project must be rejected BEFORE probing Godot.
    let foreign = fixture.dir.join("checkout/godot");
    let mut probe_calls = 0usize;
    let err = godot_command_with(
        &run_root,
        &GodotCommandOptions::new().with_project(&foreign),
        &env,
        &fixture.version_file,
        |_, _| None,
        |_| {
            probe_calls += 1;
            panic!("probe must not run for a foreign project");
        },
    )
    .expect_err("foreign project must fail");
    assert_eq!(probe_calls, 0);
    assert!(
        err.message().contains("is not a project of the run root"),
        "unexpected foreign project error: {err}"
    );

    // Empty run root projects slice is refused cleanly without panicking.
    let empty_root = RunRootPaths::new(&run_root.root, &[]);
    let err = godot_command_with(
        &empty_root,
        &GodotCommandOptions::new(),
        &env,
        &fixture.version_file,
        |_, _| None,
        probe_returning("4.7.1.stable.official.cmd\n", Some(0)),
    )
    .expect_err("empty projects must fail");
    assert!(
        err.message().contains("has no projects"),
        "unexpected empty root error: {err}"
    );

    // Empty prefix program is refused.
    let err = godot_command_with(
        &run_root,
        &GodotCommandOptions::new().with_prefix([""]),
        &env,
        &fixture.version_file,
        |_, _| None,
        probe_returning("4.7.1.stable.official.cmd\n", Some(0)),
    )
    .expect_err("empty prefix must fail");
    assert!(
        err.message().contains("prefix program must not be empty"),
        "unexpected empty prefix error: {err}"
    );

    // Attempting to override `--path` before `--` is refused.
    for bad_args in [
        vec!["--headless", "--path", "/checkout/godot"],
        vec!["--path=/checkout/godot"],
    ] {
        let err = godot_command_with(
            &run_root,
            &GodotCommandOptions::new().with_args(bad_args),
            &env,
            &fixture.version_file,
            |_, _| None,
            probe_returning("4.7.1.stable.official.cmd\n", Some(0)),
        )
        .expect_err("--path override must fail");
        assert!(
            err.message().contains("must not pass --path"),
            "unexpected --path override error: {err}"
        );
    }

    // NUL bytes in prefix or arguments are refused.
    let err = godot_command_with(
        &run_root,
        &GodotCommandOptions::new().with_prefix(["timeout", "9\0s"]),
        &env,
        &fixture.version_file,
        |_, _| None,
        probe_returning("4.7.1.stable.official.cmd\n", Some(0)),
    )
    .expect_err("NUL in prefix must fail");
    assert!(
        err.message().contains("NUL byte"),
        "unexpected error: {err}"
    );

    let err = godot_command_with(
        &run_root,
        &GodotCommandOptions::new().with_args(["--script", "bad\0.gd"]),
        &env,
        &fixture.version_file,
        |_, _| None,
        probe_returning("4.7.1.stable.official.cmd\n", Some(0)),
    )
    .expect_err("NUL in arg must fail");
    assert!(
        err.message().contains("NUL byte"),
        "unexpected error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn godot_command_end_to_end_with_fake_script_and_resolution_failure() {
    let fixture = FakeGodotFixture::new("godot-cmd-e2e");
    let ok_fake = fixture.fake_script("bin/godot", "4.7.1.stable.official.e2e", 0);
    let run_root = FakeRunRoot {
        root: fixture.dir.join("run"),
        projects: vec![fixture.dir.join("run/godot")],
    };

    let cmd = godot_command(
        &run_root,
        &GodotCommandOptions::new().arg("--headless"),
        &GodotEnv::new().with_godot(ok_fake.to_string_lossy().as_ref()),
        &fixture.version_file,
    )
    .expect("godot_command resolves fake script");
    assert_eq!(cmd.program(), ok_fake.as_os_str());
    assert_eq!(
        cmd.args(),
        [
            OsString::from("--path"),
            run_root.projects[0].as_os_str().to_os_string(),
            OsString::from("--headless"),
        ]
    );

    let wrong = fixture.fake_script("bin/old", "4.6.1.stable.official.old", 0);
    let err = godot_command(
        &run_root,
        &GodotCommandOptions::new(),
        &GodotEnv::new().with_godot(wrong.to_string_lossy().as_ref()),
        &fixture.version_file,
    )
    .expect_err("wrong version fails godot_command");
    assert!(
        err.message().contains("is Godot 4.6.1; PSIV needs 4.7.1"),
        "unexpected resolution error: {err}"
    );
}
