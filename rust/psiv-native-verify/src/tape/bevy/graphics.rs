//! Inspect each scheduled PNG under its independently derived name. Keep the
//! open directory identity so a later campaign probe cannot substitute it.

use std::{collections::BTreeSet, fs, path::Path};

use psiv_data::tape_replay::TapeReplayReport;
use same_file::Handle;

use super::{Directories, Directory};
use crate::certification::bevy::native_pixels;
use crate::scan::Scan;

pub(super) struct Shots {
    dir: Directory,
    names: BTreeSet<String>,
}

impl Shots {
    pub(super) fn check(&self, scan: Scan<'_>) -> Result<(), String> {
        self.dir.check()?;
        let mut count = 0;
        for entry in fs::read_dir(&self.dir.path).map_err(|e| e.to_string())? {
            scan.check()?;
            let item = entry.map_err(|e| e.to_string())?;
            if !item
                .file_name()
                .to_str()
                .is_some_and(|s| self.names.contains(s))
            {
                return Err("unrequested file in the observations directory".into());
            }
            count += 1;
        }
        if count != self.names.len() {
            return Err("missing file in the observations directory".into());
        }
        Ok(())
    }
}

pub(super) fn require_absent(native: &Path) -> Result<(), String> {
    match fs::symlink_metadata(native.join("observations")) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot inspect observation output: {err}")),
        Ok(_) => Err("unexpected observation directory during state-only replay".into()),
    }
}

/// The portable verdict has already bound every row to the preflight request,
/// including its label, completed tick and whether an image is required.
/// Never use a host-supplied path to locate an image.
pub(super) fn verify(
    dirs: &Directories,
    report: &TapeReplayReport,
    scan: Scan<'_>,
    mut read: impl FnMut(&str, Option<&str>) -> Result<Vec<u8>, String>,
) -> Result<Option<Shots>, String> {
    let native = &dirs.native.path;
    let Some(graphics) = &report.graphics else {
        require_absent(native)?;
        return Ok(None);
    };
    let path = native.join("observations");
    if !path
        .symlink_metadata()
        .map_err(|e| format!("missing observation directory: {e}"))?
        .is_dir()
    {
        return Err("observations must be a real directory".into());
    }
    let owner = Handle::from_path(&path).map_err(|e| e.to_string())?;
    let dir = Directory { path, owner };
    let mut names = BTreeSet::new();
    dir.check()?;
    let canonical = dir
        .path
        .canonicalize()
        .map_err(|e| format!("cannot canonicalize observation directory: {e}"))?;
    if Handle::from_path(&canonical).map_err(|e| e.to_string())? != dir.owner {
        return Err("observations directory changed identity".into());
    }
    let mut captures = graphics.captures.iter();
    for row in report
        .observations
        .iter()
        .flatten()
        .filter(|row| row.capture.is_some())
    {
        scan.check()?;
        let entry = captures.next().ok_or("missing capture entry")?;
        let name = format!("{}.png", row.label);
        let canonical_shot = canonical.join(&name);
        // The host publishes paths below its canonical output root. Match the
        // canonical path as an exact string; component equality would accept
        // redundant separators or `.` segments in the reported path.
        if canonical_shot.to_str() != Some(entry.shot.as_str()) || !names.insert(name.clone()) {
            return Err(format!("wrong path or repeated observation {}", row.label));
        }
        let bytes = read(
            &format!("native/observations/{name}"),
            row.capture_file_sha256.as_deref(),
        )?;
        if scan.sha256_bytes(&native_pixels(&bytes, &canonical_shot)?)? != entry.rgb_sha256 {
            return Err(format!("RGB24 hash differs for observation {}", row.label));
        }
    }
    if captures.next().is_some() {
        return Err("unrequested capture entry".into());
    }
    let shots = Shots { dir, names };
    shots.check(scan)?;
    Ok(Some(shots))
}
