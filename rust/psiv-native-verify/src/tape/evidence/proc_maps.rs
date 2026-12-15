//! Linux `/proc/<pid>/maps` extension-mapping probe and preflight join.
//!
//! Ports `mapped_extension`, `mapped_extension_in_process_tree`, and the
//! `mapped_library_matches_preflight` check from `tools/verify_native_tape.py`.
//! All probes accept an explicit `proc_root` for hermetic testing.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::format_utc_iso;
use super::identity::FileIdentity;

/// Observed Linux `/proc/<pid>/maps` record proving which extension library
/// inode a Godot process actually mapped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappedExtension {
    pub pid: u32,
    pub path: String,
    pub device_in_proc_maps: String,
    pub inode: u64,
    pub segment: String,
    pub observed_at_utc: String,
}

/// Parse `/proc/<pid>/maps` text for an exact pathname match against `library`.
///
/// Matches Python's `line.split(maxsplit=5)` semantics so paths containing
/// spaces match accurately while `(deleted)` mappings and malformed lines fail
/// closed.
#[must_use]
pub fn parse_mapped_extension_from_maps(
    pid: u32,
    maps_text: &str,
    library: &Path,
    observed_at_utc: String,
) -> Option<MappedExtension> {
    let wanted = library.to_str()?;
    for line in maps_text.lines() {
        let Some((segment, _perms, _offset, device, inode_str, pathname)) =
            split_proc_maps_line(line)
        else {
            continue;
        };
        if pathname != wanted {
            continue;
        }
        let Ok(inode) = inode_str.parse::<u64>() else {
            continue;
        };
        return Some(MappedExtension {
            pid,
            path: pathname.to_owned(),
            device_in_proc_maps: device.to_owned(),
            inode,
            segment: segment.to_owned(),
            observed_at_utc,
        });
    }
    None
}

/// Observe `/proc/<pid>/maps` under the host's `/proc`.
#[must_use]
pub fn mapped_extension(pid: u32, library: &Path) -> Option<MappedExtension> {
    mapped_extension_at(Path::new("/proc"), pid, library)
}

/// Observe `<proc_root>/<pid>/maps` for `library`.
#[must_use]
pub fn mapped_extension_at(proc_root: &Path, pid: u32, library: &Path) -> Option<MappedExtension> {
    let maps_path = proc_root.join(pid.to_string()).join("maps");
    let text = fs::read_to_string(&maps_path).ok()?;
    parse_mapped_extension_from_maps(pid, &text, library, format_utc_iso(SystemTime::now()))
}

/// Walk `pid` and its descendants under the host's `/proc` (`xvfb-run` is a
/// shell parent whose child Godot process maps the library).
#[must_use]
pub fn mapped_extension_in_process_tree(pid: u32, library: &Path) -> Option<MappedExtension> {
    mapped_extension_in_process_tree_at(Path::new("/proc"), pid, library)
}

/// Walk `pid` and its descendants under `<proc_root>`, guarding against cyclic
/// or malformed `/proc/<pid>/task/<tid>/children` entries.
#[must_use]
pub fn mapped_extension_in_process_tree_at(
    proc_root: &Path,
    pid: u32,
    library: &Path,
) -> Option<MappedExtension> {
    let mut seen = HashSet::new();
    let mut pending = vec![pid];
    while let Some(current) = pending.pop() {
        if !seen.insert(current) {
            continue;
        }
        if let Some(mapped) = mapped_extension_at(proc_root, current, library) {
            return Some(mapped);
        }
        for child in read_process_children(proc_root, current) {
            if !seen.contains(&child) {
                pending.push(child);
            }
        }
    }
    None
}

/// Join the observed `/proc` mapping with the preflight extension identity.
///
/// `/proc/maps` may report the underlying mount's device number while `stat`
/// sees its bind-mounted number; `path` and `inode` are the stable join here.
#[must_use]
pub fn mapped_library_matches_preflight(
    mapped: Option<&MappedExtension>,
    preflight_extension: &FileIdentity,
) -> bool {
    mapped.is_some_and(|obs| {
        obs.path == preflight_extension.path && obs.inode == preflight_extension.inode
    })
}

fn read_process_children(proc_root: &Path, pid: u32) -> Vec<u32> {
    let mut children = Vec::new();
    let task_root = proc_root.join(pid.to_string()).join("task");
    let leader = task_root.join(pid.to_string()).join("children");
    if let Ok(text) = fs::read_to_string(&leader) {
        extend_child_pids(&text, &mut children);
    }
    let Ok(entries) = fs::read_dir(&task_root) else {
        return children;
    };
    let mut other_tids = BTreeSet::new();
    for entry in entries.flatten() {
        if let Some(name) = entry.file_name().to_str()
            && let Ok(tid) = name.parse::<u32>()
            && tid != pid
        {
            other_tids.insert(tid);
        }
    }
    for tid in other_tids {
        let path = task_root.join(tid.to_string()).join("children");
        if let Ok(text) = fs::read_to_string(&path) {
            extend_child_pids(&text, &mut children);
        }
    }
    children
}

fn extend_child_pids(text: &str, out: &mut Vec<u32>) {
    for token in text.split_whitespace() {
        if let Ok(child) = token.parse::<u32>() {
            out.push(child);
        }
    }
}

/// Split one `/proc/<pid>/maps` line into 6 fields with Python's
/// `str.split(maxsplit=5)` whitespace semantics.
fn split_proc_maps_line(line: &str) -> Option<(&str, &str, &str, &str, &str, &str)> {
    let mut rest = line.trim_start();
    let mut parts = [""; 5];
    for slot in &mut parts {
        let end = rest.find(char::is_whitespace)?;
        *slot = &rest[..end];
        rest = rest[end..].trim_start();
        if rest.is_empty() {
            return None;
        }
    }
    Some((parts[0], parts[1], parts[2], parts[3], parts[4], rest))
}
