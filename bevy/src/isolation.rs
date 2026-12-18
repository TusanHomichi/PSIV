//! Pack and scratch-directory isolation for offscreen Bevy hosts.
//!
//! The host checks input ownership and output paths. The shared
//! `kit_io` writer creates private directories and publishes
//! complete files. Isolation here:
//! - requires an explicit mounted pack directory (no implicit repo/user search),
//! - shares one typed path boundary ([`MountedPack`], [`PathBoundary`],
//!   [`FreshFileTarget`]) across sandbox controls and scheduled capture,
//! - refuses paths overlapping any mounted pack (including symlinked mount
//!   roots), pre-existing paths, or symlink surprises before any filesystem
//!   write,
//! - creates fresh scratch directories with `0700` mode
//!   on Unix and re-verifies canonical disjointness after creation,
//! - hashes the mounted pack tree before and after runs,
//! - supports multi-slot read-only seeding with full SHA-256 verification.

mod boundary;
mod save;

pub(crate) use save::SaveInput;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use psiv_core::RETAIL_SLOT_COUNT;
use sha2::{Digest, Sha256};

pub use boundary::{FreshFileTarget, MountedPack, PathBoundary};
pub(crate) use boundary::{path_utf8, paths_overlap};
/// Computes lowercase hex SHA-256 for `bytes`.
pub use psiv_pack::rom::sha256 as sha256_hex;

/// One read-only source save file copied into an isolated run directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeededSlot {
    pub slot: usize,
    pub source: PathBuf,
    pub dest: PathBuf,
    pub sha256: String,
}

/// Validated fresh parent scratch directory for multi-run orchestrators
/// (`verify-all`, `save-continue`, `fast-vs-dense`, negative controls).
#[derive(Debug, Clone)]
pub struct IsolatedRoot {
    boundary: PathBoundary,
}

impl IsolatedRoot {
    /// Validates `pack_dir`, checks that `scratch_root` is disjoint from the
    /// pack (including symlinked mount aliases), does not already exist, and
    /// contains no symlink surprises, then creates `scratch_root` (`0700` on
    /// Unix) and records the pack tree hash.
    ///
    /// # Errors
    ///
    /// Returns an error before any write if `pack_dir` is invalid, if
    /// `scratch_root` overlaps `pack_dir`, already exists, or hits a symlink
    /// surprise, or if directory creation or pack hashing fails.
    pub fn create(pack_dir: &Path, scratch_root: &Path) -> Result<Self, String> {
        let boundary = create_isolated_boundary(pack_dir, scratch_root)?;
        Ok(Self { boundary })
    }

    #[must_use]
    pub fn pack_dir(&self) -> &Path {
        self.boundary.pack().canonical()
    }

    #[must_use]
    pub fn root_dir(&self) -> &Path {
        self.boundary.dir()
    }

    #[must_use]
    pub fn pack_sha256(&self) -> &str {
        self.boundary.pack().sha256()
    }

    /// Resolves a single plain subdirectory name strictly inside [`Self::root_dir`].
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is empty or contains NUL bytes, path
    /// separators, `.`, or `..`.
    pub fn child_path(&self, name: &str) -> Result<PathBuf, String> {
        self.boundary.child_path(name)
    }

    /// Re-hashes the mounted pack tree and verifies it stayed bit-identical.
    ///
    /// # Errors
    ///
    /// Returns an error if the pack cannot be read or its tree hash changed.
    pub fn verify_pack_untouched(&self) -> Result<(), String> {
        self.boundary.pack().verify_untouched()
    }
}

/// Validated isolated run paths created inside a fresh scratch directory.
#[derive(Debug, Clone)]
pub struct IsolatedPaths {
    boundary: PathBoundary,
    base_save_root: PathBuf,
    save_dir: PathBuf,
    seeded_sources: BTreeMap<usize, SeededSlot>,
}

impl IsolatedPaths {
    /// Validates `pack_dir`, checks that `scratch_dir` does not overlap the
    /// pack (including symlinked mount aliases), does not already exist, and
    /// has no symlink surprises, then creates `scratch_dir` and
    /// `scratch_dir/saves` (`0700` on Unix) and hashes the pack.
    ///
    /// # Errors
    ///
    /// Returns an error before any write if `pack_dir` is missing or not a
    /// directory, if `scratch_dir` already exists, hits a symlink surprise, or
    /// overlaps `pack_dir`.
    pub fn create(pack_dir: &Path, scratch_dir: &Path) -> Result<Self, String> {
        let boundary = create_isolated_boundary(pack_dir, scratch_dir)?;
        let save_dir = boundary.create_private_child_dir("saves")?;
        Ok(Self {
            boundary,
            base_save_root: save_dir.clone(),
            save_dir,
            seeded_sources: BTreeMap::new(),
        })
    }

    pub(crate) fn create_seeded(
        pack_dir: &Path,
        scratch_dir: &Path,
        seed: Option<&Path>,
    ) -> Result<Self, String> {
        Self::create_seeded_for_overlay(
            pack_dir,
            scratch_dir,
            seed,
            &psiv_data::PackOverlay::base(pack_dir),
        )
    }

    /// Validates `pack_dir` and optional `seed` before creating `scratch_dir`,
    /// then isolates saves into `<scratch>/saves/mods/<profile>/` with
    /// `mod_profile.json` whenever [`psiv_data::mods::SavePlacement`] requires
    /// a profile directory.
    pub(crate) fn create_seeded_for_overlay(
        pack_dir: &Path,
        scratch_dir: &Path,
        seed: Option<&Path>,
        overlay: &psiv_data::PackOverlay,
    ) -> Result<Self, String> {
        let input = seed.map(Self::read_seed).transpose()?;
        let mut paths = Self::create(pack_dir, scratch_dir)?;
        let placement = psiv_data::mods::SavePlacement::of(overlay, &paths.save_dir);
        if placement.dir != paths.save_dir {
            paths.prepare_profile_save_dir(&placement)?;
            paths.save_dir = placement.dir;
        }
        if let Some((source, bytes)) = input {
            paths.copy_seed(source, &bytes, 0)?;
        }
        Ok(paths)
    }

    fn prepare_profile_save_dir(
        &self,
        placement: &psiv_data::mods::SavePlacement,
    ) -> Result<(), String> {
        let rel = placement
            .dir
            .strip_prefix(&self.base_save_root)
            .map_err(|_| {
                format!(
                    "mod save profile {} escaped isolated save root {}",
                    placement.dir.display(),
                    self.base_save_root.display()
                )
            })?;
        let mut cursor = self.base_save_root.clone();
        for comp in rel.components() {
            let Component::Normal(segment) = comp else {
                return Err(format!(
                    "invalid mod save profile component in {}",
                    placement.dir.display()
                ));
            };
            cursor.push(segment);
            match fs::symlink_metadata(&cursor) {
                Ok(meta) if meta.file_type().is_dir() && !meta.file_type().is_symlink() => {}
                Ok(_) => {
                    return Err(format!(
                        "unexpected non-directory entry in mod save path: {}",
                        cursor.display()
                    ));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    kit_io::create_private_dir(&cursor).map_err(|e| {
                        format!(
                            "cannot create private mod save dir {}: {e}",
                            cursor.display()
                        )
                    })?;
                }
                Err(err) => {
                    return Err(format!(
                        "cannot inspect mod save dir {}: {err}",
                        cursor.display()
                    ));
                }
            }
        }
        let canonical = fs::canonicalize(&placement.dir).map_err(|e| {
            format!(
                "cannot inspect mod save dir {}: {e}",
                placement.dir.display()
            )
        })?;
        if canonical != placement.dir {
            return Err(format!(
                "mod save directory resolved unexpectedly from {} to {}",
                placement.dir.display(),
                canonical.display()
            ));
        }
        self.boundary
            .pack()
            .reject_overlap(&canonical, "mod save directory", "mounted pack")?;
        if let Some(profile) = &placement.profile {
            profile.write_to_dir(&canonical).map_err(|e| {
                format!("cannot write mod save profile {}: {e}", canonical.display())
            })?;
        }
        Ok(())
    }

    /// Validate the exact input before creating a CONTINUE scratch directory.
    /// Other reader controls deliberately stage bad saves to test refusal at Title.
    pub(crate) fn create_for_continue(
        pack: &Path,
        scratch: &Path,
        source: &Path,
        slot: usize,
    ) -> Result<Self, String> {
        let (source, bytes) = Self::read_seed(source)?;
        let (index, save) = psiv_campaign::verify_continue::read_slot(&bytes)?;
        if index != slot {
            return Err(format!(
                "expected CONTINUE slot {slot}, source records {index}"
            ));
        }
        save.decode()
            .map_err(|e| format!("cannot decode CONTINUE source slot {slot}: {e}"))?;
        let mut paths = Self::create(pack, scratch)?;
        paths.copy_seed(source, &bytes, slot)?;
        Ok(paths)
    }

    fn read_seed(source: &Path) -> Result<(PathBuf, Vec<u8>), String> {
        let bytes = read_regular_non_symlink_bytes(source, "seed slot")?;
        let source = fs::canonicalize(source)
            .map_err(|e| format!("cannot canonicalize seed slot {}: {e}", source.display()))?;
        Ok((source, bytes))
    }

    /// Copies a source save file into `scratch/saves/slot_<slot+1>.sram` without
    /// modifying the source, and tracks every seeded slot's source SHA-256 for
    /// post-run verification.
    ///
    /// # Errors
    ///
    /// Returns an error if `slot >= RETAIL_SLOT_COUNT`, `slot` was already seeded,
    /// `source` is a symlink, missing, not a regular file, or inside `scratch_dir`,
    /// or if reading or writing fails.
    pub fn seed_slot(&mut self, source: &Path, slot: usize) -> Result<PathBuf, String> {
        if slot >= RETAIL_SLOT_COUNT {
            return Err(format!(
                "save slot index {slot} out of range (0..{RETAIL_SLOT_COUNT})"
            ));
        }
        if self.seeded_sources.contains_key(&slot) {
            return Err(format!(
                "save slot {slot} was already seeded in {}",
                self.save_dir.display()
            ));
        }
        let (source, bytes) = Self::read_seed(source)?;
        self.copy_seed(source, &bytes, slot)
    }

    fn copy_seed(
        &mut self,
        canonical_source: PathBuf,
        bytes: &[u8],
        slot: usize,
    ) -> Result<PathBuf, String> {
        if canonical_source.starts_with(self.scratch_dir()) {
            return Err(format!(
                "seed slot source {} must be outside scratch directory {}",
                canonical_source.display(),
                self.scratch_dir().display()
            ));
        }
        let digest = sha256_hex(bytes);
        let dest = self.save_dir.join(format!("slot_{}.sram", slot + 1));
        write_new_file(&dest, bytes)?;
        self.seeded_sources.insert(
            slot,
            SeededSlot {
                slot,
                source: canonical_source,
                dest: dest.clone(),
                sha256: digest,
            },
        );
        Ok(dest)
    }

    /// Verifies that every seeded source file remained bit-identical on disk.
    ///
    /// # Errors
    ///
    /// Returns an error if any seeded source disappeared, became a symlink, or
    /// changed its SHA-256.
    pub fn verify_seed_untouched(&self) -> Result<(), String> {
        for seeded in self.seeded_sources.values() {
            let label = format!("seeded source for slot {}", seeded.slot);
            let bytes = read_regular_non_symlink_bytes(&seeded.source, &label)?;
            let actual = sha256_hex(&bytes);
            if actual != seeded.sha256 {
                return Err(format!(
                    "seeded source for slot {} ({}) was modified: expected sha256 {}, got {actual}",
                    seeded.slot,
                    seeded.source.display(),
                    seeded.sha256
                ));
            }
        }
        Ok(())
    }

    /// Re-hashes the mounted pack tree and verifies it stayed bit-identical.
    ///
    /// # Errors
    ///
    /// Returns an error if the pack cannot be read or its tree hash changed.
    pub fn verify_pack_untouched(&self) -> Result<(), String> {
        self.boundary.pack().verify_untouched()
    }

    /// Verifies both the mounted pack tree and every seeded slot source remained
    /// bit-identical on disk.
    ///
    /// # Errors
    ///
    /// Returns an error if either the pack tree or any seeded source changed.
    pub fn verify_all_untouched(&self) -> Result<(), String> {
        self.verify_pack_untouched()?;
        self.verify_seed_untouched()?;
        Ok(())
    }

    #[must_use]
    pub fn pack_dir(&self) -> &Path {
        self.boundary.pack().canonical()
    }

    #[must_use]
    pub fn pack_sha256(&self) -> &str {
        self.boundary.pack().sha256()
    }

    #[must_use]
    pub fn scratch_dir(&self) -> &Path {
        self.boundary.dir()
    }

    #[must_use]
    pub fn save_dir(&self) -> &Path {
        &self.save_dir
    }

    #[must_use]
    pub(crate) fn base_save_root(&self) -> &Path {
        &self.base_save_root
    }

    #[must_use]
    pub(crate) fn with_save_dir(&self, save_dir: PathBuf) -> Self {
        let mut cloned = self.clone();
        cloned.save_dir = save_dir;
        cloned
    }

    pub(crate) fn prepare_save_dir_for_overlay(
        &self,
        overlay: &psiv_data::PackOverlay,
    ) -> Result<(PathBuf, Option<psiv_shell::save_dir::SaveProfileNotice>), String> {
        let placement = psiv_data::mods::SavePlacement::of(overlay, &self.base_save_root);
        let notice = psiv_shell::save_dir::save_notice(
            overlay,
            &placement,
            &placement.dir,
            Some(&self.base_save_root),
        );
        if placement.dir != self.base_save_root {
            self.prepare_profile_save_dir(&placement)?;
        }
        Ok((placement.dir, notice))
    }

    /// Returns slot 0's seeded SHA-256 (or the first seeded slot if slot 0 was
    /// not seeded).
    #[must_use]
    pub fn seeded_sha256(&self) -> Option<&str> {
        self.seeded_sources
            .get(&0)
            .or_else(|| self.seeded_sources.values().next())
            .map(|entry| entry.sha256.as_str())
    }

    /// Returns the recorded source SHA-256 for a specific seeded `slot`.
    #[must_use]
    pub fn seeded_slot_sha256(&self, slot: usize) -> Option<&str> {
        self.seeded_sources
            .get(&slot)
            .map(|entry| entry.sha256.as_str())
    }

    /// Returns every seeded slot tracked by this run, keyed by zero-based slot.
    #[must_use]
    pub fn seeded_slots(&self) -> &BTreeMap<usize, SeededSlot> {
        &self.seeded_sources
    }
}

/// Atomically publishes `bytes` to a brand-new regular file at `path` via a
/// unique sibling temporary file plus `hard_link` + `unlink`.
///
/// Never replaces an existing file, directory, or symlink (live or dangling),
/// never traverses symlink ancestors, refuses filesystem root parents, and
/// cleans up any temporary file on failure.
///
/// # Errors
///
/// Returns an error if `path` fails lexical or symlink-ancestor checks, has a
/// filesystem root parent, already exists, or cannot be staged and published
/// atomically.
pub fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let (_, target) = boundary::resolve_fresh_output_target(path)?;
    publish(&target, bytes)
}

fn publish(target: &Path, bytes: &[u8]) -> Result<(), String> {
    kit_io::publish_new(target, bytes).map_err(|e| {
        format!(
            "cannot atomically publish output file {}: {e}",
            target.display()
        )
    })
}

/// Reads an existing regular non-symlink file, re-verifying file type and Unix
/// `(dev, ino)` identity on the opened descriptor before reading.
pub(crate) fn read_regular_non_symlink_bytes(path: &Path, label: &str) -> Result<Vec<u8>, String> {
    read_bounded_input(path, label, u64::MAX)
}

pub(crate) fn read_bounded_input(
    path: &Path,
    label: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let pre_meta = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot inspect {label} ({}): {e}", path.display()))?;
    if pre_meta.file_type().is_symlink() || !pre_meta.file_type().is_file() {
        return Err(format!(
            "{label} ({}) is not a regular non-symlink file",
            path.display()
        ));
    }
    let file =
        File::open(path).map_err(|e| format!("cannot open {label} ({}): {e}", path.display()))?;
    let open_meta = file
        .metadata()
        .map_err(|e| format!("cannot stat open {label} ({}): {e}", path.display()))?;
    if !open_meta.file_type().is_file() {
        return Err(format!(
            "{label} ({}) is not a regular file",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (open_meta.dev(), open_meta.ino()) != (pre_meta.dev(), pre_meta.ino()) {
            return Err(format!(
                "{label} ({}) changed identity while opening",
                path.display()
            ));
        }
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read {label} ({}): {e}", path.display()))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("{label} exceeds {max_bytes} bytes"));
    }
    Ok(bytes)
}

pub(crate) fn read_regular_non_symlink_string(path: &Path, label: &str) -> Result<String, String> {
    let bytes = read_regular_non_symlink_bytes(path, label)?;
    String::from_utf8(bytes)
        .map_err(|e| format!("cannot read {label} ({}) as UTF-8: {e}", path.display()))
}

/// Computes a deterministic SHA-256 digest covering all relative paths, types,
/// lengths, and file contents beneath `root`.
///
/// # Errors
///
/// Returns an error if `root` is not a readable directory, contains a symlink
/// directory cycle or a link outside the pack, or a file cannot be read.
pub fn hash_directory_tree(root: &Path) -> Result<String, String> {
    let canonical_root = fs::canonicalize(root)
        .map_err(|e| format!("cannot canonicalize directory {}: {e}", root.display()))?;
    if !canonical_root.is_dir() {
        return Err(format!(
            "path is not a directory: {}",
            canonical_root.display()
        ));
    }
    let mut hasher = Sha256::new();
    let mut visited_dirs = BTreeSet::new();
    visited_dirs.insert(canonical_root.clone());
    hash_dir_recursive(
        &canonical_root,
        &canonical_root,
        &mut visited_dirs,
        &mut hasher,
    )?;
    Ok(psiv_pack::png::hex(&hasher.finalize()))
}

/// Sets `0o700` permissions on a newly created directory on Unix platforms.
///
/// # Errors
///
/// Returns an error if permissions cannot be updated on Unix.
pub fn set_dir_private_mode(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot set 0700 permissions on {}: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn create_isolated_boundary(pack_dir: &Path, scratch_dir: &Path) -> Result<PathBoundary, String> {
    let pack = MountedPack::open(pack_dir, "pack directory")?;
    PathBoundary::create_fresh_dir(pack, scratch_dir, "scratch directory", "mounted pack")
}

fn hash_dir_recursive(
    root: &Path,
    dir: &Path,
    visited_dirs: &mut BTreeSet<PathBuf>,
    hasher: &mut Sha256,
) -> Result<(), String> {
    let mut entries: Vec<(std::ffi::OsString, PathBuf)> = fs::read_dir(dir)
        .map_err(|e| format!("cannot read directory {}: {e}", dir.display()))?
        .map(|res| {
            let entry =
                res.map_err(|e| format!("cannot read directory entry in {}: {e}", dir.display()))?;
            Ok((entry.file_name(), entry.path()))
        })
        .collect::<Result<Vec<_>, String>>()?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (_, path) in entries {
        let rel = path.strip_prefix(root).map_err(|e| {
            format!(
                "path {} escaped root {}: {e}",
                path.display(),
                root.display()
            )
        })?;
        // The mount itself may be a symlink. An entry below it must stay
        // inside that mount, including before any output directory exists.
        let mut meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot stat pack entry {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            let target = fs::canonicalize(&path)
                .map_err(|e| format!("cannot resolve pack entry {}: {e}", path.display()))?;
            if !target.starts_with(root) {
                return Err(format!("symlink leaves mounted pack: {}", path.display()));
            }
            meta = fs::metadata(&target)
                .map_err(|e| format!("cannot stat pack entry {}: {e}", path.display()))?;
        }
        if meta.is_dir() {
            let canon = fs::canonicalize(&path)
                .map_err(|e| format!("cannot canonicalize pack subdir {}: {e}", path.display()))?;
            if !visited_dirs.insert(canon) {
                return Err(format!(
                    "symlink directory cycle detected inside {}",
                    path.display()
                ));
            }
            hasher.update(b"D\0");
            hash_relative_path(hasher, rel);
            hasher.update(b"\0");
            hash_dir_recursive(root, &path, visited_dirs, hasher)?;
        } else if meta.is_file() {
            let bytes = fs::read(&path)
                .map_err(|e| format!("cannot read pack file {}: {e}", path.display()))?;
            hasher.update(b"F\0");
            hash_relative_path(hasher, rel);
            hasher.update(b"\0");
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        } else {
            return Err(format!(
                "unsupported non-file entry in mounted pack: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn hash_relative_path(hasher: &mut Sha256, rel: &Path) {
    for (idx, comp) in rel.components().enumerate() {
        if idx > 0 {
            hasher.update(b"/");
        }
        hasher.update(comp.as_os_str().as_encoded_bytes());
    }
}

fn verify_pack_hash(pack_dir: &Path, expected: &str, label: &str) -> Result<(), String> {
    let actual = hash_directory_tree(pack_dir)?;
    if actual != expected {
        return Err(format!(
            "{label} {} was modified during run: expected sha256 {expected}, got {actual}",
            pack_dir.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "psiv-bevy-isolation-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
    }

    #[test]
    fn refuses_missing_pack_overlapping_scratch_and_existing_scratch() {
        let root = unique_temp("guards");
        let pack = root.join("pack");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("manifest.json"), b"{}").unwrap();

        assert!(IsolatedPaths::create(Path::new(""), &root.join("out")).is_err());
        assert!(IsolatedPaths::create(&root.join("missing"), &root.join("out")).is_err());

        // Inside pack -> refused without creating directory.
        let inside = pack.join("scratch");
        assert!(IsolatedPaths::create(&pack, &inside).is_err());
        assert!(!inside.exists());

        // Exact pack path -> refused.
        assert!(IsolatedPaths::create(&pack, &pack).is_err());

        // Parent containing pack -> refused.
        assert!(IsolatedPaths::create(&pack, &root).is_err());

        // Traversal through non-existent component -> refused.
        let tricky = root.join("missing-mid").join("..").join("pack").join("sub");
        assert!(IsolatedPaths::create(&pack, &tricky).is_err());

        // Fresh disjoint scratch -> succeeds with private permissions and pack hash.
        let fresh = root.join("fresh");
        let paths = IsolatedPaths::create(&pack, &fresh).unwrap();
        assert!(paths.save_dir().is_dir());
        assert!(paths.verify_all_untouched().is_ok());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(paths.scratch_dir())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700);
            let save_mode = fs::metadata(paths.save_dir()).unwrap().permissions().mode() & 0o777;
            assert_eq!(save_mode, 0o700);
        }

        // Reusing existing scratch -> refused without disturbing sentinel.
        let sentinel = fresh.join("sentinel.txt");
        fs::write(&sentinel, b"keep-me").unwrap();
        assert!(IsolatedPaths::create(&pack, &fresh).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep-me");

        // Negative control: mutating the mounted pack is caught by verify_pack_untouched.
        fs::write(pack.join("manifest.json"), b"{\"mutated\":true}").unwrap();
        assert!(paths.verify_pack_untouched().is_err());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn seed_slot_copies_without_mutating_source_and_tracks_all_slots() {
        let root = unique_temp("seed-multi");
        let pack = root.join("pack");
        let source0 = root.join("source0.sram");
        let source1 = root.join("source1.sram");
        fs::create_dir_all(&pack).unwrap();
        fs::write(&source0, b"synthetic-slot-0").unwrap();
        fs::write(&source1, b"synthetic-slot-1").unwrap();

        let mut paths = IsolatedPaths::create(&pack, &root.join("run")).unwrap();
        let copied0 = paths.seed_slot(&source0, 0).unwrap();
        let copied1 = paths.seed_slot(&source1, 1).unwrap();
        assert_eq!(copied0, paths.save_dir().join("slot_1.sram"));
        assert_eq!(copied1, paths.save_dir().join("slot_2.sram"));
        assert_eq!(fs::read(&copied0).unwrap(), b"synthetic-slot-0");
        assert_eq!(fs::read(&copied1).unwrap(), b"synthetic-slot-1");
        assert_eq!(paths.seeded_slots().len(), 2);
        assert!(paths.seeded_slot_sha256(0).is_some());
        assert!(paths.seeded_slot_sha256(1).is_some());
        assert!(paths.verify_seed_untouched().is_ok());

        // Re-seeding an already-seeded slot is refused so prior tracking cannot be dropped.
        assert!(paths.seed_slot(&source1, 0).is_err());
        // Out-of-range slot is refused.
        assert!(paths.seed_slot(&source0, RETAIL_SLOT_COUNT).is_err());

        // Negative control: mutating slot 0 AFTER seeding slot 1 MUST STILL BE CAUGHT!
        fs::write(&source0, b"mutated-slot-0").unwrap();
        assert!(paths.verify_seed_untouched().is_err());

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_surprises_and_dangling_symlinks_before_writes() {
        use std::os::unix::fs::symlink;

        let root = unique_temp("symlinks");
        let pack = root.join("pack");
        let outside = root.join("outside-target");
        fs::create_dir_all(&pack).unwrap();
        fs::create_dir_all(&outside).unwrap();

        // Dangling symlink at scratch target -> refused.
        let dangling = root.join("dangling");
        symlink(root.join("never-existed"), &dangling).unwrap();
        assert!(IsolatedPaths::create(&pack, &dangling).is_err());
        assert!(IsolatedRoot::create(&pack, &dangling).is_err());

        // Live symlink pointing to an outside dir -> refused.
        let live_link = root.join("live-link");
        symlink(&outside, &live_link).unwrap();
        assert!(IsolatedPaths::create(&pack, &live_link).is_err());
        assert!(IsolatedRoot::create(&pack, &live_link).is_err());

        // Symlink pointing into pack -> sub-dir through symlink refused without creating anything.
        let pack_link = root.join("pack-link");
        symlink(&pack, &pack_link).unwrap();
        let escape = pack_link.join("illegal-sub");
        assert!(IsolatedPaths::create(&pack, &escape).is_err());
        assert!(IsolatedRoot::create(&pack, &escape).is_err());
        assert!(!pack.join("illegal-sub").exists());

        // Symlink seed source -> refused.
        let real_src = root.join("real.sram");
        fs::write(&real_src, b"slot-bytes").unwrap();
        let link_src = root.join("link.sram");
        symlink(&real_src, &link_src).unwrap();
        let mut paths = IsolatedPaths::create(&pack, &root.join("valid-run")).unwrap();
        assert!(paths.seed_slot(&link_src, 0).is_err());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn isolated_root_validates_children_and_detects_pack_mutation() {
        let root_tmp = unique_temp("iso-root");
        let pack = root_tmp.join("pack");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("data.txt"), b"original").unwrap();

        // Refuses overlap before creating dir.
        assert!(IsolatedRoot::create(&pack, &pack.join("sub")).is_err());
        assert!(!pack.join("sub").exists());

        let suite_root = IsolatedRoot::create(&pack, &root_tmp.join("suite")).unwrap();
        assert!(suite_root.child_path("writer").is_ok());
        assert!(suite_root.child_path("../escape").is_err());
        assert!(suite_root.child_path("a/b").is_err());
        assert!(suite_root.child_path("").is_err());
        assert!(suite_root.verify_pack_untouched().is_ok());

        fs::write(pack.join("data.txt"), b"tampered").unwrap();
        assert!(suite_root.verify_pack_untouched().is_err());

        fs::remove_dir_all(&root_tmp).unwrap();
    }

    #[test]
    fn sha256_hex_reuses_psiv_pack_digest_api() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(sha256_hex(b"psiv"), psiv_pack::rom::sha256(b"psiv"));
    }
}
