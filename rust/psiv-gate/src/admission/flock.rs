//! Safe Linux file-locking, positioned I/O, and unlink helpers for heavy-lock
//! admission.

use super::config::MainLockMode;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

/// Standard permission bits used when creating lock, mutex, queue, slot, unit,
/// and class files.
const FILE_MODE: u32 = 0o644;

/// Open an existing file read-write without creating it.
pub(super) fn open_existing_rw(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).open(path)
}

/// Open or create a file read-write with mode `0o644`.
pub(super) fn open_or_create_rw(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(FILE_MODE)
        .open(path)
}

/// Exclusively create a new file read-write (`O_CREAT | O_EXCL`, mode `0o644`).
pub(super) fn create_new_rw(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)
}

/// Acquire a blocking exclusive `flock(2)`, retrying on `EINTR`.
pub(super) fn lock_exclusive(file: &File) -> io::Result<()> {
    loop {
        match file.lock() {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

/// Try a non-blocking exclusive `flock(2)`. Returns `Ok(true)` if acquired,
/// `Ok(false)` if another open file description holds a conflicting lock.
pub(super) fn try_lock_exclusive(file: &File) -> io::Result<bool> {
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(err)) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(TryLockError::Error(err)) => return Err(err),
        }
    }
}

/// Try a non-blocking `flock(2)` in `mode` (`LOCK_EX` or `LOCK_SH`).
pub(super) fn try_lock_mode(file: &File, mode: MainLockMode) -> io::Result<bool> {
    loop {
        let attempt = match mode {
            MainLockMode::Exclusive => file.try_lock(),
            MainLockMode::Shared => file.try_lock_shared(),
        };
        match attempt {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(err)) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(TryLockError::Error(err)) => return Err(err),
        }
    }
}

/// Replace `file`'s contents from offset 0 (`ftruncate(fd, 0)` + `pwrite`).
pub(super) fn overwrite_from_zero(file: &File, bytes: &[u8]) -> io::Result<()> {
    file.set_len(0)?;
    file.write_all_at(bytes, 0)
}

pub(super) const HEADER_BYTES: usize = 64;

/// Read up to 64 bytes from offset 0 (`pread(fd, 64, 0)`), retrying `EINTR`.
pub(super) fn read_header_bytes(file: &File) -> io::Result<Vec<u8>> {
    let mut buf = [0u8; HEADER_BYTES];
    let mut filled = 0;
    while filled < buf.len() {
        match file.read_at(&mut buf[filled..], filled as u64) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(buf[..filled].to_vec())
}

/// Remove `path`, ignoring `NotFound`.
pub(super) fn unlink_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}
