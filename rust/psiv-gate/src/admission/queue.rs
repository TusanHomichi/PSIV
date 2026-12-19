//! FIFO priority queue on `<lock>.queue/` serialized by `<lock>.mutex`.

use super::config::{LockClass, QueueRank, mutex_path, queue_dir};
use super::flock::{
    create_new_rw, lock_exclusive, open_existing_rw, open_or_create_rw, try_lock_exclusive,
    unlink_if_present,
};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Maximum 12-digit queue sequence number (`\d{12}`).
const MAX_QUEUE_SEQ: u64 = 999_999_999_999;

/// Parsed metadata for one waiter entry `<rank>-<seq:012>-<pid>-<class>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntryInfo {
    pub name: String,
    pub rank: QueueRank,
    pub seq: u64,
    pub pid: u32,
    pub lock_class: LockClass,
}

impl QueueEntryInfo {
    /// Parse a queue entry filename matching
    /// `^[0-2]-\d{12}-\d+-(?:exclusive|capture|build|extension|python|pack)$`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let mut parts = name.split('-');
        let rank_str = parts.next()?;
        let seq_str = parts.next()?;
        let pid_str = parts.next()?;
        let class_str = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let [rank_byte] = rank_str.as_bytes() else {
            return None;
        };
        let rank = QueueRank::from_digit(*rank_byte)?;
        if seq_str.len() != 12 || !seq_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let seq = seq_str.parse::<u64>().ok()?;
        if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let pid = pid_str.parse::<u32>().ok()?;
        let lock_class = LockClass::from_str(class_str).ok()?;
        Some(Self {
            name: name.to_owned(),
            rank,
            seq,
            pid,
            lock_class,
        })
    }

    /// Format an on-disk queue entry filename `<rank>-<seq:012>-<pid>-<class>`.
    pub fn format_name(
        rank: QueueRank,
        seq: u64,
        pid: u32,
        lock_class: LockClass,
    ) -> io::Result<String> {
        if seq > MAX_QUEUE_SEQ {
            return Err(io::Error::other(format!(
                "queue sequence {seq} exceeds 12-digit limit"
            )));
        }
        Ok(format!(
            "{}-{seq:012}-{pid}-{}",
            rank.as_u8(),
            lock_class.as_str()
        ))
    }

    /// Ordering key `(rank, seq)`: lowest rank first, then FIFO arrival order.
    #[must_use]
    pub const fn key(&self) -> (QueueRank, u64) {
        (self.rank, self.seq)
    }
}

/// Position of a queued waiter relative to the live waiters ahead of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuePosition {
    /// Total live waiters strictly ahead of this waiter.
    pub ahead: usize,
    /// Priority-ranked waiters ([`QueueRank::Priority`]) strictly ahead of this waiter.
    pub priority_ahead: usize,
    /// Gate-ranked waiters ([`QueueRank::Gate`]) strictly ahead of this waiter.
    pub gate_ahead: usize,
}

impl QueuePosition {
    /// Whether this waiter is currently at the head of the queue.
    #[must_use]
    pub const fn is_head(&self) -> bool {
        self.ahead == 0
    }

    /// Compute the position of `entry_name` within a sorted `waiting` snapshot,
    /// or `None` if `entry_name` is absent.
    #[must_use]
    pub fn of(waiting: &[QueueEntryInfo], entry_name: &str) -> Option<Self> {
        let index = waiting.iter().position(|entry| entry.name == entry_name)?;
        let before = &waiting[..index];
        let priority_ahead = before
            .iter()
            .filter(|entry| entry.rank == QueueRank::Priority)
            .count();
        let gate_ahead = before
            .iter()
            .filter(|entry| entry.rank == QueueRank::Gate)
            .count();
        Some(Self {
            ahead: index,
            priority_ahead,
            gate_ahead,
        })
    }
}

/// Handle to one lock's queue directory (`<lock>.queue`) and mutex
/// (`<lock>.mutex`).
#[derive(Debug, Clone)]
pub struct Queue {
    dir: PathBuf,
    mutex: PathBuf,
}

impl Queue {
    /// Open (and create if absent) `<lock>.queue` beside `lock`.
    ///
    /// Expects `lock`'s parent directory to exist and fails if `<lock>.queue`
    /// exists as a non-directory.
    pub fn open(lock: impl AsRef<Path>) -> io::Result<Self> {
        let lock = lock.as_ref();
        let dir = queue_dir(lock);
        let mutex = mutex_path(lock);
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => {}
            Err(err) => return Err(err),
        }
        Ok(Self { dir, mutex })
    }

    /// Queue directory path (`<lock>.queue`).
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Queue mutex file path (`<lock>.mutex`).
    #[must_use]
    pub fn mutex_path(&self) -> &Path {
        &self.mutex
    }

    /// Acquire `<lock>.mutex` exclusively, gating all queue scans and edits.
    pub fn lock(&self) -> io::Result<LockedQueue<'_>> {
        let guard = open_or_create_rw(&self.mutex)?;
        lock_exclusive(&guard)?;
        Ok(LockedQueue {
            queue: self,
            _guard: guard,
        })
    }

    /// Non-blocking attempt to acquire `<lock>.mutex`.
    pub fn try_lock(&self) -> io::Result<Option<LockedQueue<'_>>> {
        let guard = open_or_create_rw(&self.mutex)?;
        if try_lock_exclusive(&guard)? {
            Ok(Some(LockedQueue {
                queue: self,
                _guard: guard,
            }))
        } else {
            Ok(None)
        }
    }

    /// Snapshot live waiters under `<lock>.mutex`, pruning dead entries.
    pub fn snapshot(&self) -> io::Result<Vec<QueueEntryInfo>> {
        let mut locked = self.lock()?;
        locked.entries()
    }

    /// Remove `entry` from the queue under `<lock>.mutex` and close its lock.
    pub fn leave(&self, entry: QueueEntry) -> io::Result<()> {
        let mut locked = self.lock()?;
        locked.leave(entry)
    }
}

/// Proof that `<lock>.mutex` is currently held by this thread.
///
/// Queue scans, joins, and leaves are only callable through this guard so
/// callers cannot mutate `<lock>.queue` outside the mutex.
#[derive(Debug)]
pub struct LockedQueue<'a> {
    queue: &'a Queue,
    _guard: File,
}

impl LockedQueue<'_> {
    /// Return live waiters sorted head-first `(rank, seq)`, pruning entries
    /// whose owner died (flock released). Stray files outside the queue entry
    /// naming format are ignored and preserved untouched.
    pub fn entries(&mut self) -> io::Result<Vec<QueueEntryInfo>> {
        self.entries_with_unlink(unlink_if_present)
    }

    pub(super) fn entries_with_unlink(
        &mut self,
        mut unlink: impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<Vec<QueueEntryInfo>> {
        let mut live = Vec::new();
        for dir_entry in fs::read_dir(&self.queue.dir)? {
            let dir_entry = match dir_entry {
                Ok(entry) => entry,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            let file_name = dir_entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            let Some(info) = QueueEntryInfo::parse(name_str) else {
                continue;
            };
            let path = self.queue.dir.join(name_str);
            let file = match open_existing_rw(&path) {
                Ok(file) => file,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            if try_lock_exclusive(&file)? {
                unlink(&path)?;
            } else {
                live.push(info);
            }
        }
        live.sort_by(|left, right| {
            (left.rank, left.seq, left.name.as_str()).cmp(&(
                right.rank,
                right.seq,
                right.name.as_str(),
            ))
        });
        Ok(live)
    }

    /// Enqueue this process at `rank` behind every live entry in `waiting`.
    pub fn join(
        &mut self,
        rank: QueueRank,
        lock_class: LockClass,
        waiting: &[QueueEntryInfo],
    ) -> io::Result<QueueEntry> {
        let seq = waiting.iter().map(|entry| entry.seq).max().unwrap_or(0) + 1;
        let pid = std::process::id();
        let name = QueueEntryInfo::format_name(rank, seq, pid, lock_class)?;
        let path = self.queue.dir.join(&name);
        let file = create_new_rw(&path)?;
        if let Err(err) = lock_exclusive(&file) {
            let _ = unlink_if_present(&path);
            return Err(err);
        }
        Ok(QueueEntry {
            info: QueueEntryInfo {
                name,
                rank,
                seq,
                pid,
                lock_class,
            },
            path,
            file: Some(file),
            mutex: self.queue.mutex.clone(),
        })
    }

    /// Remove `entry` while `<lock>.mutex` is held, unlinking before closing
    /// the flocked descriptor so no concurrent scan observes an unlocked file.
    pub fn leave(&mut self, mut entry: QueueEntry) -> io::Result<()> {
        let unlink_result = unlink_if_present(&entry.path);
        // Close after unlinking and disarm `Drop` even if unlink returned an
        // unexpected error.
        let _ = entry.file.take();
        unlink_result
    }
}

/// A live queued entry held exclusively flocked by its waiter.
///
/// Prefer removing it explicitly via [`LockedQueue::leave`] or [`Queue::leave`].
/// If dropped without leaving (for example on panic), `Drop` attempts a
/// non-blocking mutex lock to unlink safely without risking self-deadlock, and
/// always closes the descriptor so the next scan prunes it.
#[derive(Debug)]
pub struct QueueEntry {
    info: QueueEntryInfo,
    path: PathBuf,
    file: Option<File>,
    mutex: PathBuf,
}

impl QueueEntry {
    /// Parsed entry metadata (`name`, `rank`, `seq`, `pid`, `lock_class`).
    #[must_use]
    pub fn info(&self) -> &QueueEntryInfo {
        &self.info
    }

    /// Filename inside `<lock>.queue/`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.info.name
    }

    /// Full path `<lock>.queue/<name>`.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for QueueEntry {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            // Try non-blocking mutex acquisition so dropping while this thread
            // holds `LockedQueue` can never deadlock. If the mutex is busy,
            // closing `file` releases the flock so the next scan prunes it.
            let _mutex_guard = open_or_create_rw(&self.mutex).ok().and_then(|guard| {
                if try_lock_exclusive(&guard).ok() == Some(true) {
                    let _ = unlink_if_present(&self.path);
                    Some(guard)
                } else {
                    None
                }
            });
            drop(file);
        }
    }
}
