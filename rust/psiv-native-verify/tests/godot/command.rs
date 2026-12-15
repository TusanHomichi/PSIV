//! Tests for safe `godot_command` construction directly bound to
//! `psiv_native_verify::run_root::RunRoot`, project membership enforcement,
//! and argument safety controls.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

#[cfg(unix)]
use psiv_native_verify::godot::godot_command;
use psiv_native_verify::godot::{
    GodotCommandOptions, GodotEnv, godot_command_for, godot_command_with, resolve_with,
};
use psiv_native_verify::run_root::{
    BuildProfile, LibraryCopy, RunRoot, RunRootRecord, create_run_root,
};

use crate::helpers::{FakeGodotFixture, probe_returning};
use crate::run_root_common::Checkout;

fn empty_projects_run_root(root: PathBuf) -> RunRoot {
    let library = root.join("rust/target/debug/libpsiv_godot.so");
    let record = RunRootRecord {
        root: root.clone(),
        projects: Vec::new(),
        profile: BuildProfile::Debug,
        library: library.clone(),
        library_sha256: "0".repeat(64),
        library_source: library.clone(),
        library_copy: LibraryCopy::Copy,
        pack: None,
        pack_target: None,
        pack_copy: None,
        pack_sha256: None,
        created_s: 0.0,
    };
    RunRoot {
        root,
        projects: Vec::new(),
        library,
        library_sha256: "0".repeat(64),
        record,
    }
}

#[test]
fn godot_command_binds_real_run_root_default_or_worker_project_with_optional_prefix() {
    let fixture = FakeGodotFixture::new("godot-cmd-ok");
    let input = fixture.make_executable_placeholder("bin/godot", "#!/bin/sh\n");
    let fake = fixture.dir.join("bin").join("godot");
    let checkout = Checkout::new("godot-cmd-rr");
    let run_root = create_run_root(
        &checkout.dir.join("run"),
        &checkout.options().with_projects(2),
    )
    .expect("create 2-project run root");
    let env = GodotEnv::new().with_godot(input);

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
    assert_eq!(cmd.project(), run_root.project());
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

    // Explicit worker project (`projects[1]`) and wrapper prefix bound directly to `&RunRoot`.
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
    let prefixed = godot_command_for(&run_root, verified, &prefixed_options)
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
    run_root.release().expect("release run root");
}

#[test]
fn godot_command_refuses_foreign_project_empty_root_and_unsafe_arguments() {
    let fixture = FakeGodotFixture::new("godot-cmd-neg");
    let fake = fixture.make_executable_placeholder("bin/godot", "#!/bin/sh\n");
    let checkout = Checkout::new("godot-cmd-neg-rr");
    let run_root = checkout.create("run").expect("create run root");
    let env = GodotEnv::new().with_godot(fake.to_string_lossy().as_ref());

    // Foreign project (including the checkout's own `godot/`) must be rejected BEFORE probing Godot.
    let foreign = checkout.source.join("godot");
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
    let empty_root = empty_projects_run_root(fixture.dir.join("empty-run"));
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
    for options in [
        GodotCommandOptions::new().with_args(["--headless", "--path", "/checkout/godot"]),
        GodotCommandOptions::new().arg("--path=/checkout/godot"),
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            GodotCommandOptions::new().arg(OsString::from_vec(b"--path=\xff".to_vec()))
        },
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let mut arg = OsString::from("--path=");
            arg.push(OsString::from_wide(&[0xd800]));
            GodotCommandOptions::new().arg(arg)
        },
    ] {
        let err = godot_command_with(
            &run_root,
            &options,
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
        &GodotCommandOptions::new().with_args(["--script", "broken\0path"]),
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
fn godot_command_end_to_end_with_real_run_root_fake_script_and_resolution_failure() {
    let fixture = FakeGodotFixture::new("godot-cmd-e2e");
    let ok_fake = fixture.fake_script("bin/godot", "4.7.1.stable.official.e2e", 0);
    let checkout = Checkout::new("godot-cmd-e2e-rr");
    let run_root = checkout.create("run").expect("create run root");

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
            run_root.project().as_os_str().to_os_string(),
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
