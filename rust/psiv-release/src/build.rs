//! Cargo builds, Linux glibc ceiling check, and Godot release export.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{
    BUILDER_PACKAGE, CmdSpec, EXTENSION_PACKAGE, GLIBC_MAX, PLATFORMS, Platform, PlatformId,
    RECORDS_MARK, ReleaseError, Runner, godot, godot_records_script, json_pretty_line, sha256_file,
    symbols::{self, EXPORT_METADATA_FILE, FAILURE_REPORT_FILE, SidecarEntry},
    system_run,
};

fn target_directory(env: &BTreeMap<String, String>, root: &Path) -> PathBuf {
    env.get("CARGO_TARGET_DIR")
        .filter(|s| !s.is_empty())
        .map_or_else(|| root.join("rust/target"), PathBuf::from)
}

/// Build the extension and builder for `platform` into `out`.
pub fn build(platform: &Platform, out: &Path) -> Result<Vec<PathBuf>, ReleaseError> {
    let root = psiv_testkit::repo_root();
    let env: BTreeMap<String, String> = std::env::vars().collect();
    build_with(platform, out, &root, &env, &mut system_run)
}

pub fn build_with(
    platform: &Platform,
    out: &Path,
    root: &Path,
    base_env: &BTreeMap<String, String>,
    runner: Runner<'_>,
) -> Result<Vec<PathBuf>, ReleaseError> {
    fs::create_dir_all(out)?;
    let manifest = root.join("rust/Cargo.toml");
    let target_dir = target_directory(base_env, root);

    for target in platform.targets {
        let mut env = base_env.clone();
        if !platform.rustflags.is_empty() {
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
        let mut args = vec![
            "build".to_owned(),
            "--release".to_owned(),
            "--locked".to_owned(),
            "--manifest-path".to_owned(),
            manifest.to_string_lossy().into_owned(),
            "--target".to_owned(),
            (*target).to_owned(),
            "-p".to_owned(),
            EXTENSION_PACKAGE.to_owned(),
            "-p".to_owned(),
            BUILDER_PACKAGE.to_owned(),
        ];
        if platform.id == PlatformId::Linux {
            args.push("--config".to_owned());
            args.push("profile.release.debug=\"line-tables-only\"".to_owned());
        }
        let spec = CmdSpec::new("cargo", args).with_env(env);
        runner(&spec)?;
    }

    let mut made = Vec::with_capacity(2);
    for name in [platform.library, platform.builder] {
        let parts: Vec<PathBuf> = platform
            .targets
            .iter()
            .map(|target| target_dir.join(target).join("release").join(name))
            .collect();
        let dest = out.join(name);
        if parts.len() == 1 {
            fs::copy(&parts[0], &dest)?;
        } else {
            let mut lipo_args = vec![
                "-create".to_owned(),
                "-output".to_owned(),
                dest.to_string_lossy().into_owned(),
            ];
            for p in parts {
                lipo_args.push(p.to_string_lossy().into_owned());
            }
            runner(&CmdSpec::new("lipo", lipo_args))?;
        }
        made.push(dest);
    }
    Ok(made)
}

fn parse_glibc_versions(stdout: &str) -> Vec<Vec<u32>> {
    let mut versions = Vec::new();
    let mut rest = stdout;
    while let Some(idx) = rest.find("Name: GLIBC_") {
        let after = &rest[idx + "Name: GLIBC_".len()..];
        let token: String = after
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let parts: Vec<u32> = token
            .split('.')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<u32>().ok())
            .collect();
        if !parts.is_empty() {
            versions.push(parts);
        }
        rest = after;
    }
    versions
}

fn format_version(parts: &[u32]) -> String {
    parts
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

/// Reject Linux binaries requiring a newer glibc than SteamOS's 2.41.
pub fn check_glibc(paths: &[PathBuf], runner: Runner<'_>) -> Result<(), ReleaseError> {
    let max_vec = [GLIBC_MAX.0, GLIBC_MAX.1];
    for path in paths {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let res = runner(&CmdSpec::new(
            "readelf",
            ["--version-info", "--wide", path.to_string_lossy().as_ref()],
        ))?;
        let versions = parse_glibc_versions(&res.stdout);
        if versions.is_empty() || res.stdout.contains("Name: GLIBC_PRIVATE") {
            return Err(ReleaseError(format!(
                "{name}: missing public glibc version requirements"
            )));
        }
        let newest = versions.into_iter().max().expect("checked non-empty");
        if newest.as_slice() > &max_vec[..] {
            return Err(ReleaseError(format!(
                "{name} requires GLIBC_{}; SteamOS permits at most GLIBC_2.41",
                format_version(&newest)
            )));
        }
        eprintln!(
            "release: {name} requires at most GLIBC_{}",
            format_version(&newest)
        );
    }
    Ok(())
}

/// Split Linux `.debug` sidecars beside `paths` and verify ELF build-ids.
pub fn preserve_linux_symbols(
    paths: &[PathBuf],
    out: Option<&Path>,
    runner: Runner<'_>,
) -> Result<(Vec<PathBuf>, PathBuf), ReleaseError> {
    Ok(symbols::split_linux_symbols(paths, out, runner)?)
}

#[derive(Serialize)]
struct TemplateFileMeta {
    file: String,
    sha256: String,
}

#[derive(Serialize)]
struct TemplatesMeta {
    directory: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, TemplateFileMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha512: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version_txt: Option<String>,
}

#[derive(Serialize)]
struct ExportPlatformMeta {
    export: String,
    export_sha256: String,
    library: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    library_build_id: Option<String>,
    library_sha256: String,
}

#[derive(Serialize)]
struct ExportMetadata {
    editor: Option<godot::PinnedDownloadMeta>,
    exports: BTreeMap<String, ExportPlatformMeta>,
    godot_reported_version: Option<serde_json::Value>,
    godot_version: String,
    symbols: Vec<SidecarEntry>,
    templates: TemplatesMeta,
}

#[derive(Serialize)]
struct ExportFailureReport {
    godot: godot::PinnedGodotInfo,
    libraries: String,
    out: String,
    reason: String,
    stage: &'static str,
    symbols: Vec<SidecarEntry>,
}

fn template_version_dir(
    pinned_version: &str,
    reported: Option<&serde_json::Value>,
    xdg_data_home: Option<&Path>,
) -> PathBuf {
    let mut candidates = Vec::new();
    if let Some(obj) = reported.and_then(serde_json::Value::as_object)
        && let (Some(maj), Some(min), Some(pat), Some(status)) = (
            obj.get("major").and_then(serde_json::Value::as_u64),
            obj.get("minor").and_then(serde_json::Value::as_u64),
            obj.get("patch").and_then(serde_json::Value::as_u64),
            obj.get("status").and_then(serde_json::Value::as_str),
        )
    {
        candidates.push(format!("{maj}.{min}.{pat}.{status}"));
        if pat == 0 {
            candidates.push(format!("{maj}.{min}.{status}"));
        }
    }
    candidates.push(format!("{pinned_version}.stable"));
    for candidate in &candidates {
        let dir = godot::templates_directory_with(candidate, xdg_data_home);
        if dir.is_dir() {
            return dir;
        }
    }
    godot::templates_directory_with(&candidates[0], xdg_data_home)
}

pub fn write_export_metadata(
    libraries: &Path,
    out: &Path,
    records_text: &str,
    xdg_data_home: Option<&Path>,
    runner: Runner<'_>,
) -> Result<PathBuf, ReleaseError> {
    let pinned = godot::pinned_info_from_repo()?;
    let records: Option<serde_json::Value> = serde_json::from_str(records_text).ok();
    let reported = records.as_ref().and_then(|r| r.get("version")).cloned();
    let tpl_dir = template_version_dir(&pinned.version, reported.as_ref(), xdg_data_home);
    let version_file = tpl_dir.join("version.txt");
    let version_txt = if version_file.is_file() {
        Some(fs::read_to_string(&version_file)?.trim().to_owned())
    } else {
        None
    };
    let mut template_files = BTreeMap::new();
    for platform in PLATFORMS {
        let tpl = tpl_dir.join(platform.template);
        if tpl.is_file() {
            template_files.insert(
                platform.name.to_owned(),
                TemplateFileMeta {
                    file: platform.template.to_owned(),
                    sha256: sha256_file(&tpl)?,
                },
            );
        }
    }
    let templates_meta = TemplatesMeta {
        directory: tpl_dir.to_string_lossy().into_owned(),
        file: pinned.templates.as_ref().map(|t| t.file.clone()),
        files: template_files,
        sha512: pinned.templates.as_ref().map(|t| t.sha512.clone()),
        url: pinned.templates.as_ref().map(|t| t.url.clone()),
        version_txt,
    };

    let mut exports_meta = BTreeMap::new();
    for platform in PLATFORMS {
        let target = out.join(platform.name).join(platform.export);
        let lib_path = if platform.id == PlatformId::MacOs {
            libraries.join(platform.library)
        } else {
            out.join(platform.name).join(platform.library)
        };
        let build_id = if platform.id == PlatformId::Linux {
            symbols::try_read_build_id(&lib_path, runner)
        } else {
            None
        };
        exports_meta.insert(
            platform.name.to_owned(),
            ExportPlatformMeta {
                export: platform.export.to_owned(),
                export_sha256: sha256_file(&target)?,
                library: platform.library.to_owned(),
                library_build_id: build_id,
                library_sha256: sha256_file(&lib_path)?,
            },
        );
    }

    let copied_symbols = symbols::copy_sidecar_symbols(libraries, &out.join("symbols"))?;
    let meta = ExportMetadata {
        godot_version: pinned.version,
        godot_reported_version: reported,
        editor: pinned.editor,
        templates: templates_meta,
        exports: exports_meta,
        symbols: copied_symbols,
    };
    let path = out.join(EXPORT_METADATA_FILE);
    fs::write(&path, json_pretty_line(&meta)?)?;
    Ok(path)
}

pub type RequireGodotFn<'a> = &'a mut dyn FnMut() -> Result<(), ReleaseError>;
pub type CreateRunRootFn<'a> =
    &'a mut dyn FnMut(&Path, &str, &Path) -> Result<godot::RunRoot, ReleaseError>;
pub type RemoveRunRootFn<'a> = &'a mut dyn FnMut(&Path) -> Result<(), ReleaseError>;
pub type GodotCommandFn<'a> =
    &'a mut dyn FnMut(&godot::RunRoot, &[&str]) -> Result<CmdSpec, ReleaseError>;

/// Context passed into [`export_with`] so tests can inject a mock Godot runner/run-root.
pub struct ExportEnv<'a> {
    pub require: RequireGodotFn<'a>,
    pub create_run_root: CreateRunRootFn<'a>,
    pub remove_run_root: RemoveRunRootFn<'a>,
    pub make_cmd: GodotCommandFn<'a>,
    pub runner: Runner<'a>,
    pub cwd: Option<&'a Path>,
    pub xdg_data_home: Option<&'a Path>,
}

/// Export every platform from one release run root into `out`.
pub fn export(
    libraries: &Path,
    out: &Path,
    failure_dir: Option<&Path>,
    keep_on_failure: bool,
) -> Result<BTreeMap<String, PathBuf>, ReleaseError> {
    let source = psiv_testkit::repo_root();
    let mut req = || godot::require().map_err(Into::into);
    let mut create = |root: &Path, profile: &str, lib: &Path| {
        godot::create_run_root(root, profile, lib, &source).map_err(Into::into)
    };
    let mut remove = |root: &Path| godot::remove_run_root(root).map_err(Into::into);
    let mut cmd =
        |rr: &godot::RunRoot, args: &[&str]| godot::godot_command(rr, args).map_err(Into::into);
    let mut runner = system_run;
    let mut env = ExportEnv {
        require: &mut req,
        create_run_root: &mut create,
        remove_run_root: &mut remove,
        make_cmd: &mut cmd,
        runner: &mut runner,
        cwd: None,
        xdg_data_home: None,
    };
    export_with(libraries, out, failure_dir, keep_on_failure, &mut env)
}

pub fn export_with(
    libraries: &Path,
    out: &Path,
    failure_dir: Option<&Path>,
    keep_on_failure: bool,
    env: &mut ExportEnv<'_>,
) -> Result<BTreeMap<String, PathBuf>, ReleaseError> {
    (env.require)()?;
    let abs_out = if out.is_absolute() {
        out.to_path_buf()
    } else if let Some(cwd) = env.cwd {
        cwd.join(out)
    } else {
        std::env::current_dir()?.join(out)
    };
    let missing: Vec<&str> = PLATFORMS
        .iter()
        .map(|p| p.library)
        .filter(|lib| !libraries.join(lib).is_file())
        .collect();
    if !missing.is_empty() {
        return Err(ReleaseError(format!(
            "{} lacks {}; run `build` for each platform",
            libraries.display(),
            missing.join(", ")
        )));
    }
    if keep_on_failure {
        symbols::validate_failure_dir(failure_dir)?;
    }

    let scratch_guard = psiv_testkit::scratch_dir("psiv-export");
    let scratch = scratch_guard.path().to_path_buf();
    let linux = crate::LINUX;
    let mut made_root: Option<PathBuf> = None;

    let run_result: Result<(BTreeMap<String, PathBuf>, String), ReleaseError> = (|| {
        let made = (env.create_run_root)(
            &scratch.join("run"),
            "release",
            &libraries.join(linux.library),
        )?;
        made_root = Some(made.root.clone());
        let lib_dir = made
            .library
            .parent()
            .ok_or_else(|| ReleaseError("invalid run-root library path".to_owned()))?;
        for platform in PLATFORMS {
            if platform.id != PlatformId::Linux {
                fs::copy(
                    libraries.join(platform.library),
                    lib_dir.join(platform.library),
                )?;
            }
        }
        let debug_lib = godot::library_path(&made.root, "debug")?;
        if let Some(parent) = debug_lib.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&made.library, &debug_lib)?;

        let mut exports = BTreeMap::new();
        for platform in PLATFORMS {
            let plat_dir = abs_out.join(platform.name);
            let target = plat_dir.join(platform.export);
            fs::create_dir_all(&plat_dir)?;
            let target_str = target.to_string_lossy().into_owned();
            let spec = (env.make_cmd)(
                &made,
                &[
                    "--headless",
                    "--export-release",
                    platform.preset,
                    &target_str,
                ],
            )?;
            (env.runner)(&spec)?;
            if !target.is_file() {
                return Err(ReleaseError(format!(
                    "the {} export wrote no {}",
                    platform.preset,
                    target.display()
                )));
            }
            if platform.id != PlatformId::MacOs {
                let lib_dest = plat_dir.join(platform.library);
                if !lib_dest.is_file() {
                    return Err(ReleaseError(format!(
                        "the {} export wrote no {}",
                        platform.preset,
                        lib_dest.display()
                    )));
                }
            }
            exports.insert(platform.name.to_owned(), plat_dir);
        }

        let script = godot_records_script();
        let script_str = script.to_string_lossy().into_owned();
        let spec = (env.make_cmd)(&made, &["--headless", "--script", &script_str])?;
        let records = (env.runner)(&spec)?;
        Ok((exports, records.stdout))
    })();

    if let Some(rr) = made_root {
        let _ = (env.remove_run_root)(&rr);
    }

    match run_result {
        Err(error) => {
            if keep_on_failure {
                let report = ExportFailureReport {
                    stage: "export",
                    reason: error.0.clone(),
                    libraries: libraries.to_string_lossy().into_owned(),
                    out: abs_out.to_string_lossy().into_owned(),
                    godot: godot::pinned_info_from_repo()?,
                    symbols: symbols::copy_sidecar_symbols(libraries, &scratch.join("symbols"))?,
                };
                fs::write(
                    scratch.join(FAILURE_REPORT_FILE),
                    json_pretty_line(&report)?,
                )?;
                let kept_src = scratch_guard.keep();
                let kept = symbols::move_failure_dir(&kept_src, failure_dir)
                    .map_err(|e| ReleaseError(format!("{error}\n{e}")))?;
                return Err(ReleaseError(format!(
                    "{error}\nretained failure directory: {}",
                    kept.display()
                )));
            }
            Err(error)
        }
        Ok((exports, records_stdout)) => {
            let lines: Vec<&str> = records_stdout
                .lines()
                .filter_map(|line| line.strip_prefix(RECORDS_MARK))
                .collect();
            if lines.len() != 1 {
                return Err(ReleaseError("Godot printed no license records".to_owned()));
            }
            let records_text = format!("{}\n", lines[0]);
            fs::write(abs_out.join("godot.json"), &records_text)?;
            write_export_metadata(
                libraries,
                &abs_out,
                &records_text,
                env.xdg_data_home,
                env.runner,
            )?;
            Ok(exports)
        }
    }
}
