//! Cargo release builds for the Bevy host and its pack builder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{CmdSpec, PlatformId, ReleaseError, Runner, set_executable, system_run};

use super::{BEVY_BINARY, BUILDER_PACKAGE, BevyPlatform};

/// Result of a full `bevy-build`, including Linux split debug symbols.
#[derive(Debug, Clone)]
pub struct BevyBuildOutcome {
    pub binaries: Vec<PathBuf>,
    pub symbols: Vec<PathBuf>,
}

/// Cargo target directory for one workspace, honoring `CARGO_TARGET_DIR`.
pub fn workspace_target_directory(env: &BTreeMap<String, String>, workspace_dir: &Path) -> PathBuf {
    env.get("CARGO_TARGET_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(|| workspace_dir.join("target"), PathBuf::from)
}

fn output_names(platform: &BevyPlatform) -> (&'static str, &'static str) {
    match platform.id {
        PlatformId::Windows => ("psiv-bevy.exe", "psiv-pack.exe"),
        PlatformId::Linux | PlatformId::MacOs => ("psiv-bevy", "psiv-pack"),
    }
}

fn add_target_rustflags(env: &mut BTreeMap<String, String>, platform: &BevyPlatform, target: &str) {
    if platform.rustflags.is_empty() {
        return;
    }
    let var = format!(
        "CARGO_TARGET_{}_RUSTFLAGS",
        target.to_ascii_uppercase().replace('-', "_")
    );
    let extra = platform.rustflags.join(" ");
    let updated = match env.get(&var).map(|s| s.trim()) {
        Some(existing) if !existing.is_empty() => format!("{existing} {extra}"),
        _ => extra,
    };
    env.insert(var, updated);
}

/// Split Linux symbols and enforce the glibc ceiling on the built binaries.
pub fn finalize_linux(
    binaries: &[PathBuf],
    out: &Path,
    runner: Runner<'_>,
) -> Result<Vec<PathBuf>, ReleaseError> {
    let (debug_paths, manifest) =
        crate::build::preserve_linux_symbols(binaries, Some(out), &mut *runner)?;
    crate::build::check_glibc(binaries, &mut *runner)?;
    let mut symbols = debug_paths;
    symbols.push(manifest);
    Ok(symbols)
}

/// Build `psiv-bevy` and `psiv-pack` for `platform` into `out`.
pub fn build(platform: &BevyPlatform, out: &Path) -> Result<BevyBuildOutcome, ReleaseError> {
    let root = psiv_testkit::repo_root();
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let binaries = build_with(platform, out, &root, &env, &mut system_run)?;
    let symbols = if platform.id == PlatformId::Linux {
        let mut runner = system_run;
        finalize_linux(&binaries, out, &mut runner)?
    } else {
        Vec::new()
    };
    Ok(BevyBuildOutcome { binaries, symbols })
}

/// Build both binaries for `platform` and place them in `out`, without Linux
/// symbol splitting or glibc checks.
pub fn build_with(
    platform: &BevyPlatform,
    out: &Path,
    root: &Path,
    base_env: &BTreeMap<String, String>,
    runner: Runner<'_>,
) -> Result<Vec<PathBuf>, ReleaseError> {
    fs::create_dir_all(out)?;
    let bevy_dir = root.join("bevy");
    let rust_dir = root.join("rust");
    let bevy_target = workspace_target_directory(base_env, &bevy_dir);
    let rust_target = workspace_target_directory(base_env, &rust_dir);

    for target in platform.targets {
        let mut env = base_env.clone();
        add_target_rustflags(&mut env, platform, target);

        let mut bevy_args = vec![
            "build".to_owned(),
            "--release".to_owned(),
            "--locked".to_owned(),
            "--manifest-path".to_owned(),
            bevy_dir.join("Cargo.toml").to_string_lossy().into_owned(),
            "--target".to_owned(),
            (*target).to_owned(),
            "--bin".to_owned(),
            BEVY_BINARY.to_owned(),
        ];
        let mut rust_args = vec![
            "build".to_owned(),
            "--release".to_owned(),
            "--locked".to_owned(),
            "--manifest-path".to_owned(),
            rust_dir.join("Cargo.toml").to_string_lossy().into_owned(),
            "--target".to_owned(),
            (*target).to_owned(),
            "-p".to_owned(),
            BUILDER_PACKAGE.to_owned(),
        ];
        if platform.id == PlatformId::Linux {
            let debug = "profile.release.debug=\"line-tables-only\"".to_owned();
            bevy_args.push("--config".to_owned());
            bevy_args.push(debug.clone());
            rust_args.push("--config".to_owned());
            rust_args.push(debug);
        }
        runner(&CmdSpec::new("cargo", bevy_args).with_env(env.clone()))?;
        runner(&CmdSpec::new("cargo", rust_args).with_env(env))?;
    }

    let (bevy_out, pack_out) = output_names(platform);
    let mut made = Vec::with_capacity(2);
    for (cargo_name, dest_name, target_dir) in [
        (platform.cargo_bevy, bevy_out, &bevy_target),
        (platform.cargo_builder, pack_out, &rust_target),
    ] {
        let parts: Vec<PathBuf> = platform
            .targets
            .iter()
            .map(|target| target_dir.join(target).join("release").join(cargo_name))
            .collect();
        let dest = out.join(dest_name);
        if parts.len() == 1 {
            fs::copy(&parts[0], &dest)?;
        } else {
            let mut lipo_args = vec![
                "-create".to_owned(),
                "-output".to_owned(),
                dest.to_string_lossy().into_owned(),
            ];
            for part in parts {
                lipo_args.push(part.to_string_lossy().into_owned());
            }
            runner(&CmdSpec::new("lipo", lipo_args))?;
        }
        set_executable(&dest, true)?;
        made.push(dest);
    }
    Ok(made)
}
