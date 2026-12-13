//! Linux `/proc` process-tree, CPU clock, and load-average readers.
//!
//! Every reader accepts an explicit path so unit tests can exercise synthetic
//! fixtures on any platform. A failed process listing invalidates a sample.
//! Individual processes may disappear between the listing and the read.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::{fs, io};

/// Default Linux procfs root.
pub const PROC_ROOT: &str = "/proc";

/// Default Linux CPU frequency listing.
pub const CPUINFO_PATH: &str = "/proc/cpuinfo";

/// Default Linux load-average file.
pub const LOADAVG_PATH: &str = "/proc/loadavg";

/// Default Linux system uptime file.
pub const UPTIME_PATH: &str = "/proc/uptime";

/// ELF auxiliary vector terminator (`AT_NULL`).
const AT_NULL: usize = 0;

/// ELF auxiliary vector clock ticks per second (`AT_CLKTCK`).
const AT_CLKTCK: usize = 17;

/// Linux `ESRCH` ("No such process") errno value.
const ESRCH: i32 = 3;

/// One entry from `/proc/<pid>/stat`: parent pid and single-letter state
/// (`"Z"` for a zombie, which has exited).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub ppid: u32,
    pub state: String,
}

/// Parsed fields from `/proc/<pid>/stat` used by process-tree and lock probes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessStat {
    pub ppid: u32,
    pub state: String,
    /// Process start time in clock ticks since boot (field 22), when present.
    pub start_ticks: Option<u64>,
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

/// Parse `/proc/<pid>/stat` (`pid (comm) state ppid ... starttime ...`).
///
/// `comm` may contain arbitrary non-UTF-8 bytes, spaces, and parentheses, so
/// numeric fields are read strictly after the final `)`.
#[must_use]
pub fn parse_stat_fields(bytes: &[u8]) -> Option<ProcessStat> {
    let close = bytes.iter().rposition(|&b| b == b')')?;
    if !bytes[..close].contains(&b'(') {
        return None;
    }
    let tail = std::str::from_utf8(&bytes[close + 1..]).ok()?;
    let mut fields = tail.split_ascii_whitespace();
    let state = fields.next()?.to_owned();
    let ppid_str = fields.next()?;
    if ppid_str.is_empty() || !ppid_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ppid = ppid_str.parse::<u32>().ok()?;
    // Field 3 is `state` (index 0), field 4 is `ppid` (index 1); field 22
    // (`starttime`) is index 19 after `)`, which is 17 tokens past `ppid`.
    let start_ticks = fields.nth(17).and_then(|raw| {
        (!raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()))
            .then(|| raw.parse::<u64>().ok())
            .flatten()
    });
    Some(ProcessStat {
        ppid,
        state,
        start_ticks,
    })
}

/// Read and parse `<proc_root>/<pid>/stat`.
pub fn read_stat(pid: u32, proc_root: &Path) -> io::Result<ProcessStat> {
    let path = proc_root.join(pid.to_string()).join("stat");
    let bytes = fs::read(&path)?;
    parse_stat_fields(&bytes).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("malformed procfs stat record: {}", path.display()),
        )
    })
}

/// Parse `/proc/<pid>/stat` (`pid (comm) state ppid ...`).
///
/// `comm` may contain spaces and parentheses, so fields are read after the
/// final `)`.
fn parse_stat(bytes: &[u8]) -> Option<ProcessInfo> {
    let stat = parse_stat_fields(bytes)?;
    Some(ProcessInfo {
        ppid: stat.ppid,
        state: stat.state,
    })
}

/// Return the chain to the root process, nearest first. Missing or cyclic
/// chains cannot prove admission. Retry from the original process if
/// an intermediate ancestor disappears during reparenting.
pub fn ancestor_chain(pid: u32, proc_root: &Path, include_self: bool) -> io::Result<Vec<u32>> {
    if pid == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pid must be non-zero",
        ));
    }
    const MAX_ATTEMPTS: usize = 3;
    let mut attempt = 0;
    loop {
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut current = pid;
        loop {
            if !seen.insert(current) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("cycle in procfs ancestor chain at pid {current}"),
                ));
            }
            if include_self || current != pid {
                chain.push(current);
            }
            match read_stat(current, proc_root) {
                Ok(stat) => {
                    if stat.ppid == 0 {
                        return Ok(chain);
                    }
                    current = stat.ppid;
                }
                Err(err)
                    if current != pid
                        && attempt + 1 < MAX_ATTEMPTS
                        && (err.kind() == io::ErrorKind::NotFound
                            || err.raw_os_error() == Some(ESRCH)) =>
                {
                    attempt += 1;
                    break;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

/// System uptime in seconds from `uptime_path` (`/proc/uptime`), or `None`
/// when absent or unparseable.
#[must_use]
pub fn uptime_secs(uptime_path: &Path) -> Option<f64> {
    let text = fs::read_to_string(uptime_path).ok()?;
    let first = text.split_ascii_whitespace().next()?;
    let value = first.parse::<f64>().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// Clock ticks per second (`AT_CLKTCK`) from `<proc_root>/self/auxv`, or
/// `None` when absent, unreadable, or zero.
#[must_use]
pub fn clock_ticks_per_second(proc_root: &Path) -> Option<u64> {
    let bytes = fs::read(proc_root.join("self").join("auxv")).ok()?;
    let word = std::mem::size_of::<usize>();
    let pair = word * 2;
    for chunk in bytes.chunks_exact(pair) {
        let key = usize::from_ne_bytes(chunk[..word].try_into().ok()?);
        let val = usize::from_ne_bytes(chunk[word..pair].try_into().ok()?);
        if key == AT_NULL {
            break;
        }
        if key == AT_CLKTCK {
            return (val > 0).then_some(val as u64);
        }
    }
    None
}

/// Seconds since `pid` started using an explicit `clk_tck`, or `None` when
/// unavailable or unparseable.
#[must_use]
pub fn process_age_with_clk_tck(pid: u32, proc_root: &Path, clk_tck: u64) -> Option<f64> {
    if clk_tck == 0 {
        return None;
    }
    let start_ticks = read_stat(pid, proc_root).ok()?.start_ticks?;
    let uptime = uptime_secs(&proc_root.join("uptime"))?;
    Some((uptime - (start_ticks as f64 / clk_tck as f64)).max(0.0))
}

/// Seconds since `pid` started (`/proc/<pid>/stat` field 22), or `None`.
#[must_use]
pub fn process_age_in(pid: u32, proc_root: &Path) -> Option<f64> {
    let clk_tck = clock_ticks_per_second(proc_root)?;
    process_age_with_clk_tck(pid, proc_root, clk_tck)
}

/// `pid`'s command line from `<proc_root>/<pid>/cmdline`, arguments joined by
/// single spaces (lossy UTF-8 for non-UTF-8 arguments), or `None` when
/// unreadable.
#[must_use]
pub fn cmdline_in(pid: u32, proc_root: &Path) -> Option<String> {
    let raw = fs::read(proc_root.join(pid.to_string()).join("cmdline")).ok()?;
    let joined = raw
        .split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part))
        .collect::<Vec<_>>()
        .join(" ");
    Some(joined)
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
