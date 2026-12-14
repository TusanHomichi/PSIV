//! Pure byte-level parsers for Linux `/proc/locks`, `/proc/<pid>/fdinfo/<fd>`,
//! and `/proc/self/mountinfo`.
//!
//! All parsers operate directly on `&[u8]` so non-UTF-8 mount points, lock
//! paths, or unrelated lines never break parsing or silently drop records.

use std::collections::BTreeSet;
use std::fmt;
use std::io;

/// Major/minor device number pair identifying a Linux filesystem / superblock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId {
    pub major: u32,
    pub minor: u32,
}

impl DeviceId {
    /// Construct a device identifier from explicit `(major, minor)` numbers.
    #[must_use]
    pub const fn new(major: u32, minor: u32) -> Self {
        Self { major, minor }
    }

    /// Decode a raw Unix `st_dev` value into `(major, minor)`.
    #[must_use]
    pub fn from_raw_dev(raw: u64) -> Self {
        #[cfg(target_os = "linux")]
        {
            Self {
                major: nix::sys::stat::major(raw) as u32,
                minor: nix::sys::stat::minor(raw) as u32,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            // Linux `<sys/sysmacros.h>` encoding for host-independent fixture tests.
            let major = (((raw >> 8) & 0xfff) | ((raw >> 32) & !0xfff)) as u32;
            let minor = ((raw & 0xff) | ((raw >> 12) & !0xff)) as u32;
            Self { major, minor }
        }
    }

    /// Format as lowercase hex `<major>:<minor>`, matching `/proc/locks` and
    /// `/proc/<pid>/fdinfo/<fd>`.
    #[must_use]
    pub fn to_hex_string(self) -> String {
        format!("{:02x}:{:02x}", self.major, self.minor)
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.major, self.minor)
    }
}

/// Advisory `flock(2)` lock mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LockMode {
    /// Shared (`LOCK_SH`, printed as `READ` by Linux).
    Read,
    /// Exclusive (`LOCK_EX`, printed as `WRITE` by Linux).
    Write,
}

impl LockMode {
    /// Returns `true` for an exclusive (`WRITE`) lock.
    #[must_use]
    pub const fn is_write(self) -> bool {
        matches!(self, Self::Write)
    }
}

/// One parsed `FLOCK ADVISORY` line from `/proc/locks` or `fdinfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParsedLock {
    /// The original acquirer when the kernel can identify it. A descriptor
    /// can outlive that PID or be held in a different PID namespace.
    pub lock_pid: Option<u32>,
    pub device: DeviceId,
    pub inode: u64,
    pub mode: LockMode,
}

/// Parse held advisory `FLOCK` lines from raw `/proc/locks` (`prefix = b""`)
/// or `/proc/<pid>/fdinfo/<fd>` (`prefix = b"lock:"`) bytes.
///
/// Only `FLOCK ADVISORY (READ|WRITE)` holder lines are returned. Blocked
/// waiters (`->`), `POSIX`/`OFDLCK`/`LEASE` locks, non-advisory locks,
/// malformed records, and lines whose device is outside `devices` (when
/// provided) are excluded.
#[must_use]
pub fn parse_lock_lines(
    bytes: &[u8],
    prefix: &[u8],
    devices: Option<&BTreeSet<DeviceId>>,
) -> Vec<ParsedLock> {
    parse_flock_records(bytes, prefix, devices, false)
}

/// Parse blocked advisory `FLOCK` waiter (`->`) lines from raw `/proc/locks`
/// bytes, optionally filtered by `devices`.
#[must_use]
pub fn parse_waiter_lines(bytes: &[u8], devices: Option<&BTreeSet<DeviceId>>) -> Vec<ParsedLock> {
    parse_flock_records(bytes, b"", devices, true)
}

fn parse_flock_records(
    bytes: &[u8],
    prefix: &[u8],
    devices: Option<&BTreeSet<DeviceId>>,
    want_waiters: bool,
) -> Vec<ParsedLock> {
    let mut records = Vec::new();
    for line in bytes.split(|&b| b == b'\n') {
        if let Some(record) = parse_single_flock_line(line, prefix, want_waiters) {
            if devices.is_some_and(|allowed| !allowed.contains(&record.device)) {
                continue;
            }
            records.push(record);
        }
    }
    records
}

fn parse_single_flock_line(line: &[u8], prefix: &[u8], want_waiters: bool) -> Option<ParsedLock> {
    let mut fields = split_ascii_whitespace(line.strip_prefix(prefix)?);
    let serial = fields.next()?;
    if !is_lock_serial(serial) {
        return None;
    }
    let first = fields.next()?;
    let lock_type = if want_waiters {
        if first != b"->" {
            return None;
        }
        fields.next()?
    } else {
        if first == b"->" {
            return None;
        }
        first
    };
    if lock_type != b"FLOCK" {
        return None;
    }
    if fields.next()? != b"ADVISORY" {
        return None;
    }
    let mode = match fields.next()? {
        b"WRITE" => LockMode::Write,
        b"READ" => LockMode::Read,
        _ => return None,
    };
    let lock_pid = parse_lock_pid(fields.next()?, prefix == b"lock:")?;
    let (device, inode) = parse_hex_device_inode(fields.next()?)?;
    Some(ParsedLock {
        lock_pid,
        device,
        inode,
        mode,
    })
}

fn split_ascii_whitespace(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|b| b.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
}

fn is_lock_serial(field: &[u8]) -> bool {
    let Some(digits) = field.strip_suffix(b":") else {
        return false;
    };
    !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
}

/// Linux lock_get_status emits 0 for an invisible acquirer in fdinfo.
/// locks_show filters such records out of /proc/locks. Preserve the fd
/// owner's lock without ever treating PID 0 as an owner.
fn parse_lock_pid(field: &[u8], fdinfo: bool) -> Option<Option<u32>> {
    if field == b"-1" || (fdinfo && field == b"0") {
        return Some(None);
    }
    if field.is_empty() || !field.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let text = std::str::from_utf8(field).ok()?;
    let pid = text.parse::<u32>().ok()?;
    (pid > 0).then_some(Some(pid))
}

fn parse_hex_device_inode(field: &[u8]) -> Option<(DeviceId, u64)> {
    let mut parts = field.split(|&b| b == b':');
    let major_raw = parts.next()?;
    let minor_raw = parts.next()?;
    let inode_raw = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let major = parse_strict_hex_u32(major_raw)?;
    let minor = parse_strict_hex_u32(minor_raw)?;
    let inode = parse_strict_dec_u64(inode_raw)?;
    Some((DeviceId::new(major, minor), inode))
}

fn parse_strict_hex_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    u32::from_str_radix(text, 16).ok()
}

fn parse_strict_dec_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    text.parse::<u32>().ok()
}

fn parse_strict_dec_u64(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    text.parse::<u64>().ok()
}

/// Undo Linux's `seq_mangle_path` octal escapes (`\040`, `\011`, `\012`,
/// `\134`, etc.) in a single left-to-right pass over raw mountinfo bytes.
///
/// An escaped backslash before octal digits (`\134040`) decodes to a literal
/// backslash followed by `040`. Unescaped raw bytes (including non-UTF-8 bytes
/// and raw form-feed/vertical-tab/CR) pass through verbatim.
#[must_use]
pub fn unescape_mountinfo_path(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] == b'\\'
            && i + 3 < field.len()
            && is_octal_digit(field[i + 1])
            && is_octal_digit(field[i + 2])
            && is_octal_digit(field[i + 3])
        {
            let value = u16::from(field[i + 1] - b'0') * 64
                + u16::from(field[i + 2] - b'0') * 8
                + u16::from(field[i + 3] - b'0');
            out.push((value & 0xff) as u8);
            i += 4;
        } else {
            out.push(field[i]);
            i += 1;
        }
    }
    out
}

const fn is_octal_digit(byte: u8) -> bool {
    matches!(byte, b'0'..=b'7')
}

/// Resolve the `(major, minor)` superblock device of the mount covering
/// `path` (an absolute, resolved path as raw bytes) from raw `mountinfo`
/// bytes.
///
/// The longest mount point at or above `path` wins, with a later mount at the
/// same mount point overriding an earlier one (including single-file bind
/// mounts). Fields are split strictly on ASCII space (`0x20`) and lines on
/// newline (`0x0a`), matching Linux `show_mountinfo`, so raw `\x0b`/`\x0c`/
/// `\r` and non-UTF-8 bytes inside mount points stay intact.
///
/// Returns `Err(InvalidData)` if the winning matching mount entry has a
/// malformed `major:minor` device field rather than silently dropping the
/// mount's device.
pub fn mount_device_from_bytes(path: &[u8], mountinfo: &[u8]) -> io::Result<Option<DeviceId>> {
    if !path.starts_with(b"/") {
        return Ok(None);
    }
    let mut best_len: usize = 0;
    let mut best_dev: Option<&[u8]> = None;
    for line in mountinfo.split(|&b| b == b'\n') {
        let mut fields = line.split(|&b| b == b' ');
        let Some(_) = fields.next() else { continue };
        let Some(_) = fields.next() else { continue };
        let Some(dev_field) = fields.next() else {
            continue;
        };
        let Some(_) = fields.next() else { continue };
        let Some(mp_field) = fields.next() else {
            continue;
        };
        let candidate = unescape_mountinfo_path(mp_field);
        if let Some(match_len) = mount_prefix_len(path, &candidate)
            && match_len >= best_len
        {
            best_len = match_len;
            best_dev = Some(dev_field);
        }
    }
    match best_dev {
        None => Ok(None),
        Some(raw) => parse_decimal_device(raw).map(Some).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "malformed mountinfo device field: {}",
                    String::from_utf8_lossy(raw)
                ),
            )
        }),
    }
}

fn mount_prefix_len(path: &[u8], candidate: &[u8]) -> Option<usize> {
    if !candidate.starts_with(b"/") {
        return None;
    }
    let trimmed = trim_trailing_slashes(candidate);
    if trimmed.is_empty() {
        // Root mount `/`: covers every absolute path with length 1.
        return Some(1);
    }
    if path == trimmed
        || (path.len() > trimmed.len() && path.starts_with(trimmed) && path[trimmed.len()] == b'/')
    {
        Some(trimmed.len())
    } else {
        None
    }
}

fn trim_trailing_slashes(mut bytes: &[u8]) -> &[u8] {
    while let Some(rest) = bytes.strip_suffix(b"/") {
        bytes = rest;
    }
    bytes
}

fn parse_decimal_device(field: &[u8]) -> Option<DeviceId> {
    let colon = field.iter().position(|&b| b == b':')?;
    let major = parse_strict_dec_u32(&field[..colon])?;
    let minor = parse_strict_dec_u32(&field[colon + 1..])?;
    Some(DeviceId::new(major, minor))
}
