//! Tests for `find`, `linux_runtime_env_file`, `check`, `resolve`, and
//! `require`, including failure controls via fakes and probe hooks.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use psiv_native_verify::godot::{
    GodotEnv, VersionProbeError, check_with_probe, find, find_with, linux_runtime_env_file,
    linux_runtime_env_file_with, resolve_with,
};

use crate::helpers::{FakeGodotFixture, probe_returning};

#[cfg(unix)]
#[test]
fn named_editor_wins_over_a_shadow_on_path() {
    use psiv_native_verify::godot::probe_version_with_timeout;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::process::Command;

    // Isolate cwd and the process environment from other test threads.
    if let Some(version_file) = std::env::var_os("PSIV_TEST_RESOLVER_PIN") {
        let env = GodotEnv::from_process();
        let resolved =
            psiv_native_verify::godot::resolve(&env, &PathBuf::from(version_file)).unwrap();
        assert_eq!(
            resolved.path(),
            std::env::current_dir().unwrap().join("editor")
        );
        assert!(!format!("{env:?}").contains("UNRELATED_VALUE"));
        let direct = probe_version_with_timeout(Path::new("editor"), Duration::from_secs(5))
            .expect("probe the local editor directly");
        assert_eq!(direct.stdout.trim(), "4.7.1.stable.official");
        return;
    }

    let fixture = FakeGodotFixture::new("godot-override");
    fixture.make_executable_placeholder(
        "editor",
        "#!/bin/sh\necho probed > marker\necho 4.7.1.stable.official\n",
    );
    fixture.fake_script("other/editor", "4.6.stable.official", 0);
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "resolution::named_editor_wins_over_a_shadow_on_path",
        ])
        .current_dir(&fixture.dir)
        .env("PSIV_TEST_RESOLVER_PIN", &fixture.version_file)
        .env("PSIV_GODOT", "editor")
        .env("PATH", fixture.dir.join("other"))
        .env("UNRELATED_VALUE", OsStr::from_bytes(b"\xff"))
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
    assert!(fixture.dir.join("marker").is_file());
}

#[cfg(unix)]
#[test]
fn probe_drains_both_streams_and_refuses_excess_output() {
    use psiv_native_verify::godot::probe_version_with_timeout;

    let fixture = FakeGodotFixture::new("godot-probe-volume");
    let script = fixture.make_executable_placeholder(
        "bin/godot",
        "#!/bin/sh\nprintf '%131072s' x >&2\necho 4.7.1.stable\n",
    );
    let result = probe_version_with_timeout(&script, Duration::from_secs(5)).unwrap();
    assert_eq!(result.stderr.len(), 131072);
    assert_eq!(result.stdout.trim(), "4.7.1.stable");

    let noisy =
        fixture.make_executable_placeholder("bin/noisy", "#!/bin/sh\nprintf '%1048577s' x\n");
    let error = probe_version_with_timeout(&noisy, Duration::from_secs(5)).unwrap_err();
    assert!(error.to_string().contains("excessive"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_wrapper_cannot_hold_the_version_probe_open_through_an_inherited_pipe() {
    use psiv_native_verify::godot::probe_version_with_timeout;
    use std::time::Instant;

    let fixture = FakeGodotFixture::new("godot-probe-pipes");
    // The wrapper exits successfully, but its helper holds both pipes.
    // Give that helper a finite lifetime even if the implementation regresses.
    let fake = fixture.make_executable_placeholder(
        "bin/godot",
        "#!/bin/sh\necho 4.7.1.stable.official\nsleep 4 &\nexit 0\n",
    );
    let timeout = Duration::from_millis(300);
    let started = Instant::now();
    let result = probe_version_with_timeout(&fake, timeout);
    assert_eq!(result, Err(VersionProbeError::Timeout(timeout)));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[cfg(windows)]
#[test]
fn windows_resolves_the_editor_executable_on_path() {
    let fixture = FakeGodotFixture::new("godot-windows-path");
    let env = GodotEnv::new().with_var("Path", fixture.path_str("bin"));
    fixture.write_file("bin/godot.cmd", b"");
    fixture.write_file("bin/godot.bat", b"");
    assert_eq!(find(&env), None);
    let fake = fixture.make_executable_placeholder("bin/godot.exe", "");
    assert_eq!(find(&env), Some(fake));
}

#[cfg(windows)]
#[test]
fn windows_prefers_a_nonempty_userprofile_and_falls_back_to_home() {
    let env = GodotEnv::new()
        .with_home("C:/home")
        .with_var("USERPROFILE", "C:/profile")
        .with_godot("~/editor.exe");
    assert_eq!(find(&env), Some(PathBuf::from("C:/profile/editor.exe")));
    let empty = env.with_var("USERPROFILE", "");
    assert_eq!(find(&empty), Some(PathBuf::from("C:/home/editor.exe")));
}

#[test]
fn find_expands_tilde_using_env_home_and_honors_override_precedence() {
    let fixture = FakeGodotFixture::new("godot-find-tilde");
    let env = GodotEnv::new()
        .with_home("/sandbox/home")
        .with_godot("~/engines/custom-godot")
        .with_path(fixture.path_str("bin"));
    assert_eq!(
        find(&env),
        Some(PathBuf::from("/sandbox/home/engines/custom-godot"))
    );

    let env_double_slash = GodotEnv::new()
        .with_home("/sandbox/home")
        .with_godot("~//engines/custom-godot");
    assert_eq!(
        find(&env_double_slash),
        Some(PathBuf::from("/sandbox/home/engines/custom-godot"))
    );

    let env_no_home = GodotEnv::new().with_godot("~/engines/custom-godot");
    assert_eq!(
        find(&env_no_home),
        Some(PathBuf::from("~/engines/custom-godot"))
    );

    // Empty PATH must not resolve anything from CWD.
    let empty_path = GodotEnv::new().with_path("");
    assert_eq!(find(&empty_path), None);
}

#[cfg(unix)]
#[test]
fn find_skips_non_executable_files_and_directories_on_path() {
    let fixture = FakeGodotFixture::new("godot-find-path");
    fs::create_dir_all(fixture.dir.join("dir1/godot")).expect("create dir named godot");
    fixture.write_file("dir2/godot", b"#!/bin/sh\n");
    let real_fake = fixture.fake_script("dir3/godot", "4.7.1.stable.official.abc", 0);

    let joined = std::env::join_paths([
        fixture.dir.join("dir1"),
        fixture.dir.join("dir2"),
        fixture.dir.join("dir3"),
    ])
    .expect("join PATH")
    .into_string()
    .expect("utf8 PATH");
    let env = GodotEnv::new().with_path(joined);
    assert_eq!(find(&env), Some(real_fake));
}

#[test]
fn linux_runtime_env_file_finds_sibling_manifest_and_returns_none_when_absent() {
    let fixture = FakeGodotFixture::new("godot-runtime-env");
    let wrapper = fixture.make_executable_placeholder("pkg/bin/godot", "#!/bin/sh\n");
    let env = GodotEnv::new().with_godot(wrapper.to_string_lossy().as_ref());

    // Absent manifest returns None.
    assert_eq!(linux_runtime_env_file(&env), None);

    // Directory at the manifest path is not a file -> None.
    let manifest_dir = fixture.dir.join("pkg/share/godot-runtime-env.json");
    fs::create_dir_all(&manifest_dir).expect("create dir at manifest path");
    assert_eq!(linux_runtime_env_file(&env), None);
    fs::remove_dir(&manifest_dir).expect("remove dir at manifest path");

    // Regular file beside bin/ wrapper is returned (canonicalized).
    let manifest = fixture.write_file("pkg/share/godot-runtime-env.json", b"{}\n");
    let expected = fs::canonicalize(&manifest).expect("canonicalize manifest");
    assert_eq!(linux_runtime_env_file(&env), Some(expected.clone()));

    // Symlink pointing at the wrapper resolves through canonicalize to the same manifest.
    #[cfg(unix)]
    {
        let link_dir = fixture.dir.join("links");
        fs::create_dir_all(&link_dir).expect("create links dir");
        let link = link_dir.join("godot");
        std::os::unix::fs::symlink(&wrapper, &link).expect("symlink wrapper");
        let via_link = GodotEnv::new().with_godot(link.to_string_lossy().as_ref());
        assert_eq!(linux_runtime_env_file(&via_link), Some(expected.clone()));
    }

    // Custom `which` hook works when PSIV_GODOT is unset.
    let via_which = linux_runtime_env_file_with(&GodotEnv::new(), |program, _| {
        assert_eq!(program, "godot");
        Some(wrapper.clone())
    });
    assert_eq!(via_which, Some(expected));

    // No Godot found -> None.
    assert_eq!(
        linux_runtime_env_file_with(&GodotEnv::new(), |_, _| None),
        None
    );
}

#[cfg(unix)]
#[test]
fn resolution_honors_env_override_path_fallback_empty_env_and_dot_zero() {
    let fixture = FakeGodotFixture::new("godot-resolve-ok");
    let named = fixture.fake_script("named/psiv-godot", "4.7.1.stable.official.a13da4feb", 0);
    let path_godot = fixture.fake_script("bin/godot", "4.6.1.stable.official.x", 0);
    let bin_dir = fixture.path_str("bin");

    // PSIV_GODOT wins over PATH.
    let env = GodotEnv::new()
        .with_godot(named.to_string_lossy().as_ref())
        .with_path(&bin_dir);
    let resolved = fixture.resolve(&env).expect("PSIV_GODOT wins");
    assert_eq!(resolved.path(), named.as_path());
    assert_eq!(resolved.version(), "4.7.1");
    assert_eq!(resolved.status(), "stable");

    // PATH fallback when PSIV_GODOT is unset.
    let good_path_godot = fixture.fake_script("bin2/godot", "4.7.1.stable.official.a13da4feb", 0);
    let bin2 = fixture.path_str("bin2");
    assert_eq!(
        fixture
            .resolve(&GodotEnv::new().with_path(&bin2))
            .expect("PATH fallback")
            .path(),
        good_path_godot.as_path()
    );

    // Empty PSIV_GODOT falls back to PATH.
    assert_eq!(
        fixture
            .resolve(&GodotEnv::new().with_godot("").with_path(&bin2))
            .expect("empty PSIV_GODOT falls back")
            .path(),
        good_path_godot.as_path()
    );

    // `require` agrees on both valid and invalid environments.
    psiv_native_verify::godot::require(&GodotEnv::new().with_path(&bin2), &fixture.version_file)
        .expect("require succeeds");
    psiv_native_verify::godot::require(
        &GodotEnv::new().with_godot(path_godot.to_string_lossy().as_ref()),
        &fixture.version_file,
    )
    .expect_err("require refuses wrong version");

    // A .0 pinned release matches Godot's patchless `4.7.stable...` output.
    fixture.set_pinned_version("4.7.0\n");
    let dot_zero = fixture.fake_script("bin3/godot", "4.7.stable.official.abc", 0);
    assert_eq!(
        fixture
            .resolve(&GodotEnv::new().with_path(fixture.path_str("bin3")))
            .expect("dot-zero resolves")
            .path(),
        dot_zero.as_path()
    );
}

#[cfg(unix)]
#[test]
fn negative_controls_preserve_diagnostics_for_real_fake_scripts() {
    let fixture = FakeGodotFixture::new("godot-resolve-neg");

    // Wrong versions are refused.
    for (index, output) in [
        "4.7.2.stable.official.x",
        "4.7.10.stable.official.x",
        "4.6.1.stable.official.x",
        "4.7.stable.official.x",
    ]
    .into_iter()
    .enumerate()
    {
        let named = fixture.fake_script(&format!("named/wrong-{index}"), output, 0);
        let version = output.split(".stable").next().expect("prefix");
        fixture.assert_refused(
            &GodotEnv::new().with_godot(named.to_string_lossy().as_ref()),
            &format!("is Godot {version}; PSIV needs 4.7.1"),
        );
    }

    // Non-stable builds are refused.
    for (index, (output, status)) in [
        ("4.7.1.rc1.official.x", "rc1"),
        ("4.7.1.beta2.custom_build.x", "beta2"),
        ("4.7.1.dev.custom_build", "dev"),
        ("4.7.1", "with no build status"),
    ]
    .into_iter()
    .enumerate()
    {
        let named = fixture.fake_script(&format!("named/status-{index}"), output, 0);
        fixture.assert_refused(
            &GodotEnv::new().with_godot(named.to_string_lossy().as_ref()),
            &format!("is Godot 4.7.1 {status}; PSIV needs the stable 4.7.1 release"),
        );
    }

    // PSIV_GODOT naming a missing file must NOT fall back to PATH.
    fixture.fake_script("bin/godot", "4.7.1.stable.official.x", 0);
    fixture.assert_refused(
        &GodotEnv::new()
            .with_godot(fixture.path_str("missing"))
            .with_path(fixture.path_str("bin")),
        "is not an executable file",
    );

    // Non-executable file and directory are refused.
    let non_exec = fixture.write_file("plain-file", b"not executable");
    fixture.assert_refused(
        &GodotEnv::new().with_godot(non_exec.to_string_lossy().as_ref()),
        "is not an executable file",
    );
    let as_dir = fixture.dir.join("some-dir");
    fs::create_dir(&as_dir).expect("create dir");
    fixture.assert_refused(
        &GodotEnv::new().with_godot(as_dir.to_string_lossy().as_ref()),
        "is not an executable file",
    );

    // No Godot anywhere.
    fixture.assert_refused(
        &GodotEnv::new().with_path(fixture.path_str("empty")),
        "no Godot: set PSIV_GODOT",
    );

    // Failing `--version` exit status.
    let failing = fixture.fake_script("named/fail", "4.7.1.stable.official.x", 1);
    fixture.assert_refused(
        &GodotEnv::new().with_godot(failing.to_string_lossy().as_ref()),
        "reported no version (exit 1)",
    );

    // Output that is not a version.
    let noisy = fixture.fake_script("named/noise", "Godot Engine", 0);
    fixture.assert_refused(
        &GodotEnv::new().with_godot(noisy.to_string_lossy().as_ref()),
        "reported no version",
    );

    // Malformed version file fails even when PATH is empty.
    for bad in ["", "4.7.x", "4.7.1\n4.7.2", "v4.7.1"] {
        fixture.set_pinned_version(bad);
        fixture.assert_refused(&GodotEnv::new().with_path(""), "must hold one version");
    }
}

#[test]
fn probe_hooks_cover_timeout_spawn_error_signal_exit_and_which_injection() {
    let fixture = FakeGodotFixture::new("godot-probe-hooks");
    let fake = fixture.make_executable_placeholder("bin/godot", "#!/bin/sh\n");

    let timeout_err = check_with_probe(Some(&fake), &fixture.version_file, |_| {
        Err(VersionProbeError::Timeout(Duration::from_secs(30)))
    })
    .expect_err("timeout must fail");
    assert!(
        timeout_err.message().contains("cannot run")
            && timeout_err.message().contains("timed out after 30s"),
        "unexpected timeout error: {timeout_err}"
    );

    let spawn_err = check_with_probe(Some(&fake), &fixture.version_file, |_| {
        Err(VersionProbeError::Spawn("exec format error".to_owned()))
    })
    .expect_err("spawn error must fail");
    assert!(
        spawn_err.message().contains("cannot run")
            && spawn_err.message().contains("exec format error"),
        "unexpected spawn error: {spawn_err}"
    );

    let signal_err = check_with_probe(
        Some(&fake),
        &fixture.version_file,
        probe_returning("4.7.1.stable.official.x\n", Some(-9)),
    )
    .expect_err("signal termination must fail");
    assert!(
        signal_err
            .message()
            .contains("reported no version (exit -9)"),
        "unexpected signal error: {signal_err}"
    );

    let found_via_hook = find_with(&GodotEnv::new(), |program, _| {
        assert_eq!(program, "godot");
        Some(fake.clone())
    });
    assert_eq!(found_via_hook, Some(fake.clone()));

    let resolved = resolve_with(
        &GodotEnv::new(),
        &fixture.version_file,
        |_, _| Some(fake.clone()),
        probe_returning("4.7.1.stable.official.hook\n", Some(0)),
    )
    .expect("resolve_with succeeds");
    assert_eq!(resolved.path(), fake.as_path());
    assert_eq!(resolved.version(), "4.7.1");
}
