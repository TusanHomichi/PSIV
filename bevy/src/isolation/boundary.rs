//! Shared typed path boundary reused by sandbox controls (`IsolatedRoot` /
//! `IsolatedPaths`) and scheduled capture (`CapturePlan`).

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use super::{publish_staged_bytes, set_dir_private_mode};

/// Validated read-only mounted pack directory, retaining both its canonical
/// path and any non-root symlink mount aliases so overlap checks refuse both
/// canonical and symlinked mount roots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedPack {
    canonical: PathBuf,
    sha256: String,
    overlap_roots: Vec<PathBuf>,
}

impl MountedPack {
    /// Opens and validates `pack_dir` as a non-empty, NUL-free, existing
    /// non-root directory and records any non-root symlink mount aliases.
    ///
    /// # Errors
    ///
    /// Returns an error if `pack_dir` is empty, contains NUL bytes, cannot be
    /// opened, is not a directory, or resolves to a filesystem root.
    pub fn open(pack_dir: &Path, label: &str) -> Result<Self, String> {
        if pack_dir.as_os_str().is_empty() {
            return Err(format!("{label} must be set and non-empty"));
        }
        if contains_nul(pack_dir.as_os_str()) {
            return Err(format!("{label} must not contain NUL bytes"));
        }
        let canonical = fs::canonicalize(pack_dir)
            .map_err(|e| format!("cannot open {label} {}: {e}", pack_dir.display()))?;
        if !canonical.is_dir() {
            return Err(format!(
                "{label} is not a directory: {}",
                canonical.display()
            ));
        }
        if is_filesystem_root(&canonical) {
            return Err(format!(
                "{label} must not be a filesystem root: {}",
                canonical.display()
            ));
        }
        let mut overlap_roots = vec![canonical.clone()];
        for alias in resolve_path_components(pack_dir, label, false)?.symlink_aliases {
            if !overlap_roots.contains(&alias) {
                overlap_roots.push(alias);
            }
        }
        let sha256 = super::hash_directory_tree(&canonical)?;
        Ok(Self {
            canonical,
            sha256,
            overlap_roots,
        })
    }

    pub(crate) fn sha256(&self) -> &str {
        &self.sha256
    }

    pub(crate) fn verify_untouched(&self) -> Result<(), String> {
        super::verify_pack_hash(&self.canonical, &self.sha256)
    }

    #[must_use]
    pub fn canonical(&self) -> &Path {
        &self.canonical
    }

    #[must_use]
    pub fn overlap_roots(&self) -> &[PathBuf] {
        &self.overlap_roots
    }

    /// Refuses `candidate` if it equals, sits inside, or contains the canonical
    /// pack directory or any recorded symlink mount alias.
    ///
    /// # Errors
    ///
    /// Returns an error naming the overlapping candidate and mount root.
    pub fn reject_overlap(
        &self,
        candidate: &Path,
        candidate_label: &str,
        pack_label: &str,
    ) -> Result<(), String> {
        for root in &self.overlap_roots {
            if paths_overlap(root, candidate) {
                return Err(format!(
                    "{candidate_label} {} overlaps {pack_label} {}",
                    candidate.display(),
                    root.display()
                ));
            }
        }
        Ok(())
    }

    /// Validates that `file_path` is an existing regular non-symlink file with
    /// symlink-free ancestors, disjoint from this mounted pack.
    ///
    /// # Errors
    ///
    /// Returns an error if `file_path` fails lexical, symlink, file-type, or
    /// overlap checks.
    pub fn validate_existing_regular_file(
        &self,
        file_path: &Path,
        label: &str,
        pack_label: &str,
    ) -> Result<PathBuf, String> {
        let (_, expected) = resolve_real_parent_and_leaf(file_path, label, false)?;
        let (_, canonical) = inspect_non_symlink_leaf(&expected, file_path, label, false)?;
        self.reject_overlap(&canonical, label, pack_label)?;
        Ok(canonical)
    }
}

/// Validated fresh non-existent file target directly inside a canonical,
/// symlink-free, non-root directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshFileTarget {
    parent: PathBuf,
    path: PathBuf,
}

impl FreshFileTarget {
    #[must_use]
    pub fn parent(&self) -> &Path {
        &self.parent
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Atomically publishes `bytes` to this brand-new regular file without
    /// replacing any existing file, directory, or symlink, re-verifying the
    /// symlink-free parent and target before staging.
    ///
    /// # Errors
    ///
    /// Returns an error if the parent or target was altered, already exists,
    /// or cannot be staged and hard-linked atomically.
    pub fn write_atomic_new(&self, bytes: &[u8]) -> Result<(), String> {
        let (canonical_parent, canonical_target) = resolve_fresh_output_target(&self.path)?;
        if canonical_parent != self.parent || canonical_target != self.path {
            return Err(format!(
                "output path {} no longer resolves to validated target {}",
                self.path.display(),
                canonical_target.display()
            ));
        }
        publish_staged_bytes(&canonical_parent, &canonical_target, bytes)
    }
}

/// Validated output/scratch directory boundary paired with a [`MountedPack`].
///
/// Reused by sandbox controls (`IsolatedRoot` / `IsolatedPaths`, creating fresh
/// `0700` scratch directories) and scheduled capture (`CapturePlan`, binding a
/// pre-existing symlink-free output directory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathBoundary {
    pack: MountedPack,
    dir: PathBuf,
    pack_label: &'static str,
}

impl PathBoundary {
    /// Validates that `dir` is disjoint from `pack` (including symlinked mount
    /// aliases), non-root, fresh, and free of symlink surprises, then creates
    /// `dir` (`0700` on Unix) and re-verifies canonical disjointness.
    ///
    /// # Errors
    ///
    /// Returns an error before any write if validation, directory creation, or
    /// post-creation verification fails.
    pub fn create_fresh_dir(
        pack: MountedPack,
        dir: &Path,
        dir_label: &str,
        pack_label: &'static str,
    ) -> Result<Self, String> {
        if dir.as_os_str().is_empty() {
            return Err(format!("an explicit {dir_label} is required"));
        }
        if contains_nul(dir.as_os_str()) {
            return Err(format!("{dir_label} must not contain NUL bytes"));
        }
        let resolved = resolve_path_components(dir, dir_label, true)?;
        if is_filesystem_root(&resolved.path) {
            return Err(format!(
                "{dir_label} must not be a filesystem root: {}",
                resolved.path.display()
            ));
        }
        pack.reject_overlap(&resolved.path, dir_label, pack_label)?;
        if resolved.leaf_is_symlink {
            return Err(format!(
                "{dir_label} is a symlink (refusing symlink target): {}",
                dir.display()
            ));
        }
        if resolved.already_exists {
            return Err(format!(
                "{dir_label} already exists (refusing to overwrite): {}",
                dir.display()
            ));
        }
        require_not_found(dir, dir_label)?;

        fs::create_dir(dir)
            .map_err(|e| format!("cannot create fresh {dir_label} {}: {e}", dir.display()))?;
        set_dir_private_mode(dir)?;

        let post_meta = fs::symlink_metadata(dir)
            .map_err(|e| format!("cannot inspect created {dir_label} {}: {e}", dir.display()))?;
        if post_meta.file_type().is_symlink() || !post_meta.file_type().is_dir() {
            return Err(format!(
                "created {dir_label} is not a plain directory: {}",
                dir.display()
            ));
        }
        let canonical_dir = fs::canonicalize(dir).map_err(|e| {
            format!(
                "cannot canonicalize created {dir_label} {}: {e}",
                dir.display()
            )
        })?;
        pack.reject_overlap(&canonical_dir, &format!("created {dir_label}"), pack_label)?;
        Ok(Self {
            pack,
            dir: canonical_dir,
            pack_label,
        })
    }

    /// Binds the existing, symlink-free, non-root parent directory of
    /// `file_path` disjoint from `pack` (including symlinked mount aliases),
    /// and validates `file_path` as a fresh non-existent direct child target.
    ///
    /// # Errors
    ///
    /// Returns an error before any write if `file_path` violates lexical,
    /// symlink, root, overlap, UTF-8, or non-existence rules.
    pub fn open_strict_for_fresh_file(
        pack: MountedPack,
        file_path: &Path,
        file_label: &str,
        dir_label: &str,
        pack_label: &'static str,
    ) -> Result<(Self, FreshFileTarget), String> {
        let (canonical_parent, canonical_target) =
            resolve_real_parent_and_leaf(file_path, file_label, false)?;
        if is_filesystem_root(&canonical_parent) {
            return Err(format!(
                "{dir_label} must not be a filesystem root: {}",
                canonical_parent.display()
            ));
        }
        pack.reject_overlap(&canonical_parent, dir_label, pack_label)?;
        let _ = path_utf8(&canonical_target, file_label)?;
        require_unreserved_output(&canonical_target)?;
        require_not_found(file_path, file_label)?;
        require_not_found(&canonical_target, file_label)?;
        let boundary = Self {
            pack,
            dir: canonical_parent.clone(),
            pack_label,
        };
        let target = FreshFileTarget {
            parent: canonical_parent,
            path: canonical_target,
        };
        Ok((boundary, target))
    }

    /// Validates and binds a pre-created, empty, private (`0700` on Unix),
    /// non-symlink directory with symlink-free ancestors, disjoint from `pack`.
    ///
    /// # Errors
    ///
    /// Returns an error before any write if `dir` fails lexical, symlink, root,
    /// directory, permission, overlap, or emptiness checks.
    pub fn open_private_empty_dir(
        pack: MountedPack,
        dir: &Path,
        dir_label: &str,
        pack_label: &'static str,
    ) -> Result<Self, String> {
        let _ = validate_lexical_path(dir, dir_label, false)?;
        let canonical = inspect_real_dir_no_symlinks(dir, dir_label)?;
        if is_filesystem_root(&canonical) {
            return Err(format!(
                "{dir_label} must not be a filesystem root: {}",
                canonical.display()
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::symlink_metadata(&canonical)
                .map_err(|e| format!("cannot inspect {dir_label} {}: {e}", canonical.display()))?;
            let mode = meta.permissions().mode() & 0o777;
            if mode != 0o700 {
                return Err(format!(
                    "{dir_label} {} must be a private 0700 directory, got {mode:04o}",
                    dir.display()
                ));
            }
        }
        pack.reject_overlap(&canonical, dir_label, pack_label)?;
        let mut entries = fs::read_dir(&canonical)
            .map_err(|e| format!("cannot read {dir_label} {}: {e}", canonical.display()))?;
        if entries.next().is_some() {
            return Err(format!("{dir_label} {} must be empty", canonical.display()));
        }
        Ok(Self {
            pack,
            dir: canonical,
            pack_label,
        })
    }

    #[must_use]
    pub fn pack(&self) -> &MountedPack {
        &self.pack
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Resolves a single plain child name strictly inside [`Self::dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is empty or contains NUL bytes, path
    /// separators, `.`, or `..`.
    pub fn child_path(&self, name: &str) -> Result<PathBuf, String> {
        if contains_nul(OsStr::new(name)) || name.contains(['/', '\\']) {
            return Err(format!("invalid isolated child directory name: {name:?}"));
        }
        let mut components = Path::new(name).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(part)), None) => Ok(self.dir.join(part)),
            _ => Err(format!("invalid isolated child directory name: {name:?}")),
        }
    }

    /// Creates a fresh private (`0700` on Unix) direct child directory inside
    /// [`Self::dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, directory creation fails, or
    /// permissions cannot be restricted.
    pub fn create_private_child_dir(&self, name: &str) -> Result<PathBuf, String> {
        let child = self.child_path(name)?;
        fs::create_dir(&child).map_err(|e| {
            format!(
                "cannot create isolated child directory {}: {e}",
                child.display()
            )
        })?;
        set_dir_private_mode(&child)?;
        Ok(child)
    }

    /// Validates that `path` is a fresh, non-existent, non-symlink, absolute,
    /// canonical UTF-8 direct child of [`Self::dir`] disjoint from the pack.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` fails lexical, canonicality, symlink,
    /// containment, overlap, UTF-8, or non-existence checks.
    pub fn validate_fresh_canonical_child(
        &self,
        path: &Path,
        label: &str,
    ) -> Result<FreshFileTarget, String> {
        let (canonical_parent, canonical_child) = resolve_real_parent_and_leaf(path, label, true)?;
        if canonical_parent != self.dir {
            return Err(format!(
                "{label} {} must be a direct child of {}",
                path.display(),
                self.dir.display()
            ));
        }
        let canonical_utf8 = path_utf8(&canonical_child, label)?;
        #[cfg(unix)]
        {
            let raw_utf8 = path_utf8(path, label)?;
            if raw_utf8 != canonical_utf8 {
                return Err(format!(
                    "{label} {raw_utf8:?} must be canonical (resolved to {canonical_utf8:?})"
                ));
            }
        }
        #[cfg(not(unix))]
        let _ = canonical_utf8;
        self.pack
            .reject_overlap(&canonical_child, label, self.pack_label)?;
        require_not_found(path, label)?;
        require_unreserved_output(&canonical_child)?;
        require_not_found(&canonical_child, label)?;
        Ok(FreshFileTarget {
            parent: canonical_parent,
            path: canonical_child,
        })
    }

    /// Validates that `dir` is a pre-created, empty, private (`0700` on Unix),
    /// non-symlink direct child directory of [`Self::dir`] disjoint from the
    /// mounted pack.
    ///
    /// # Errors
    ///
    /// Returns an error if `dir` fails lexical, symlink, containment,
    /// directory, permission, overlap, or emptiness checks.
    pub fn validate_private_empty_child_dir(
        &self,
        dir: &Path,
        label: &str,
    ) -> Result<PathBuf, String> {
        let (canonical_parent, expected_child) = resolve_real_parent_and_leaf(dir, label, false)?;
        if canonical_parent != self.dir {
            return Err(format!(
                "{label} ({}) must be a direct child of {}",
                dir.display(),
                self.dir.display()
            ));
        }
        let (meta, canonical) = inspect_non_symlink_leaf(&expected_child, dir, label, true)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode() & 0o777;
            if mode != 0o700 {
                return Err(format!(
                    "{label} {} must be a private 0700 directory, got {mode:04o}",
                    dir.display()
                ));
            }
        }
        #[cfg(not(unix))]
        let _ = meta;
        if canonical.parent() != Some(self.dir.as_path()) {
            return Err(format!(
                "{label} {} must be a direct child of {}",
                canonical.display(),
                self.dir.display()
            ));
        }
        self.pack
            .reject_overlap(&canonical, label, self.pack_label)?;
        let mut entries = fs::read_dir(&canonical)
            .map_err(|e| format!("cannot read {label} {}: {e}", canonical.display()))?;
        if entries.next().is_some() {
            return Err(format!("{label} {} must be empty", canonical.display()));
        }
        Ok(canonical)
    }

    /// Validates that `file_path` is an existing regular non-symlink file with
    /// symlink-free ancestors, disjoint from the mounted pack.
    ///
    /// # Errors
    ///
    /// Returns an error if `file_path` fails lexical, symlink, file-type, or
    /// overlap checks.
    pub fn validate_existing_regular_file(
        &self,
        file_path: &Path,
        label: &str,
    ) -> Result<PathBuf, String> {
        self.pack
            .validate_existing_regular_file(file_path, label, self.pack_label)
    }
}

pub(crate) fn resolve_fresh_output_target(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    let (canonical_parent, canonical_target) =
        resolve_real_parent_and_leaf(path, "output path", false)?;
    if is_filesystem_root(&canonical_parent) {
        return Err(format!(
            "output parent directory must not be a filesystem root: {}",
            canonical_parent.display()
        ));
    }
    require_unreserved_output(&canonical_target)?;
    require_not_found(path, "output path")?;
    require_not_found(&canonical_target, "output path")?;
    Ok((canonical_parent, canonical_target))
}

pub(crate) fn path_utf8(path: &Path, label: &str) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{label} is not valid UTF-8: {}", path.display()))
}

pub(crate) fn paths_overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn inspect_non_symlink_leaf(
    expected: &Path,
    display_path: &Path,
    label: &str,
    expect_dir: bool,
) -> Result<(fs::Metadata, PathBuf), String> {
    let meta = fs::symlink_metadata(expected)
        .map_err(|e| format!("cannot inspect {label} {}: {e}", display_path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "{label} must not be a symlink: {}",
            display_path.display()
        ));
    }
    if expect_dir && !meta.file_type().is_dir() {
        return Err(format!(
            "{label} must be a pre-created directory: {}",
            display_path.display()
        ));
    }
    if !expect_dir && !meta.file_type().is_file() {
        return Err(format!(
            "{label} is not a regular file: {}",
            display_path.display()
        ));
    }
    let canonical = fs::canonicalize(expected).map_err(|e| {
        format!(
            "cannot canonicalize {label} {}: {e}",
            display_path.display()
        )
    })?;
    #[cfg(unix)]
    if canonical != expected {
        return Err(format!(
            "{label} resolved unexpectedly from {} to {}",
            expected.display(),
            canonical.display()
        ));
    }
    Ok((meta, canonical))
}

struct ResolvedPath {
    path: PathBuf,
    already_exists: bool,
    leaf_is_symlink: bool,
    symlink_aliases: Vec<PathBuf>,
}

/// Resolves `path` component-by-component, canonicalizing existing ancestors
/// (including live symlinks) and recording non-root symlink aliases while
/// refusing dangling symlinks and `..` after non-existent components.
fn resolve_path_components(
    path: &Path,
    label: &str,
    allow_missing: bool,
) -> Result<ResolvedPath, String> {
    let abs = absolutize_path(path)?;
    let mut resolved = PathBuf::new();
    let mut still_exists = true;
    let mut leaf_is_symlink = false;
    let mut symlink_aliases = Vec::new();

    for comp in abs.components() {
        match comp {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !still_exists {
                    return Err(format!(
                        "{label} cannot traverse '..' after a non-existent directory: {}",
                        path.display()
                    ));
                }
                if !resolved.as_os_str().is_empty() {
                    resolved = fs::canonicalize(&resolved).map_err(|e| {
                        format!(
                            "cannot canonicalize {label} ancestor {}: {e}",
                            resolved.display()
                        )
                    })?;
                    resolved.pop();
                }
                leaf_is_symlink = false;
            }
            Component::Normal(name) => {
                if still_exists {
                    let candidate = resolved.join(name);
                    match fs::symlink_metadata(&candidate) {
                        Ok(meta) => {
                            if meta.file_type().is_symlink() {
                                leaf_is_symlink = true;
                                if !is_filesystem_root(&candidate)
                                    && !symlink_aliases.contains(&candidate)
                                {
                                    symlink_aliases.push(candidate.clone());
                                }
                                // Ask the OS to check the chain (including loops)
                                // before tracing its intermediate mount locations.
                                let canonical = fs::canonicalize(&candidate).map_err(|e| {
                                    format!(
                                        "{label} traverses an unreadable or dangling symlink {}: {e}",
                                        candidate.display()
                                    )
                                })?;
                                let target = fs::read_link(&candidate).map_err(|e| {
                                    format!("cannot read {label} link {}: {e}", candidate.display())
                                })?;
                                let traced =
                                    resolve_path_components(&resolved.join(target), label, false)?;
                                if traced.path != canonical {
                                    return Err(format!(
                                        "{label} changed while resolving its symlinks"
                                    ));
                                }
                                symlink_aliases.extend(traced.symlink_aliases);
                                resolved = canonical;
                            } else {
                                leaf_is_symlink = false;
                                resolved = candidate;
                            }
                        }
                        Err(err) if allow_missing && err.kind() == ErrorKind::NotFound => {
                            if !resolved.as_os_str().is_empty() {
                                resolved = fs::canonicalize(&resolved).map_err(|e| {
                                    format!(
                                        "cannot canonicalize {label} ancestor {}: {e}",
                                        resolved.display()
                                    )
                                })?;
                            }
                            resolved.push(name);
                            still_exists = false;
                            leaf_is_symlink = false;
                        }
                        Err(err) => {
                            return Err(format!(
                                "cannot inspect {label} component {}: {err}",
                                candidate.display()
                            ));
                        }
                    }
                } else {
                    resolved.push(name);
                    leaf_is_symlink = false;
                }
            }
        }
    }

    if still_exists {
        resolved = fs::canonicalize(&resolved)
            .map_err(|e| format!("cannot canonicalize {label} {}: {e}", resolved.display()))?;
    }

    Ok(ResolvedPath {
        path: resolved,
        already_exists: still_exists,
        leaf_is_symlink,
        symlink_aliases,
    })
}

fn resolve_real_parent_and_leaf(
    path: &Path,
    label: &str,
    require_absolute: bool,
) -> Result<(PathBuf, PathBuf), String> {
    let file_name = validate_lexical_path(path, label, require_absolute)?;
    let raw_parent = if require_absolute {
        path.parent()
            .ok_or_else(|| format!("{label} has no parent directory: {}", path.display()))?
    } else {
        path.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    };
    let canonical_parent = inspect_real_dir_no_symlinks(raw_parent, &format!("{label} parent"))?;
    let canonical_child = canonical_parent.join(file_name);
    Ok((canonical_parent, canonical_child))
}

fn validate_lexical_path<'a>(
    path: &'a Path,
    label: &str,
    require_absolute: bool,
) -> Result<&'a OsStr, String> {
    let raw = path.as_os_str();
    if raw.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if contains_nul(raw) {
        return Err(format!("{label} must not contain NUL bytes"));
    }
    if require_absolute && !path.is_absolute() {
        return Err(format!("{label} must be absolute: {}", path.display()));
    }
    if ends_with_path_separator(raw) {
        return Err(format!(
            "{label} must not end with a path separator: {}",
            path.display()
        ));
    }
    reject_dot_and_parent_segments(path, label, require_absolute)?;
    require_normal_leaf(path, label)
}

fn inspect_real_dir_no_symlinks(path: &Path, label: &str) -> Result<PathBuf, String> {
    let abs = absolutize_path(path)?;
    let mut cursor = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(prefix) => cursor.push(prefix.as_os_str()),
            Component::RootDir => cursor.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!("{label} must not contain '..': {}", path.display()));
            }
            Component::Normal(name) => {
                cursor.push(name);
                let meta = fs::symlink_metadata(&cursor).map_err(|e| {
                    format!("cannot inspect {label} ancestor {}: {e}", cursor.display())
                })?;
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "{label} must not traverse a symlink: {}",
                        cursor.display()
                    ));
                }
                if !meta.file_type().is_dir() {
                    return Err(format!(
                        "{label} ancestor is not a directory: {}",
                        cursor.display()
                    ));
                }
            }
        }
    }
    let (_, canonical) = inspect_non_symlink_leaf(&cursor, path, label, true)?;
    Ok(canonical)
}

fn absolutize_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()
            .map_err(|e| format!("cannot read current directory: {e}"))?
            .join(path))
    }
}

fn is_filesystem_root(path: &Path) -> bool {
    path.parent().is_none()
}

// Staging filenames must never be destinations, even when the caller
// knows the process ID and the order in which the host publishes artifacts.
fn require_unreserved_output(path: &Path) -> Result<(), String> {
    if path.file_name().is_some_and(|leaf| {
        leaf.as_encoded_bytes()
            .starts_with(super::TEMP_PREFIX.as_bytes())
    }) {
        Err(format!(
            "output uses a reserved temporary name: {}",
            path.display()
        ))
    } else {
        Ok(())
    }
}

fn require_not_found(path: &Path, label: &str) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("{label} must not be a symlink: {}", path.display()))
        }
        Ok(_) => Err(format!(
            "{label} already exists (refusing to overwrite): {}",
            path.display()
        )),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot inspect {label} {}: {err}", path.display())),
    }
}

fn require_normal_leaf<'a>(path: &'a Path, label: &str) -> Result<&'a OsStr, String> {
    match path.components().next_back() {
        Some(Component::Normal(name)) if !name.is_empty() => Ok(name),
        _ => Err(format!(
            "{label} must end in a plain file or directory name: {}",
            path.display()
        )),
    }
}

fn reject_dot_and_parent_segments(
    path: &Path,
    label: &str,
    forbid_all_curdir: bool,
) -> Result<(), String> {
    let bytes = path.as_os_str().as_encoded_bytes();
    for (idx, segment) in bytes.split(|&b| b == b'/' || b == b'\\').enumerate() {
        if segment == b".." {
            return Err(format!("{label} must not contain '..': {}", path.display()));
        }
        if segment == b"." && (forbid_all_curdir || idx > 0) {
            return Err(format!("{label} must not contain '.': {}", path.display()));
        }
    }
    for (idx, comp) in path.components().enumerate() {
        match comp {
            Component::ParentDir => {
                return Err(format!("{label} must not contain '..': {}", path.display()));
            }
            Component::CurDir if forbid_all_curdir || idx > 0 => {
                return Err(format!("{label} must not contain '.': {}", path.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

fn ends_with_path_separator(os: &OsStr) -> bool {
    let bytes = os.as_encoded_bytes();
    matches!(bytes.last(), Some(b'/' | b'\\'))
}

fn contains_nul(os: &OsStr) -> bool {
    os.as_encoded_bytes().contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "psiv-bevy-boundary-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
    }

    #[test]
    fn mounted_pack_and_child_path_reject_invalid_inputs() {
        let root = unique_temp("pack-checks");
        let pack_dir = root.join("pack");
        let file_path = root.join("not-a-dir.txt");
        fs::create_dir_all(&pack_dir).unwrap();
        fs::write(&file_path, b"x").unwrap();

        assert!(MountedPack::open(Path::new(""), "pack").is_err());
        assert!(MountedPack::open(Path::new("a\0b"), "pack").is_err());
        assert!(MountedPack::open(Path::new("/"), "pack").is_err());
        assert!(MountedPack::open(&file_path, "pack").is_err());

        let pack = MountedPack::open(&pack_dir, "pack").unwrap();
        let boundary = PathBoundary::create_fresh_dir(
            pack,
            &root.join("fresh"),
            "scratch directory",
            "mounted pack",
        )
        .unwrap();
        assert!(boundary.child_path("valid").is_ok());
        for bad in ["", ".", "..", "../escape", "a/b", "a/", "a/.", "a\0b"] {
            assert!(
                boundary.child_path(bad).is_err(),
                "child_path must reject {bad:?}"
            );
        }

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_mount_root_overlap_for_both_sandbox_and_strict_boundaries() {
        use std::os::unix::fs::symlink;

        use crate::isolation::{IsolatedPaths, IsolatedRoot};

        let root = unique_temp("mount-alias");
        let real_pack = root.join("real-pack");
        let mount_parent = root.join("mount-parent");
        let outside = root.join("outside");
        fs::create_dir_all(&real_pack).unwrap();
        fs::create_dir_all(&mount_parent).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(real_pack.join("manifest.json"), b"{}").unwrap();

        let canonical_mount_parent = fs::canonicalize(&mount_parent).unwrap();
        let pack_link = canonical_mount_parent.join("pack-link");
        symlink(&real_pack, &pack_link).unwrap();

        let pack = MountedPack::open(&pack_link, "PSIV_RUNTIME_PACK").unwrap();
        assert!(pack.overlap_roots().contains(&pack_link));
        assert!(
            pack.reject_overlap(&canonical_mount_parent, "output", "pack")
                .is_err()
        );
        assert!(pack.reject_overlap(&pack_link, "output", "pack").is_err());
        assert!(
            pack.reject_overlap(&pack_link.join("sub"), "output", "pack")
                .is_err()
        );
        assert!(
            pack.reject_overlap(&fs::canonicalize(&outside).unwrap(), "output", "pack")
                .is_ok()
        );

        let receipt_in_mount = canonical_mount_parent.join("receipt.json");
        assert!(
            PathBoundary::open_strict_for_fresh_file(
                pack,
                &receipt_in_mount,
                "--receipt path",
                "receipt parent directory",
                "PSIV_RUNTIME_PACK",
            )
            .is_err()
        );
        assert!(!receipt_in_mount.exists());

        // Sandbox controls also refuse overlap with symlinked mount root without writing.
        assert!(IsolatedRoot::create(&pack_link, &canonical_mount_parent).is_err());
        assert!(IsolatedPaths::create(&pack_link, &canonical_mount_parent).is_err());
        assert!(IsolatedPaths::create(&pack_link, &pack_link.join("sub")).is_err());
        assert!(!real_pack.join("sub").exists());

        // Disjoint sibling succeeds even when the pack is mounted through a symlink.
        let disjoint = outside.join("clean-run");
        let paths = IsolatedPaths::create(&pack_link, &disjoint).unwrap();
        assert!(paths.verify_all_untouched().is_ok());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn strict_boundary_enforces_direct_children_private_saves_and_atomic_publish() {
        let root = unique_temp("strict-boundary");
        let pack_dir = root.join("pack");
        let out_dir = root.join("out");
        let save_dir = out_dir.join("saves");
        fs::create_dir_all(&pack_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&save_dir).unwrap();
        set_dir_private_mode(&out_dir).unwrap();
        set_dir_private_mode(&save_dir).unwrap();

        let canonical_out = fs::canonicalize(&out_dir).unwrap();
        let canonical_save = fs::canonicalize(&save_dir).unwrap();
        let receipt_path = canonical_out.join("receipt.json");
        let pack = MountedPack::open(&pack_dir, "PSIV_RUNTIME_PACK").unwrap();

        let (boundary, receipt_target) = PathBoundary::open_strict_for_fresh_file(
            pack,
            &receipt_path,
            "--receipt path",
            "receipt parent directory",
            "PSIV_RUNTIME_PACK",
        )
        .unwrap();
        assert_eq!(boundary.dir(), canonical_out.as_path());
        assert_eq!(receipt_target.path(), receipt_path.as_path());
        assert_eq!(
            boundary
                .validate_private_empty_child_dir(&canonical_save, "PSIV_SAVE_DIR")
                .unwrap(),
            canonical_save
        );

        let shot_path = canonical_out.join("frame.png");
        let shot_target = boundary
            .validate_fresh_canonical_child(&shot_path, "shot")
            .unwrap();
        shot_target.write_atomic_new(b"first-payload").unwrap();
        assert_eq!(fs::read(&shot_path).unwrap(), b"first-payload");
        // Second publish to the same validated target refuses to overwrite.
        assert!(shot_target.write_atomic_new(b"second-payload").is_err());
        assert_eq!(fs::read(&shot_path).unwrap(), b"first-payload");

        // Non-empty save dir is refused without touching the sentinel.
        let sentinel = canonical_save.join("slot_1.sram");
        fs::write(&sentinel, b"save-sentinel").unwrap();
        assert!(
            boundary
                .validate_private_empty_child_dir(&canonical_save, "PSIV_SAVE_DIR")
                .is_err()
        );
        assert_eq!(fs::read(&sentinel).unwrap(), b"save-sentinel");

        // Relative or outside targets are refused.
        assert!(
            boundary
                .validate_fresh_canonical_child(Path::new("rel.png"), "shot")
                .is_err()
        );
        assert!(
            boundary
                .validate_fresh_canonical_child(&root.join("outside.png"), "shot")
                .is_err()
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn open_private_empty_dir_enforces_empty_private_non_overlapping_dir() {
        let raw_root = unique_temp("private-empty-dir");
        fs::create_dir_all(&raw_root).unwrap();
        let root = fs::canonicalize(&raw_root).unwrap();
        let pack_dir = root.join("pack");
        let save_dir = root.join("saves");
        let file_path = root.join("plain.sram");
        fs::create_dir_all(&pack_dir).unwrap();
        fs::create_dir_all(&save_dir).unwrap();
        set_dir_private_mode(&save_dir).unwrap();
        fs::write(&file_path, b"sram").unwrap();

        let pack = MountedPack::open(&pack_dir, "pack").unwrap();
        let canonical_save = fs::canonicalize(&save_dir).unwrap();

        let bound =
            PathBoundary::open_private_empty_dir(pack.clone(), &save_dir, "save dir", "pack")
                .unwrap();
        assert_eq!(bound.dir(), canonical_save.as_path());

        // Overlapping pack, missing dir, plain file, and non-empty dir are refused.
        assert!(
            PathBoundary::open_private_empty_dir(pack.clone(), &pack_dir, "save dir", "pack")
                .is_err()
        );
        assert!(
            PathBoundary::open_private_empty_dir(
                pack.clone(),
                &root.join("missing"),
                "save dir",
                "pack"
            )
            .is_err()
        );
        assert!(
            PathBoundary::open_private_empty_dir(pack.clone(), &file_path, "save dir", "pack")
                .is_err()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            fs::set_permissions(&save_dir, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                PathBoundary::open_private_empty_dir(pack.clone(), &save_dir, "save dir", "pack")
                    .is_err()
            );
            set_dir_private_mode(&save_dir).unwrap();

            let link_dir = root.join("save-link");
            symlink(&save_dir, &link_dir).unwrap();
            assert!(
                PathBoundary::open_private_empty_dir(pack.clone(), &link_dir, "save dir", "pack")
                    .is_err()
            );
        }

        fs::write(save_dir.join("sentinel.sram"), b"keep").unwrap();
        assert!(PathBoundary::open_private_empty_dir(pack, &save_dir, "save dir", "pack").is_err());

        fs::remove_dir_all(&root).unwrap();
    }
}
