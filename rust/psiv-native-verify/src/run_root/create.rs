//! Run-root creation, input/alias validation, rollback and atomic record writes.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde_json::json;

use super::cleanup::remove_run_root;
use super::git_files::repo_godot_files;
use super::prepare::prepare;
use super::snapshot::{copy_regular_file, sha256_file, snapshot_file, snapshot_tree};
use super::{
    CreateHooks, PackCopy, RUN_ROOT_PACK, RUN_ROOT_RECORD, RunRoot, RunRootError, RunRootOptions,
    RunRootRecord, library_path, path_to_utf8,
};

static RECORD_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct PackPlan {
    source: PathBuf,
    target: PathBuf,
    is_symlink: bool,
}

/// Create a fresh run root at `root` (which must not exist yet).
pub fn create_run_root(root: &Path, options: &RunRootOptions) -> Result<RunRoot, RunRootError> {
    create_run_root_with_hooks(root, options, &mut CreateHooks::default())
}

/// Create a fresh run root with optional injection hooks for tests.
pub fn create_run_root_with_hooks(
    root: &Path,
    options: &RunRootOptions,
    hooks: &mut CreateHooks<'_>,
) -> Result<RunRoot, RunRootError> {
    create(root, options, hooks, false)
}

/// The editor CLI may replace a kept root, but only after all inputs and
/// destination boundaries have passed the same checks as a fresh launch.
pub(crate) fn create_for_launch(
    root: &Path,
    options: &RunRootOptions,
    replace: bool,
) -> Result<RunRoot, RunRootError> {
    create(root, options, &mut CreateHooks::default(), replace)
}

fn create(
    root: &Path,
    options: &RunRootOptions,
    hooks: &mut CreateHooks<'_>,
    replace: bool,
) -> Result<RunRoot, RunRootError> {
    let started = Instant::now();
    if options.projects < 1 {
        return Err(RunRootError(format!(
            "a run root needs at least one project, not {}",
            options.projects
        )));
    }
    let raw_library = options
        .library
        .clone()
        .unwrap_or_else(|| library_path(&options.source, options.profile));
    let built = fs::canonicalize(&raw_library).map_err(|error| {
        RunRootError(format!(
            "no built extension at {}: {error}; build it first",
            raw_library.display()
        ))
    })?;
    let built_meta = fs::metadata(&built).map_err(|error| {
        RunRootError(format!(
            "no built extension at {}: {error}; build it first",
            raw_library.display()
        ))
    })?;
    if !built_meta.is_file() {
        return Err(RunRootError(format!(
            "no built extension at {}: not a regular file; build it first",
            raw_library.display()
        )));
    }

    let pack_plan = validate_pack_input(&options.source, options.pack.as_deref())?;
    let files = repo_godot_files(&options.source)?;
    if !files.iter().any(|name| name == "godot/project.godot") {
        return Err(RunRootError(format!(
            "{} holds no project.godot",
            options.source.join("godot").display()
        )));
    }

    let (abs_root, physical_root, remove_existing) = validate_root(
        root,
        &options.source,
        &built,
        pack_plan.as_ref().map(|plan| plan.target.as_path()),
        replace,
    )?;
    let _ = path_to_utf8(&abs_root)?;
    if remove_existing {
        if crate::certification::orchestrate::stopped_signal().is_some() {
            return Err(RunRootError("run root replacement interrupted".into()));
        }
        remove_run_root(&abs_root, false)?;
    }

    if let Some(parent) = abs_root.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            RunRootError(format!(
                "cannot create the run root {}: {error}",
                abs_root.display()
            ))
        })?;
    }
    fs::create_dir(&abs_root).map_err(|error| {
        RunRootError(format!(
            "cannot create the run root {}: {error}",
            abs_root.display()
        ))
    })?;
    let created_canon = fs::canonicalize(&abs_root).map_err(|error| {
        let _ = fs::remove_dir(&abs_root);
        RunRootError(format!(
            "cannot resolve the run root {}: {error}",
            abs_root.display()
        ))
    })?;
    if created_canon != physical_root {
        let _ = fs::remove_dir(&abs_root);
        return Err(RunRootError(format!(
            "run root {} resolved unexpectedly to {}",
            abs_root.display(),
            created_canon.display()
        )));
    }

    if let Err(error) = write_incomplete_record(&abs_root) {
        let _ = fs::remove_dir(&abs_root);
        return Err(error);
    }

    let built_result = populate_run_root(
        &abs_root,
        options,
        &built,
        pack_plan.as_ref(),
        &files,
        started,
        hooks,
    );
    if built_result.is_err() {
        let _ = remove_run_root(&abs_root, false);
    }
    built_result
}

fn validate_pack_input(
    source: &Path,
    named_pack: Option<&Path>,
) -> Result<Option<PackPlan>, RunRootError> {
    let pack_source = named_pack
        .map(Path::to_path_buf)
        .unwrap_or_else(|| source.join(RUN_ROOT_PACK));
    let sym_meta = match fs::symlink_metadata(&pack_source) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if let Some(named) = named_pack {
                return Err(RunRootError(format!(
                    "no runtime pack at {}",
                    named.display()
                )));
            }
            return Ok(None);
        }
        Err(error) => {
            return Err(RunRootError(format!(
                "cannot inspect runtime pack {}: {error}",
                pack_source.display()
            )));
        }
    };
    let is_symlink = sym_meta.file_type().is_symlink();
    let target = match fs::canonicalize(&pack_source) {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound && named_pack.is_none() => {
            // A dangling default `runtime-pack` link behaves like a missing default pack.
            return Ok(None);
        }
        Err(error) => {
            if let Some(named) = named_pack {
                return Err(RunRootError(format!(
                    "no runtime pack at {}: {error}",
                    named.display()
                )));
            }
            return Err(RunRootError(format!(
                "cannot resolve runtime pack {}: {error}",
                pack_source.display()
            )));
        }
    };
    let target_meta = fs::metadata(&target).map_err(|error| {
        RunRootError(format!(
            "cannot inspect runtime pack {}: {error}",
            target.display()
        ))
    })?;
    if !target_meta.is_dir() {
        return Err(RunRootError(format!(
            "runtime pack {} is not a directory",
            pack_source.display()
        )));
    }
    Ok(Some(PackPlan {
        source: pack_source,
        target,
        is_symlink,
    }))
}

fn validate_root(
    root: &Path,
    source: &Path,
    built: &Path,
    pack_target: Option<&Path>,
    replace: bool,
) -> Result<(PathBuf, PathBuf, bool), RunRootError> {
    if root.as_os_str().is_empty() {
        return Err(RunRootError("run root path must not be empty".to_owned()));
    }
    let abs_root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| RunRootError(format!("cannot read working directory: {error}")))?
            .join(root)
    };
    if !matches!(
        abs_root.components().next_back(),
        Some(Component::Normal(_))
    ) {
        return Err(RunRootError(format!(
            "run root {} must end in a normal directory name",
            abs_root.display()
        )));
    }
    if abs_root
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(RunRootError(format!(
            "run root {} must not contain parent-directory traversal",
            abs_root.display()
        )));
    }
    let abs_root = abs_root.components().collect::<PathBuf>();
    let remove_existing = match fs::symlink_metadata(&abs_root) {
        Ok(_) if replace => true,
        Ok(_) => {
            return Err(RunRootError(format!(
                "cannot create the run root {}: already exists",
                abs_root.display()
            )));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => {
            return Err(RunRootError(format!(
                "cannot inspect the run root {}: {error}",
                abs_root.display()
            )));
        }
    };

    let physical_root = resolve_nonexistent_physical(&abs_root)?;
    let source_canon = fs::canonicalize(source).map_err(|error| {
        RunRootError(format!(
            "cannot resolve source checkout {}: {error}",
            source.display()
        ))
    })?;
    let godot_canon = source_canon.join("godot");
    if physical_root == source_canon || source_canon.starts_with(&physical_root) {
        return Err(RunRootError(format!(
            "run root {} aliases source checkout {}",
            abs_root.display(),
            source.display()
        )));
    }
    if physical_root == godot_canon || physical_root.starts_with(&godot_canon) {
        return Err(RunRootError(format!(
            "run root {} must not live inside {}",
            abs_root.display(),
            source.join("godot").display()
        )));
    }
    if physical_root.as_path() == built || built.starts_with(&physical_root) {
        return Err(RunRootError(format!(
            "run root {} aliases built library {}",
            abs_root.display(),
            built.display()
        )));
    }
    if let Some(pack_canon) = pack_target
        && (physical_root.as_path() == pack_canon
            || physical_root.starts_with(pack_canon)
            || pack_canon.starts_with(&physical_root))
    {
        return Err(RunRootError(format!(
            "run root {} aliases runtime pack {}",
            abs_root.display(),
            pack_canon.display()
        )));
    }
    Ok((abs_root, physical_root, remove_existing))
}

fn resolve_nonexistent_physical(path: &Path) -> Result<PathBuf, RunRootError> {
    let mut tail = Vec::new();
    let mut cursor = path;
    loop {
        match fs::canonicalize(cursor) {
            Ok(mut base) => {
                for segment in tail.into_iter().rev() {
                    base.push(segment);
                }
                return Ok(base);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let Some(name) = cursor.file_name() else {
                    return Err(RunRootError(format!(
                        "cannot resolve ancestor for {}",
                        path.display()
                    )));
                };
                tail.push(name.to_os_string());
                cursor = cursor.parent().ok_or_else(|| {
                    RunRootError(format!("cannot resolve ancestor for {}", path.display()))
                })?;
            }
            Err(error) => {
                return Err(RunRootError(format!(
                    "cannot inspect ancestor of {}: {error}",
                    path.display()
                )));
            }
        }
    }
}

fn populate_run_root(
    abs_root: &Path,
    options: &RunRootOptions,
    built: &Path,
    pack_plan: Option<&PackPlan>,
    files: &[String],
    started: Instant,
    hooks: &mut CreateHooks<'_>,
) -> Result<RunRoot, RunRootError> {
    let snapshot = library_path(abs_root, options.profile);
    if let Some(parent) = snapshot.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            RunRootError(format!(
                "cannot create the run root {}: {error}",
                abs_root.display()
            ))
        })?;
    }
    let library_copy = snapshot_file(built, &snapshot)?;
    set_library_readonly_executable(&snapshot)?;
    let library_sha256 = sha256_file(&snapshot)?;

    let (pack_path, pack_target, pack_copy, pack_sha256) = if let Some(plan) = pack_plan {
        let dest = abs_root.join(RUN_ROOT_PACK);
        let method = if plan.is_symlink {
            create_dir_symlink(&plan.target, &dest)?;
            PackCopy::Link
        } else if let Some(hook) = hooks.snapshot_tree.as_deref_mut() {
            hook(&plan.source, &dest)?
        } else {
            snapshot_tree(&plan.source, &dest)?
        };
        // Hash what the run root itself holds after linking/copying so a swap
        // in between cannot leave a record naming a pack the snapshot lacks.
        let copied_manifest = dest.join("manifest.json");
        let digest = match fs::symlink_metadata(&copied_manifest) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(RunRootError(format!(
                    "refusing symbolic link manifest inside pack snapshot: {}",
                    copied_manifest.display()
                )));
            }
            Ok(meta) if meta.is_file() => Some(sha256_file(&copied_manifest)?),
            Ok(_) => None,
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => {
                return Err(RunRootError(format!(
                    "cannot inspect {}: {error}",
                    copied_manifest.display()
                )));
            }
        };
        (Some(dest), Some(plan.target.clone()), Some(method), digest)
    } else {
        (None, None, None, None)
    };

    let mut made = Vec::new();
    made.try_reserve_exact(options.projects)
        .map_err(|_| RunRootError("too many run-root projects".into()))?;
    for index in 0..options.projects {
        let project = abs_root.join(super::project_name(index));
        fs::create_dir(&project).map_err(|error| {
            RunRootError(format!(
                "cannot create project {}: {error}",
                project.display()
            ))
        })?;
        for listed in files {
            let rel = listed.strip_prefix("godot/").ok_or_else(|| {
                RunRootError(format!("unexpected non-project path from git: {listed:?}"))
            })?;
            let target = project.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    RunRootError(format!("cannot create {}: {error}", parent.display()))
                })?;
            }
            copy_regular_file(&options.source.join(listed), &target)?;
        }
        if let Some(hook) = hooks.prepare.as_deref_mut() {
            let _ = hook(&project)?;
        } else {
            let _ = prepare(&project)?;
        }
        made.push(project);
    }

    let created_s = (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
    let record = RunRootRecord {
        root: abs_root.to_path_buf(),
        projects: made.clone(),
        profile: options.profile,
        library: snapshot.clone(),
        library_sha256: library_sha256.clone(),
        library_source: built.to_path_buf(),
        library_copy,
        pack: pack_path,
        pack_target,
        pack_copy,
        pack_sha256,
        created_s,
    };
    write_final_record(abs_root, &record)?;
    Ok(RunRoot {
        root: abs_root.to_path_buf(),
        projects: made,
        library: snapshot,
        library_sha256,
        record,
    })
}

fn write_incomplete_record(root: &Path) -> Result<(), RunRootError> {
    let record_path = root.join(RUN_ROOT_RECORD);
    let text = format!(
        "{}\n",
        json!({
            "root": path_to_utf8(root)?,
            "incomplete": true,
        })
    );
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&record_path)
        .map_err(|error| {
            RunRootError(format!("cannot write {}: {error}", record_path.display()))
        })?;
    file.write_all(text.as_bytes()).map_err(|error| {
        let _ = fs::remove_file(&record_path);
        RunRootError(format!("cannot write {}: {error}", record_path.display()))
    })
}

fn write_final_record(root: &Path, record: &RunRootRecord) -> Result<(), RunRootError> {
    let record_path = root.join(RUN_ROOT_RECORD);
    let existing = fs::symlink_metadata(&record_path).map_err(|error| {
        RunRootError(format!("cannot inspect {}: {error}", record_path.display()))
    })?;
    if existing.file_type().is_symlink() || !existing.is_file() {
        return Err(RunRootError(format!(
            "refusing to overwrite non-regular {}",
            record_path.display()
        )));
    }
    let text = record.to_pretty_json_line()?;
    let pid = std::process::id();
    let (tmp_path, mut tmp_file) = loop {
        let seq = RECORD_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = root.join(format!(".{RUN_ROOT_RECORD}.tmp-{pid}-{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(RunRootError(format!(
                    "cannot write {}: {error}",
                    record_path.display()
                )));
            }
        }
    };
    if let Err(error) = tmp_file.write_all(text.as_bytes()) {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(RunRootError(format!(
            "cannot write {}: {error}",
            record_path.display()
        )));
    }
    drop(tmp_file);
    if let Err(error) = fs::rename(&tmp_path, &record_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(RunRootError(format!(
            "cannot replace {}: {error}",
            record_path.display()
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn set_library_readonly_executable(path: &Path) -> Result<(), RunRootError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o555)).map_err(|error| {
        RunRootError(format!(
            "cannot set permissions on {}: {error}",
            path.display()
        ))
    })
}

#[cfg(not(unix))]
fn set_library_readonly_executable(path: &Path) -> Result<(), RunRootError> {
    let mut permissions = fs::metadata(path)
        .map_err(|error| RunRootError(format!("cannot inspect {}: {error}", path.display())))?
        .permissions();
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions).map_err(|error| {
        RunRootError(format!(
            "cannot set permissions on {}: {error}",
            path.display()
        ))
    })
}

#[cfg(unix)]
fn create_dir_symlink(target: &Path, link: &Path) -> Result<(), RunRootError> {
    std::os::unix::fs::symlink(target, link).map_err(|error| {
        RunRootError(format!(
            "cannot link {} -> {}: {error}",
            link.display(),
            target.display()
        ))
    })
}

#[cfg(windows)]
fn create_dir_symlink(target: &Path, link: &Path) -> Result<(), RunRootError> {
    std::os::windows::fs::symlink_dir(target, link).map_err(|error| {
        RunRootError(format!(
            "cannot link {} -> {}: {error}",
            link.display(),
            target.display()
        ))
    })
}
