//! Linux `/proc` process-tree, CPU clock, and load-average readers.
//!
//! Every reader accepts an explicit path so unit tests can exercise synthetic
//! fixtures on any platform. A failed process listing invalidates a sample.
//! Individual processes may disappear between the listing and the read.

use std::collections::HashMap;
use std::path::Path;
use std::{fs, io};

/// Default Linux procfs root.
pub const PROC_ROOT: &str = "/proc";

/// Default Linux CPU frequency listing.
pub const CPUINFO_PATH: &str = "/proc/cpuinfo";

/// Default Linux load-average file.
pub const LOADAVG_PATH: &str = "/proc/loadavg";

/// One entry from `/proc/<pid>/stat`: parent pid and single-letter state
/// (`"Z"` for a zombie, which has exited).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub ppid: u32,
    pub state: String,
}

/// Every core's current clock in MHz from `cpuinfo`, or empty when absent or
/// unparseable.
#[must_use]
pub fn core_clocks(cpuinfo: &Path) -> Vec<f64> {
    let Ok(text) = fs::read_to_string(cpuinfo) else {
        return Vec::new();
    };
    let mut clocks = Vec::new();
    for line in text.lines() {
        if !line.starts_with("cpu MHz") {
            continue;
        }
        let Some((_, raw)) = line.split_once(':') else {
            return Vec::new();
        };
        let Ok(mhz) = raw.trim().parse::<f64>() else {
            return Vec::new();
        };
        if !mhz.is_finite() {
            return Vec::new();
        }
        clocks.push(mhz);
    }
    clocks
}

/// Mean current clock over every core in MHz, or `None` when `cpuinfo` has
/// none.
#[must_use]
pub fn cpu_mhz(cpuinfo: &Path) -> Option<f64> {
    let values = core_clocks(cpuinfo);
    if values.is_empty() {
        None
    } else {
        Some(values.iter().sum::<f64>() / values.len() as f64)
    }
}

/// The 1-minute load average from `loadavg`, or `None` when absent or
/// unparseable.
#[must_use]
pub fn load_1m(loadavg: &Path) -> Option<f64> {
    let text = fs::read_to_string(loadavg).ok()?;
    let first = text.split_whitespace().next()?;
    let value = first.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

/// `{pid: ProcessInfo}` for every numeric process entry currently listed in
/// `proc_root`.
fn process_table(proc_root: &Path) -> io::Result<HashMap<u32, ProcessInfo>> {
    let mut table = HashMap::new();
    for entry in fs::read_dir(proc_root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.is_empty() || !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = name_str.parse::<u32>() else {
            continue;
        };
        // A process may exit between directory listing and reading its stat.
        let Ok(bytes) = fs::read(entry.path().join("stat")) else {
            continue;
        };
        if let Some(info) = parse_stat(&bytes) {
            table.insert(pid, info);
        }
    }
    Ok(table)
}

/// Parse `/proc/<pid>/stat` (`pid (comm) state ppid ...`).
///
/// `comm` may contain spaces and parentheses, so fields are read after the
/// final `)`.
fn parse_stat(bytes: &[u8]) -> Option<ProcessInfo> {
    let close = bytes.iter().rposition(|&b| b == b')')?;
    let tail = String::from_utf8_lossy(&bytes[close + 1..]);
    let mut fields = tail.split_whitespace();
    let state = fields.next()?.to_owned();
    let ppid_str = fields.next()?;
    if ppid_str.is_empty() || !ppid_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ppid = ppid_str.parse::<u32>().ok()?;
    Some(ProcessInfo { ppid, state })
}

/// Follow the live chain of parents, starting immediately above `pid`.
/// An unreadable or cyclic chain cannot prove ownership further up.
pub fn ancestors(mut pid: u32, proc_root: &Path) -> impl Iterator<Item = u32> + '_ {
    let mut seen = std::collections::HashSet::from([pid]);
    std::iter::from_fn(move || {
        let stat = fs::read(proc_root.join(pid.to_string()).join("stat")).ok()?;
        pid = parse_stat(&stat)?.ppid;
        (pid != 0 && seen.insert(pid)).then_some(pid)
    })
}

/// `{parent_pid: [child_pids]}` built from a process table.
fn children_map(table: &HashMap<u32, ProcessInfo>) -> HashMap<u32, Vec<u32>> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&pid, info) in table {
        children.entry(info.ppid).or_default().push(pid);
    }
    children
}

/// `{pid: ProcessInfo}` for every process descended from `root` (excluding
/// `root` itself), as `proc_root` lists them now.
pub fn below(root: u32, proc_root: &Path) -> io::Result<HashMap<u32, ProcessInfo>> {
    let table = process_table(proc_root)?;
    let children = children_map(&table);
    let mut found = HashMap::new();
    let mut stack = children.get(&root).cloned().unwrap_or_default();
    while let Some(pid) = stack.pop() {
        if pid == root || found.contains_key(&pid) {
            continue;
        }
        if let Some(info) = table.get(&pid) {
            found.insert(pid, info.clone());
        }
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().copied());
        }
    }
    Ok(found)
}

/// `pid`'s `VmRSS` in KiB, or `0` once it has exited (or for a zombie, which
/// has none).
fn rss_kb(proc_root: &Path, pid: u32) -> u64 {
    let Ok(bytes) = fs::read(proc_root.join(pid.to_string()).join("status")) else {
        return 0;
    };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines() {
        if line.starts_with("VmRSS:") {
            return line
                .split_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
        }
    }
    0
}

/// Summed `VmRSS`, in KiB, of `root` and (when `descendants` is true) every
/// process below it.
///
/// `descendants = false` reads `root` alone: kept for the negative control
/// proving why the whole tree is summed.
pub fn tree_rss_kb(root: u32, proc_root: &Path, descendants: bool) -> io::Result<u64> {
    let mut total = rss_kb(proc_root, root);
    if descendants {
        for &pid in below(root, proc_root)?.keys() {
            total = total.saturating_add(rss_kb(proc_root, pid));
        }
    }
    Ok(total)
}

/// Online CPUs on the host, including those outside the job's affinity mask.
#[must_use]
pub fn online_cpus(proc_root: &Path) -> Option<usize> {
    let stat = fs::read_to_string(proc_root.join("stat")).ok()?;
    let count = stat
        .lines()
        .filter(|line| {
            line.strip_prefix("cpu")
                .and_then(|tail| tail.as_bytes().first())
                .is_some_and(u8::is_ascii_digit)
        })
        .count();
    (count != 0).then_some(count)
}
