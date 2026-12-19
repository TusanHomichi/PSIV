//! Godot version resolution, downloads, run-root creation, and command helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::{self, Display};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::{
    CmdSpec, DOWNLOAD_TIMEOUT_SECS, ReleaseError, Runner, archive, host_is_linux, is_executable,
    set_executable, sha256_file, sha512_file, system_capture, system_run,
};

pub const ENV: &str = "PSIV_GODOT";
pub const EXTENSION_ENTRY: &str = "res://psiv.gdextension";
pub const EXTENSION_INDEX: &str = ".godot/extension_list.cfg";
pub const LIBRARY_NAME: &str = "libpsiv_godot.so";
pub const RUN_ROOT_RECORD: &str = "run-root.json";
pub const RUN_ROOT_PACK: &str = "runtime-pack";
pub const VERSION_TIMEOUT_SECS: u64 = 30;
/// The pinned Godot version, one line such as `4.7.1`, at the repository root.
pub const VERSION_FILE: &str = ".godot-version";
/// Godot's official downloads PSIV uses, per version, with the SHA-512 sums
/// Godot publishes for them; `python3 tools/godot.py pin` writes it, and
/// `flake.nix` reads it for the Nix shell's Godot.
pub const DOWNLOADS_FILE: &str = "tools/godot-downloads.json";
/// What each pinned version needs: the Linux editor zip (the Nix shell's
/// Godot, and the one a release build exports with) and the export templates.
pub const DOWNLOAD_KINDS: [&str; 2] = ["editor", "templates"];

#[derive(Debug, Clone)]
pub struct GodotError(pub String);

impl Display for GodotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for GodotError {}

impl From<GodotError> for ReleaseError {
    fn from(err: GodotError) -> Self {
        Self(err.0)
    }
}

impl From<std::io::Error> for GodotError {
    fn from(err: std::io::Error) -> Self {
        Self(err.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct Download {
    pub url: String,
    pub file: String,
    pub sha512: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PinnedDownloadMeta {
    pub file: String,
    pub sha512: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PinnedGodotInfo {
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor: Option<PinnedDownloadMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub templates: Option<PinnedDownloadMeta>,
}

fn is_valid_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    (parts.len() == 2 || parts.len() == 3)
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn is_sha512(text: &str) -> bool {
    text.len() == 128 && text.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// Read the pinned Godot version from `.godot-version` (such as `"4.7.1"`).
pub fn required_version(path: &Path) -> Result<String, GodotError> {
    let raw = fs::read_to_string(path)
        .map_err(|e| GodotError(format!("cannot read the pinned Godot version: {e}")))?;
    let text = raw.trim().to_owned();
    if !is_valid_version(&text) {
        let name = path.display();
        return Err(GodotError(format!(
            "{name} must hold one version such as 4.7.1, not {text:?}"
        )));
    }
    Ok(text)
}

/// Pinned Godot `editor` or `templates` download metadata for `version`.
pub fn download(kind: &str, version: &str, downloads_file: &Path) -> Result<Download, GodotError> {
    let raw = fs::read_to_string(downloads_file)
        .map_err(|e| GodotError(format!("cannot read {}: {e}", downloads_file.display())))?;
    let pins: Value = serde_json::from_str(&raw)
        .map_err(|e| GodotError(format!("cannot read {}: {e}", downloads_file.display())))?;
    let entry = pins.get(version).and_then(|v| v.get(kind));
    let file = entry.and_then(|e| e.get("file")).and_then(Value::as_str);
    let sha = entry.and_then(|e| e.get("sha512")).and_then(Value::as_str);
    let (Some(file), Some(sha)) = (file, sha.filter(|s| is_sha512(s))) else {
        let fname = downloads_file
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        return Err(GodotError(format!(
            "{fname} pins no {kind} download with a SHA-512 for Godot {version}; run python3 tools/godot.py pin"
        )));
    };
    Ok(Download {
        url: format!(
            "https://github.com/godotengine/godot/releases/download/{version}-stable/{file}"
        ),
        file: file.to_owned(),
        sha512: sha.to_owned(),
    })
}

/// Cross-platform pinned Godot metadata.
pub fn pinned_godot_info(
    version_file: &Path,
    downloads_file: &Path,
) -> Result<PinnedGodotInfo, ReleaseError> {
    let version = fs::read_to_string(version_file)?.trim().to_owned();
    let downloads: Value = serde_json::from_str(&fs::read_to_string(downloads_file)?)
        .map_err(|e| ReleaseError(format!("invalid {}: {e}", downloads_file.display())))?;
    let entry = downloads.get(&version);
    let extract = |kind: &str| -> Option<PinnedDownloadMeta> {
        let part = entry?.get(kind)?;
        let file = part.get("file")?.as_str()?;
        let sha512 = part.get("sha512")?.as_str()?;
        Some(PinnedDownloadMeta {
            file: file.to_owned(),
            sha512: sha512.to_owned(),
            url: format!(
                "https://github.com/godotengine/godot/releases/download/{version}-stable/{file}"
            ),
        })
    };
    Ok(PinnedGodotInfo {
        version: version.clone(),
        editor: extract("editor"),
        templates: extract("templates"),
    })
}

pub fn pinned_info_from_repo() -> Result<PinnedGodotInfo, ReleaseError> {
    let root = psiv_testkit::repo_root();
    pinned_godot_info(&root.join(VERSION_FILE), &root.join(DOWNLOADS_FILE))
}

fn find_on_path(program: &str, path_var: Option<&str>) -> Option<PathBuf> {
    let path_str = path_var?;
    for dir in std::env::split_paths(path_str) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Locate the Godot executable from `PSIV_GODOT` or `PATH`.
#[must_use]
pub fn find(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(named) = env.get(ENV).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(named));
    }
    find_on_path("godot", env.get("PATH").map(String::as_str))
}

/// Sibling `share/godot-runtime-env.json` beside the flake's Godot wrapper, if any.
#[must_use]
pub fn linux_runtime_env_file(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let found = find(env)?;
    let resolved = found.canonicalize().unwrap_or(found);
    let candidate = resolved
        .parent()?
        .parent()?
        .join("share/godot-runtime-env.json");
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

#[must_use]
pub fn reported_version(output: &str) -> Option<(String, String)> {
    let first = output.split_whitespace().next()?;
    let fields: Vec<&str> = first.split('.').collect();
    let mut numbers = Vec::new();
    for field in &fields {
        if field.is_empty() || !field.chars().all(|c| c.is_ascii_digit()) {
            break;
        }
        numbers.push(*field);
    }
    if numbers.len() < 2 {
        return None;
    }
    let status = fields.get(numbers.len()).copied().unwrap_or("");
    Some((numbers.join("."), status.to_owned()))
}

#[must_use]
pub fn same_version(left: &str, right: &str) -> bool {
    let parse = |v: &str| -> [u32; 3] {
        let mut out = [0_u32; 3];
        for (i, part) in v.split('.').take(3).enumerate() {
            out[i] = part.parse().unwrap_or(0);
        }
        out
    };
    parse(left) == parse(right)
}

pub fn check(path: Option<&Path>, version_file: &Path) -> Result<PathBuf, GodotError> {
    let required = required_version(version_file)?;
    let Some(path) = path else {
        return Err(GodotError(format!(
            "no Godot: set {ENV} to the Godot {required} executable, or put it on PATH as `godot`"
        )));
    };
    if !is_executable(path) {
        return Err(GodotError(format!(
            "{} is not an executable file ({ENV}, or `godot` on PATH)",
            path.display()
        )));
    }
    let spec = CmdSpec::new(path.to_string_lossy().as_ref(), ["--version"])
        .with_timeout(VERSION_TIMEOUT_SECS);
    let res = system_capture(&spec)
        .map_err(|e| GodotError(format!("cannot run {} --version: {e}", path.display())))?;
    let reported = reported_version(&res.stdout);
    let (Some((version, status)), true) = (reported, res.returncode == Some(0)) else {
        let code = res
            .returncode
            .map_or_else(|| "unknown".to_owned(), |c| c.to_string());
        return Err(GodotError(format!(
            "{} --version reported no version (exit {code})",
            path.display()
        )));
    };
    if status != "stable" {
        let status_label = if status.is_empty() {
            "with no build status"
        } else {
            &status
        };
        let fname = version_file
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        return Err(GodotError(format!(
            "{} is Godot {version} {status_label}; PSIV needs the stable {required} release ({fname})",
            path.display()
        )));
    }
    if !same_version(&version, &required) {
        let fname = version_file
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        return Err(GodotError(format!(
            "{} is Godot {version}; PSIV needs {required} ({fname})",
            path.display()
        )));
    }
    Ok(path.to_path_buf())
}

pub fn resolve() -> Result<PathBuf, GodotError> {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let version_file = psiv_testkit::repo_root().join(VERSION_FILE);
    check(find(&env).as_deref(), &version_file)
}

pub fn require() -> Result<(), GodotError> {
    let _ = resolve()?;
    Ok(())
}

/// Library snapshot path inside a project tree / run root.
pub fn library_path(source: &Path, profile: &str) -> Result<PathBuf, GodotError> {
    if profile != "debug" && profile != "release" {
        return Err(GodotError(format!(
            "unknown build profile {profile:?}; one of debug, release"
        )));
    }
    Ok(source.join("rust/target").join(profile).join(LIBRARY_NAME))
}

#[derive(Debug, Clone)]
pub struct RunRoot {
    pub root: PathBuf,
    pub projects: Vec<PathBuf>,
    pub library: PathBuf,
}

impl RunRoot {
    #[must_use]
    pub fn project(&self) -> &Path {
        &self.projects[0]
    }
}

fn prepare_project(project: &Path) -> Result<(), GodotError> {
    let index = project.join(EXTENSION_INDEX);
    let existing = fs::read_to_string(&index).unwrap_or_default();
    if existing.contains(EXTENSION_ENTRY) {
        return Ok(());
    }
    let mut kept: Vec<&str> = existing.lines().filter(|l| !l.trim().is_empty()).collect();
    kept.push(EXTENSION_ENTRY);
    if let Some(parent) = index.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut content = kept.join("\n");
    content.push('\n');
    fs::write(&index, content)?;
    Ok(())
}

fn repo_godot_files(source: &Path) -> Result<Vec<String>, GodotError> {
    let spec = CmdSpec::new(
        "git",
        [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            "godot/*",
        ],
    )
    .with_cwd(source);
    let res = system_capture(&spec)
        .map_err(|e| GodotError(format!("cannot list the project's files: {e}")))?;
    if res.returncode != Some(0) {
        return Err(GodotError(format!(
            "cannot list the project's files: {}",
            res.stderr.trim()
        )));
    }
    let mut listed: BTreeSet<String> = BTreeSet::new();
    for rec in res.stdout.split('\0').filter(|s| !s.is_empty()) {
        if fs::symlink_metadata(source.join(rec)).is_ok() {
            listed.insert(rec.to_owned());
        }
    }
    Ok(listed.into_iter().collect())
}

/// Create a release run root holding a snapshot of the built extension and `godot/`.
pub fn create_run_root(
    root: &Path,
    profile: &str,
    library: &Path,
    source: &Path,
) -> Result<RunRoot, GodotError> {
    let started = std::time::Instant::now();
    let built = library.canonicalize().map_err(|e| {
        GodotError(format!(
            "no built extension at {}: {e}; build it first",
            library.display()
        ))
    })?;
    let files = repo_godot_files(source)?;
    if !files.iter().any(|f| f == "godot/project.godot") {
        return Err(GodotError(format!(
            "{} holds no project.godot",
            source.join("godot").display()
        )));
    }
    let abs_root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()?.join(root)
    };
    fs::create_dir_all(&abs_root).map_err(|e| {
        GodotError(format!(
            "cannot create the run root {}: {e}",
            abs_root.display()
        ))
    })?;

    let result: Result<RunRoot, GodotError> = (|| {
        let incomplete = serde_json::json!({
            "root": abs_root.to_string_lossy(),
            "incomplete": true,
        });
        fs::write(abs_root.join(RUN_ROOT_RECORD), format!("{incomplete}\n"))?;
        let snapshot = library_path(&abs_root, profile)?;
        if let Some(parent) = snapshot.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&built, &snapshot)?;
        let _ = set_executable(&snapshot, true);
        let digest = sha256_file(&snapshot).map_err(|e| GodotError(e.0))?;

        let project = abs_root.join("godot");
        for name in &files {
            let rel = name.strip_prefix("godot/").unwrap_or(name);
            let target = project.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(source.join(name), &target)?;
        }
        prepare_project(&project)?;

        let elapsed = (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
        let record = serde_json::json!({
            "created_s": elapsed,
            "library": snapshot.to_string_lossy(),
            "library_copy": "copy",
            "library_sha256": digest,
            "library_source": built.to_string_lossy(),
            "pack": serde_json::Value::Null,
            "pack_copy": serde_json::Value::Null,
            "pack_sha256": serde_json::Value::Null,
            "pack_target": serde_json::Value::Null,
            "profile": profile,
            "projects": [project.to_string_lossy()],
            "root": abs_root.to_string_lossy(),
        });
        let text = crate::json_pretty_line(&record).map_err(|e| GodotError(e.0))?;
        fs::write(abs_root.join(RUN_ROOT_RECORD), text)?;
        Ok(RunRoot {
            root: abs_root.clone(),
            projects: vec![project],
            library: snapshot,
        })
    })();

    if result.is_err() {
        let _ = remove_run_root(&abs_root);
    }
    result
}

#[cfg(unix)]
fn make_tree_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::symlink_metadata(dir)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        let _ = fs::set_permissions(
            dir,
            fs::Permissions::from_mode(meta.permissions().mode() | 0o700),
        );
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                make_tree_writable(&entry.path());
            }
        }
    }
}

#[cfg(not(unix))]
fn make_tree_writable(_dir: &Path) {}

/// Remove what `create_run_root` created at `root`.
pub fn remove_run_root(root: &Path) -> Result<(), GodotError> {
    let record = root.join(RUN_ROOT_RECORD);
    if !record.is_file() {
        return Err(GodotError(format!(
            "{} is not a run root (no {RUN_ROOT_RECORD}); not removing it",
            root.display()
        )));
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let s = name.to_string_lossy();
        let is_managed = s == "godot"
            || s == "rust"
            || s == RUN_ROOT_PACK
            || s.strip_prefix("godot-")
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if !is_managed {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() && !meta.file_type().is_symlink() {
            make_tree_writable(&path);
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    let left: Vec<String> = fs::read_dir(root)?
        .flatten()
        .filter_map(|e| {
            let s = e.file_name().to_string_lossy().into_owned();
            if s == RUN_ROOT_RECORD { None } else { Some(s) }
        })
        .collect();
    if !left.is_empty() {
        return Err(GodotError(format!(
            "{} holds files a run root does not make ({}); removed the run root's own, left those and its record",
            root.display(),
            left.join(", ")
        )));
    }
    fs::remove_file(&record)?;
    let _ = fs::remove_dir(root);
    Ok(())
}

/// Construct the Godot command invoking `--path <run_root.project()>`.
pub fn godot_command(run_root: &RunRoot, args: &[&str]) -> Result<CmdSpec, GodotError> {
    let godot = resolve()?;
    let mut cmd_args = vec![
        "--path".to_owned(),
        run_root.project().to_string_lossy().into_owned(),
    ];
    cmd_args.extend(args.iter().map(|s| (*s).to_owned()));
    Ok(CmdSpec::new(godot.to_string_lossy().as_ref(), cmd_args))
}

/// Download `url` into `path` unless already cached with matching SHA-512.
pub fn fetch(
    url: &str,
    expected: &str,
    path: &Path,
    runner: Runner<'_>,
) -> Result<PathBuf, ReleaseError> {
    if path.is_file() && sha512_file(path)? == expected {
        return Ok(path.to_path_buf());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path.file_name().map_or_else(
        || "download".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let partial = path.with_file_name(format!("{name}.part"));
    let timeout = DOWNLOAD_TIMEOUT_SECS.to_string();
    let spec = CmdSpec::new(
        "curl",
        [
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--max-time",
            &timeout,
            "--output",
            partial.to_string_lossy().as_ref(),
            url,
        ],
    );
    if let Err(err) = runner(&spec) {
        let _ = fs::remove_file(&partial);
        return Err(ReleaseError(format!("cannot download {url}: {err}")));
    }
    let actual = sha512_file(&partial)?;
    if actual != expected {
        let _ = fs::remove_file(&partial);
        return Err(ReleaseError(format!(
            "{url} has SHA-512 {actual}, not the pinned {expected}"
        )));
    }
    fs::rename(&partial, path)?;
    Ok(path.to_path_buf())
}

/// Directory where Godot on Linux looks for export templates of `version_text`.
#[must_use]
pub fn templates_directory(version_text: &str) -> PathBuf {
    templates_directory_with(version_text, None)
}

/// Directory where Godot on Linux looks for export templates, with optional `XDG_DATA_HOME` override.
#[must_use]
pub fn templates_directory_with(version_text: &str, xdg_data_home: Option<&Path>) -> PathBuf {
    let data = xdg_data_home
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".local/share")
        });
    data.join("godot")
        .join("export_templates")
        .join(version_text)
}

/// Download and unpack the pinned Linux Godot editor and export templates.
pub fn install_godot(directory: &Path, cache: &Path) -> Result<PathBuf, ReleaseError> {
    if !host_is_linux() {
        return Err(ReleaseError(
            "the release exports from Linux; install-godot runs there only".to_owned(),
        ));
    }
    let root = psiv_testkit::repo_root();
    let version = required_version(&root.join(VERSION_FILE))?;
    let downloads = root.join(DOWNLOADS_FILE);
    let editor = download("editor", &version, &downloads)?;
    let templates = download("templates", &version, &downloads)?;

    let editor_zip = fetch(
        &editor.url,
        &editor.sha512,
        &cache.join(&editor.file),
        &mut system_run,
    )?;
    let templates_zip = fetch(
        &templates.url,
        &templates.sha512,
        &cache.join(&templates.file),
        &mut system_run,
    )?;

    fs::create_dir_all(directory)?;
    let members = archive::zip_file_names(&editor_zip)?;
    if members.len() != 1 {
        return Err(ReleaseError(format!(
            "{} holds {} files, not the one editor",
            editor.file,
            members.len()
        )));
    }
    let extracted = archive::extract_zip(&editor_zip, directory)?;
    let program = extracted
        .into_iter()
        .next()
        .ok_or_else(|| ReleaseError(format!("{} extracted no editor", editor.file)))?;
    set_executable(&program, true)?;

    let version_bytes = archive::read_zip_entry(&templates_zip, "templates/version.txt")?;
    let version_text = String::from_utf8_lossy(&version_bytes).trim().to_owned();
    let target = templates_directory(&version_text);
    fs::create_dir_all(&target)?;
    fs::write(target.join("version.txt"), version_bytes)?;
    for template in [
        "linux_release.x86_64",
        "windows_release_x86_64.exe",
        "macos.zip",
    ] {
        let entry = format!("templates/{template}");
        let bytes = archive::read_zip_entry(&templates_zip, &entry)?;
        fs::write(target.join(template), bytes)?;
    }
    Ok(program)
}
