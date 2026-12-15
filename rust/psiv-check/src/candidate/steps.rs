//! Step order, target paths and explicit tool overrides.

use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

use super::{BUILD_LOCK_CLASS, DEFAULT_TARGET_DIR, OWN_LOCK_CLASS, ROUTE, StepSpec};

fn target_base(target_dir: Option<&Path>) -> &Path {
    target_dir
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new(DEFAULT_TARGET_DIR))
}

/// Cargo can reuse intermediates, but every run owns its final programs even
/// when two worktrees build into the same CARGO_TARGET_DIR.
pub(super) fn product_dir(out: &Path, target_dir: Option<&Path>) -> PathBuf {
    target_base(target_dir)
        .join("psiv-candidate")
        .join(out.file_name().unwrap_or_default())
}

pub(super) fn release_binary(target_dir: Option<&Path>, name: &str) -> PathBuf {
    let base = target_base(target_dir);
    base.join("release")
        .join(format!("{name}{}", env::consts::EXE_SUFFIX))
}

/// Resolve the `psiv-campaign` release executable path for `target_dir`
/// (defaulting to `rust/target`).
pub fn campaign_binary(target_dir: Option<&Path>) -> PathBuf {
    release_binary(target_dir, "psiv-campaign")
}

/// Resolve the `psiv-native-verify` release executable path for `target_dir`
/// (defaulting to `rust/target`).
pub fn native_verify_binary(target_dir: Option<&Path>) -> PathBuf {
    release_binary(target_dir, "psiv-native-verify")
}

/// Resolve the `psiv-gate` release executable path for `target_dir`
/// (defaulting to `rust/target`).
pub fn gate_binary(target_dir: Option<&Path>) -> PathBuf {
    release_binary(target_dir, "psiv-gate")
}

/// Build the six candidate verification steps in execution order.
pub fn steps(
    out: &Path,
    target_dir: Option<&Path>,
    current_exe: &Path,
    gate_override: Option<&Path>,
    native_verify_override: Option<&Path>,
) -> Vec<StepSpec> {
    let route = out.join("route");
    let target = product_dir(out, target_dir);
    let campaign = campaign_binary(Some(&target));
    let native_verify = native_verify_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| native_verify_binary(Some(&target)));
    let gate = gate_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| gate_binary(Some(&target)));

    let mut build_args: Vec<OsString> = [
        "build",
        "--release",
        "--locked",
        "--manifest-path",
        "rust/Cargo.toml",
        "-p",
        "psiv-campaign",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if native_verify_override.is_none() {
        build_args.push(OsString::from("-p"));
        build_args.push(OsString::from("psiv-native-verify"));
    }
    if gate_override.is_none() {
        build_args.push(OsString::from("-p"));
        build_args.push(OsString::from("psiv-gate"));
    }

    build_args.push(OsString::from("--target-dir"));
    build_args.push(target.as_os_str().to_owned());
    build_args.push(OsString::from(psiv_gate::cargo_artifacts::REPORT_FLAG));

    let mut flash_args = vec![OsString::from("flash-attack")];
    if let Some(override_path) = gate_override {
        flash_args.push(OsString::from("--gate-bin"));
        flash_args.push(override_path.as_os_str().to_owned());
    }
    let mut build_env = vec![
        (OsString::from("CARGO_BUILD_JOBS"), OsString::from("2")),
        (
            OsString::from("CARGO_BUILD_BUILD_DIR"),
            target_base(target_dir).as_os_str().to_owned(),
        ),
    ];
    let mut build_unset = Vec::new();
    match target_dir {
        Some(dir) if !dir.as_os_str().is_empty() => {
            build_env.push((
                OsString::from("CARGO_TARGET_DIR"),
                dir.as_os_str().to_owned(),
            ));
        }
        _ => {
            build_unset.push(OsString::from("CARGO_TARGET_DIR"));
        }
    }

    vec![
        StepSpec {
            name: "build",
            program: PathBuf::from("cargo"),
            args: build_args,
            env: build_env,
            unset_env: build_unset,
            lock_class: Some(BUILD_LOCK_CLASS),
        },
        StepSpec {
            name: "route",
            program: campaign.clone(),
            args: vec![
                OsString::from("run"),
                OsString::from(ROUTE),
                OsString::from("--save-dir"),
                route.as_os_str().to_owned(),
                OsString::from("--tape"),
                route.join("run.tape").into_os_string(),
                OsString::from("--report"),
                route.join("report.json").into_os_string(),
            ],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: None,
        },
        StepSpec {
            name: "resume",
            program: campaign,
            args: vec![
                OsString::from("resume-check"),
                OsString::from("--run"),
                route.into_os_string(),
                OsString::from("--out"),
                out.join("resume").into_os_string(),
            ],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: None,
        },
        StepSpec {
            name: "issue-refs",
            program: current_exe.to_path_buf(),
            args: vec![
                OsString::from("issues"),
                OsString::from("--cache"),
                out.join("issue-states.json").into_os_string(),
            ],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: None,
        },
        StepSpec {
            name: "flash-attack",
            program: native_verify,
            args: flash_args,
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: Some(OWN_LOCK_CLASS),
        },
        StepSpec {
            name: "gate",
            program: gate,
            args: vec![OsString::from("gate"), OsString::from("--wait")],
            env: Vec::new(),
            unset_env: Vec::new(),
            lock_class: Some(OWN_LOCK_CLASS),
        },
    ]
}
