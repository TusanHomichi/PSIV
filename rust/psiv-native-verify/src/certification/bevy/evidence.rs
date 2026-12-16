//! Validate the host's on-disk capture evidence against the requested launch.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

use psiv_data::capture::DebugState;

use super::{
    BEVY_BACKEND_NAME, BEVY_LIVE_PLANES_PATH, BevyHostReceipt, ExecutionError, LaunchGroup,
    RETAIL_HEIGHT, RETAIL_WIDTH, ScheduleEntry, ValidatedBevyCapture, ValidatedBevyReceipt,
    ensure_direct_child, path_utf8, require_regular_non_symlink_file, validate_adapter,
    validate_sha256_hex,
};

// A linked development worktree has a shared build directory. Resolve
// just that link for the generated destination. User-supplied paths must
// already be free of links, as the host requires.
pub(crate) fn default_destination(
    root: &Path,
    pack: &Path,
    suggested: &Path,
) -> Result<PathBuf, String> {
    let build = root.join("build");
    let resolved = match fs::canonicalize(&build) {
        Ok(path) => path,
        Err(e) if e.kind() == ErrorKind::NotFound => build.clone(),
        Err(e) => return Err(format!("cannot resolve {}: {e}", build.display())),
    };
    let dir = resolved.join(suggested.strip_prefix(&build).map_err(|e| e.to_string())?);
    check_destination(&dir, pack).map_err(|e| e.to_string())?;
    Ok(dir)
}

pub(crate) fn check_destination(dir: &Path, pack: &Path) -> std::io::Result<()> {
    check_directory(dir)?;
    if dir.starts_with(pack) || pack.starts_with(dir) {
        return Err(std::io::Error::other(
            "receipt directory and runtime pack overlap",
        ));
    }
    Ok(())
}

/// Validate all components even when the last few directories are absent.
/// The pack may itself be a link into the private input cache.
pub(crate) fn receipt_directory(dir: &Path, pack: &Path) -> Result<PathBuf, ExecutionError> {
    let io = |error: std::io::Error| ExecutionError::Io {
        path: Some(dir.to_path_buf()),
        message: error.to_string(),
    };
    let dir = std::path::absolute(dir).map_err(io)?;
    let pack = pack.canonicalize().map_err(io)?;
    check_destination(&dir, &pack).map_err(io)?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir).map_err(io)?;
    check_destination(&dir, &pack).map_err(io)?;
    Ok(dir)
}

/// A submitted directory may already exist, but must be empty. Claim it
/// before checking for prior evidence so two simultaneous submissions cannot
/// both pass an empty-directory check and publish different verdicts.
pub(crate) struct ReceiptClaim {
    dir: PathBuf,
    owner: same_file::Handle,
    marker: PathBuf,
    marker_handle: same_file::Handle,
}

impl ReceiptClaim {
    pub(crate) const MARKER: &'static str = "bevy-capture-in-progress";

    fn handle(path: &Path) -> Result<same_file::Handle, String> {
        check_directory(path).map_err(|e| e.to_string())?;
        same_file::Handle::from_path(path).map_err(|e| {
            format!(
                "cannot identify Bevy receipt directory {}: {e}",
                path.display()
            )
        })
    }

    pub(crate) fn acquire(dir: &Path) -> Result<Self, String> {
        let owner = Self::handle(dir)?;
        let marker = dir.join(Self::MARKER);
        fs::create_dir(&marker)
            .map_err(|e| format!("cannot claim Bevy receipt directory {}: {e}", dir.display()))?;
        let marker_handle = Self::handle(&marker)?;
        let claim = Self {
            dir: dir.to_owned(),
            owner,
            marker,
            marker_handle,
        };
        claim.check()?;
        let inspect = |e| {
            format!(
                "cannot inspect Bevy receipt directory {}: {e}",
                dir.display()
            )
        };
        for entry in fs::read_dir(dir).map_err(inspect)? {
            if entry.map_err(inspect)?.path() != claim.marker {
                return Err(format!(
                    "receipt directory {} already exists and is not empty",
                    dir.display()
                ));
            }
        }
        Ok(claim)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.dir
    }

    /// Keep both directories open throughout the launch. A replacement
    /// can have the same name and contents, including a copied marker.
    pub(crate) fn check(&self) -> Result<(), String> {
        if Self::handle(&self.dir)? != self.owner
            || Self::handle(&self.marker)? != self.marker_handle
        {
            return Err(format!(
                "Bevy receipt directory changed during capture: {}",
                self.dir.display()
            ));
        }
        Ok(())
    }
}

impl Drop for ReceiptClaim {
    fn drop(&mut self) {
        if self.check().is_ok() {
            let _ = fs::remove_dir(&self.marker);
        }
    }
}

fn check_directory(dir: &Path) -> std::io::Result<()> {
    if !dir.is_absolute()
        || dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(std::io::Error::other(
            "receipt path must be absolute with no parent components",
        ));
    }
    for ancestor in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match ancestor.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(std::io::Error::other(format!(
                    "refusing symlink or non-directory in receipt path {}",
                    ancestor.display()
                )));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(super) fn check_schedule(
    dir: &Path,
    host_receipt: &Path,
    entries: &[ScheduleEntry],
) -> Result<(), String> {
    if entries.is_empty() {
        return Err("expected capture schedule must not be empty".into());
    }
    let mut paths = BTreeSet::new();
    ensure_direct_child(dir, host_receipt, "host receipt path")?;
    paths.insert(host_receipt);
    let mut previous = 0;
    for entry in entries {
        if entry.tick == 0 || entry.tick < previous {
            return Err("capture ticks must be positive and nondecreasing".into());
        }
        previous = entry.tick;
        for path in [&entry.shot, &entry.state] {
            ensure_direct_child(dir, path, "scheduled artifact")?;
            if !paths.insert(path.as_path()) {
                return Err(format!("duplicate artifact path {}", path.display()));
            }
        }
    }
    Ok(())
}

pub(crate) fn read_artifact(path: &Path, label: &str) -> Result<Vec<u8>, String> {
    crate::scan::Scan::Complete.read_artifact(path, label)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn read_artifact(self, path: &Path, label: &str) -> Result<Vec<u8>, String> {
        self.check()?;
        let expected = require_regular_non_symlink_file(path, label)?;
        let io_error = |error| format!("cannot read {label} {}: {error}", path.display());
        // The host can still have live descendants at the first validation.
        // Open nonblocking and check this handle before reading a single byte.
        let file = crate::run_root::open_input(path).map_err(io_error)?;
        let opened = file.metadata().map_err(io_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if opened.nlink() != 1
                || (expected.dev(), expected.ino()) != (opened.dev(), opened.ino())
            {
                return Err(format!("{label} changed while opening {}", path.display()));
            }
        }
        if !opened.is_file() || opened.len() != expected.len() {
            return Err(format!("{label} changed while opening {}", path.display()));
        }
        let mut bytes = Vec::new();
        self.reader(file)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        Ok(bytes)
    }
}

fn check_state(
    entry: &ScheduleEntry,
    actual: Option<&str>,
    on_title: bool,
) -> Result<Option<String>, String> {
    if on_title {
        if actual.is_some()
            || !matches!(entry.state.symlink_metadata(), Err(err) if err.kind() == ErrorKind::NotFound)
        {
            return Err("a title-only capture must omit the state artifact".into());
        }
        return Ok(None);
    }
    if actual != Some(path_utf8(&entry.state, "scheduled state path")?) {
        return Err(format!(
            "state path differs from schedule at tick {}",
            entry.tick
        ));
    }
    let bytes = read_artifact(&entry.state, "capture state artifact")?;
    let observed: DebugState = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "invalid capture state JSON {}: {error}",
            entry.state.display()
        )
    })?;
    if observed.tick != entry.tick {
        return Err(format!(
            "capture state tick {} != scheduled {}",
            observed.tick, entry.tick
        ));
    }
    Ok(Some(crate::sha256(&bytes)))
}

/// Check the actual schedule before reading any host output, and again
/// after all hosts, comparison helpers and their descendants have exited.
pub(crate) fn validate_launch(
    dir: &Path,
    host_receipt: &Path,
    group: &LaunchGroup,
) -> Result<ValidatedBevyReceipt, String> {
    check_directory(dir).map_err(|error| error.to_string())?;
    let schedule = read_artifact(&group.paths(dir).schedule, "capture schedule")?;
    if schedule != group.schedule_bytes(dir)? {
        return Err("capture schedule changed during verification".to_owned());
    }
    let mut verified = validate_bevy_host_receipt(dir, host_receipt, group)?;
    let mut digests = crate::sha256(&schedule);
    digests.push_str(&verified.evidence_sha256);
    verified.evidence_sha256 = crate::sha256(digests.as_bytes());
    Ok(verified)
}

/// Validate the host report and exact artifacts for a single scheduled launch.
/// State files identify the same tick as the PNG, except for a title-only
/// launch, where no session state dump exists.
pub fn validate_bevy_host_receipt(
    dir: &Path,
    host_receipt: &Path,
    group: &LaunchGroup,
) -> Result<ValidatedBevyReceipt, String> {
    check_directory(dir).map_err(|error| error.to_string())?;
    let entries = group.schedule_entries(dir);
    check_schedule(dir, host_receipt, &entries)?;
    let body = read_artifact(host_receipt, "host receipt")?;
    // Each digest contributes exactly 64 ASCII bytes. The first binds the
    // requested paths, ticks and presence of each state to the remaining list.
    let mut digests = crate::sha256(&body);
    let parsed: BevyHostReceipt = serde_json::from_slice(&body)
        .map_err(|error| format!("invalid Bevy host receipt JSON: {error}"))?;
    if parsed.source_save.is_some() {
        return Err("Bevy certification cannot start from a source save".to_owned());
    }
    if parsed.backend != BEVY_BACKEND_NAME || parsed.path != BEVY_LIVE_PLANES_PATH {
        return Err(format!(
            "unexpected Bevy host backend or display path {:?} / {:?}",
            parsed.backend, parsed.path
        ));
    }
    validate_adapter(&parsed.adapter)?;
    if parsed.captures.len() != entries.len() {
        return Err(format!(
            "Bevy host receipt captures count {} != scheduled {}",
            parsed.captures.len(),
            entries.len()
        ));
    }

    let on_title =
        group.env == super::super::types::validate_env_entries(super::super::plan::TITLE_ENV)?;
    let mut by_tick = BTreeMap::new();
    let mut captures = Vec::with_capacity(entries.len());
    for (actual, expected) in parsed.captures.into_iter().zip(entries) {
        if actual.tick != expected.tick
            || actual.shot != path_utf8(&expected.shot, "scheduled shot path")?
        {
            return Err(format!(
                "Bevy host capture differs from schedule at tick {}",
                expected.tick
            ));
        }
        let state_hash = check_state(&expected, actual.state.as_deref(), on_title)?;
        let state = state_hash.as_ref().map(|hash| {
            digests.push_str(hash);
            expected.state.clone()
        });
        validate_sha256_hex(&actual.rgb_sha256)?;
        let bytes = read_artifact(&expected.shot, "capture shot artifact")?;
        let pixels = native_pixels(&bytes, &expected.shot)?;
        if crate::sha256(&pixels) != actual.rgb_sha256 {
            return Err(format!(
                "capture shot RGB24 hash disagrees with receipt at tick {}",
                expected.tick
            ));
        }
        if let Some((previous_rgb, previous_state)) = by_tick.insert(
            expected.tick,
            (actual.rgb_sha256.clone(), state_hash.clone()),
        ) {
            if previous_rgb != actual.rgb_sha256 {
                return Err(format!(
                    "same-tick captures at tick {} have different RGB24 hashes",
                    expected.tick
                ));
            }
            if previous_state != state_hash {
                return Err(format!(
                    "same-tick captures at tick {} have different state files",
                    expected.tick
                ));
            }
        }
        let shot_file_sha256 = crate::sha256(&bytes);
        digests.push_str(&shot_file_sha256);
        captures.push(ValidatedBevyCapture {
            tick: actual.tick,
            shot: expected.shot,
            state,
            shot_file_sha256,
            rgb_sha256: actual.rgb_sha256,
        });
    }
    if parsed.readbacks != by_tick.len() as u64 {
        return Err(format!(
            "Bevy host receipt readbacks {} != expected unique ticks {}",
            parsed.readbacks,
            by_tick.len()
        ));
    }
    Ok(ValidatedBevyReceipt {
        evidence_sha256: crate::sha256(digests.as_bytes()),
        adapter: parsed.adapter,
        readbacks: parsed.readbacks,
        captures,
    })
}

fn native_pixels(bytes: &[u8], path: &Path) -> Result<Vec<u8>, String> {
    let invalid = |error| format!("cannot decode capture shot {}: {error}", path.display());
    // Refuse the wrong surface before allocating storage for the decoded image.
    let header = psiv_pack::png::parse_header(bytes).map_err(invalid)?;
    if (header.width, header.height) != (RETAIL_WIDTH as usize, RETAIL_HEIGHT as usize) {
        return Err(format!(
            "capture shot dimensions {}x{} != required {RETAIL_WIDTH}x{RETAIL_HEIGHT}",
            header.width, header.height
        ));
    }
    if header.colour != 2 || !header.trns.is_empty() {
        return Err("Bevy captures must be native RGB24 PNGs without transparency".into());
    }

    let image = psiv_pack::png::decode(bytes).map_err(invalid)?;
    Ok(image.pixels)
}

#[test]
fn the_host_cannot_reserve_pixels_before_dimension_validation() {
    let path = Path::new("shot.png");
    let mut image = psiv_pack::png::encode_rgb(1, 1, &[0; 3]).unwrap();
    // Valid RGB IHDR, impossible dimensions on a 64-bit target, one pixel of IDAT.
    let max = i32::MAX.to_be_bytes();
    image[16..20].copy_from_slice(&max);
    image[20..24].copy_from_slice(&max);
    image[29..33].copy_from_slice(&0x9bab_9c31_u32.to_be_bytes());
    let error = native_pixels(&image, path).unwrap_err();
    if usize::BITS == 64 {
        assert!(error.contains("dimensions"), "{error}");
    }

    let mut incomplete = psiv_pack::png::encode_rgb(320, 224, &vec![0; 320 * 224 * 3]).unwrap();
    native_pixels(&incomplete, path).unwrap();
    incomplete.truncate(incomplete.len() - 12);
    assert!(native_pixels(&incomplete, path).is_err());
}
