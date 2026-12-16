//! Safe Linux-only lock ownership handoff over an inherited `AF_UNIX`
//! `SOCK_SEQPACKET` socket pair using `SCM_RIGHTS`.
//!
//! Wire format:
//! - Packet 0: UTF-8 JSON [`Grant`] (`{"path", "class", "slots", "nested", "count"}`)
//!   carrying `0..=min(count, MAX_FDS_PER_BATCH)` descriptors via `SCM_RIGHTS`.
//! - Packets 1..K (when `count` exceeds the first packet): UTF-8 JSON batch header
//!   `{"batch": <1-based index>, "count": <1..=MAX_FDS_PER_BATCH>}` carrying that
//!   exact number of descriptors via `SCM_RIGHTS`.
//! - Clean EOF (`shutdown(SHUT_WR)` / socket close) immediately after the final packet.
//!
//! Locks stay held through transfer and child exit because sender [`File`] handles
//! are closed via [`Drop`] (`close(2)`) rather than `flock(LOCK_UN)`. Every error
//! path closes all owned or already-received descriptors.

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::socket::{
    AddressFamily, ControlMessage, MsgFlags, Shutdown, SockType, SockaddrLike, SockaddrStorage,
    UnixAddr, cmsg_space, getpeername, getsockname, sendmsg, shutdown,
};
use nix::sys::stat::fstat;
use nix::unistd::close;
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, recvmsg};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, ErrorKind, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, IntoRawFd, RawFd};
use std::path::PathBuf;

/// Linux `SCM_MAX_FD`: maximum descriptors attached to a single `SCM_RIGHTS` message.
pub const MAX_FDS_PER_BATCH: usize = 253;

/// Maximum serialized byte size of the initial JSON [`Grant`] packet.
pub const MAX_GRANT_BYTES: usize = 16 * 1024;

/// Maximum serialized byte size of a continuation batch header packet.
pub const MAX_BATCH_BYTES: usize = 256;

/// Maximum total descriptors accepted in a single handoff grant.
pub const MAX_TOTAL_FDS: usize = 4096;

/// Linux `/proc/self/net/unix` `St` value for `SS_CONNECTED`.
const UNIX_STATE_CONNECTED: u32 = 3;

/// Lock grant metadata sent atomically with the first batch of flocked descriptors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub path: PathBuf,
    #[serde(rename = "class")]
    pub lock_class: String,
    pub slots: u32,
    pub nested: bool,
    pub count: usize,
}

impl Grant {
    /// Validate grant metadata without embedding lock-class policy.
    pub fn validate(&self) -> io::Result<()> {
        let path_str = self.path.to_str().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "grant path must be valid UTF-8")
        })?;
        if path_str.is_empty() || path_str.contains('\0') || !self.path.is_absolute() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "grant path must be a non-empty resolved absolute path",
            ));
        }
        if self.lock_class.is_empty()
            || self.lock_class.trim() != self.lock_class
            || self.lock_class.chars().any(char::is_control)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "grant class must be a non-empty trimmed string without control characters",
            ));
        }
        if self.count > MAX_TOTAL_FDS {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "grant descriptor count {} exceeds limit {MAX_TOTAL_FDS}",
                    self.count
                ),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchHeader {
    batch: usize,
    count: usize,
}

/// Owned set of non-inheritable descriptors received over `SCM_RIGHTS`.
///
/// Dropping closes every remaining descriptor via `close(2)` without calling
/// `flock(LOCK_UN)`.
#[derive(Debug, Default)]
pub struct ReceivedFds(Vec<RawFd>);

impl ReceivedFds {
    /// Borrow the received raw descriptors.
    #[must_use]
    pub fn as_slice(&self) -> &[RawFd] {
        &self.0
    }

    /// Number of held descriptors.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether zero descriptors are held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Close all held descriptors immediately.
    pub fn close_all(mut self) {
        self.close_remaining();
    }

    fn push_all(&mut self, mut other: Self) {
        self.0.append(&mut other.0);
    }

    fn close_remaining(&mut self) {
        for fd in self.0.drain(..) {
            let _ = close(fd);
        }
    }
}

impl Drop for ReceivedFds {
    fn drop(&mut self) {
        self.close_remaining();
    }
}

/// Complete validated grant and its received non-inheritable descriptors.
#[derive(Debug)]
pub struct ReceivedGrant {
    pub grant: Grant,
    pub fds: ReceivedFds,
}

/// Transfer a validated JSON [`Grant`] and `0..N` already-flocked [`File`] handles
/// over an inherited, connected `AF_UNIX` `SOCK_SEQPACKET` socket descriptor.
///
/// Takes ownership of `files` so every descriptor is closed via `close(2)` (never
/// `flock(LOCK_UN)`) whether transfer succeeds or fails. On success, half-closes the
/// write side of `socket_fd` (`SHUT_WR`) to signal clean EOF.
pub fn send_grant(socket_fd: RawFd, grant: &Grant, files: Vec<File>) -> io::Result<()> {
    send_grant_with_batch_size(socket_fd, grant, files, MAX_FDS_PER_BATCH)
}

fn send_grant_with_batch_size(
    socket_fd: RawFd,
    grant: &Grant,
    files: Vec<File>,
    batch_size: usize,
) -> io::Result<()> {
    // Keep `files` owned for the full call so any early `?` closes every handle.
    if batch_size == 0 || batch_size > MAX_FDS_PER_BATCH {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("batch size {batch_size} must be in 1..={MAX_FDS_PER_BATCH}"),
        ));
    }
    validate_seqpacket_socket(socket_fd)?;
    grant.validate()?;
    if grant.count != files.len() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!(
                "grant count {} does not match {} supplied descriptor(s)",
                grant.count,
                files.len()
            ),
        ));
    }
    if files.iter().any(|file| file.as_raw_fd() == socket_fd) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "handoff socket descriptor cannot also be transferred as a lock file",
        ));
    }

    let grant_bytes = serde_json::to_vec(grant).map_err(|err| {
        io::Error::new(
            ErrorKind::InvalidInput,
            format!("failed to encode grant JSON: {err}"),
        )
    })?;
    if grant_bytes.is_empty() || grant_bytes.len() > MAX_GRANT_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!(
                "encoded grant length {} exceeds limit {MAX_GRANT_BYTES}",
                grant_bytes.len()
            ),
        ));
    }

    let raw_fds: Vec<RawFd> = files.iter().map(AsRawFd::as_raw_fd).collect();
    let first_len = raw_fds.len().min(batch_size);
    let send_result = (|| -> io::Result<()> {
        send_packet(socket_fd, &grant_bytes, &raw_fds[..first_len])?;
        for (idx, chunk) in raw_fds[first_len..].chunks(batch_size).enumerate() {
            let header = BatchHeader {
                batch: idx + 1,
                count: chunk.len(),
            };
            let payload = serde_json::to_vec(&header).map_err(|err| {
                io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("failed to encode batch header JSON: {err}"),
                )
            })?;
            debug_assert!(payload.len() <= MAX_BATCH_BYTES);
            send_packet(socket_fd, &payload, chunk)?;
        }
        Ok(())
    })();

    if let Err(err) = send_result {
        let _ = shutdown(socket_fd, Shutdown::Write);
        drop(files);
        return Err(err);
    }

    shutdown(socket_fd, Shutdown::Write).map_err(io::Error::from)?;
    // Explicitly close sender-side handles without unlocking; the kernel retains
    // the open file descriptions in the socket queue / peer fd table.
    drop(files);
    Ok(())
}

/// The receiving endpoint of a fresh grant socket pair. Keep the descriptor
/// private: enabling timestamps or pidfds on an arbitrary caller-owned socket
/// can deliver additional control messages the rights decoder cannot own.
#[derive(Debug)]
pub struct GrantReceiver(std::os::fd::OwnedFd);

impl GrantReceiver {
    /// Create an isolated receiver and the endpoint passed to the lock helper.
    pub fn pair() -> io::Result<(Self, std::os::fd::OwnedFd)> {
        let (receiver, sender) = nix::sys::socket::socketpair(
            AddressFamily::Unix,
            SockType::SeqPacket,
            None,
            nix::sys::socket::SockFlag::SOCK_CLOEXEC,
        )?;
        Ok((Self(receiver), sender))
    }

    /// Take one complete grant. Closing the socket also drops queued packets
    /// on failure. Rights already installed belong to the receive buffers.
    pub fn receive(self) -> io::Result<ReceivedGrant> {
        recv_grant(self.0.as_fd())
    }
}

fn recv_grant(socket: impl AsFd) -> io::Result<ReceivedGrant> {
    recv_grant_with_limits(
        socket.as_fd(),
        MAX_GRANT_BYTES,
        cmsg_space::<[RawFd; MAX_FDS_PER_BATCH + 1]>(),
    )
}

// Serde can also deserialize a struct from a positional array. The wire
// protocol requires named fields in both the grant and subsequent headers.
fn decode_object<'a, T: Deserialize<'a>>(bytes: &'a [u8], label: &str) -> io::Result<T> {
    if !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("invalid {label} JSON: expected an object"),
        ));
    }
    serde_json::from_slice(bytes).map_err(|err| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("invalid {label} JSON: {err}"),
        )
    })
}

fn recv_grant_with_limits(
    socket_fd: BorrowedFd<'_>,
    max_grant_bytes: usize,
    cmsg_capacity: usize,
) -> io::Result<ReceivedGrant> {
    validate_seqpacket_socket(socket_fd.as_raw_fd())?;

    let mut all_fds = ReceivedFds::default();
    let (grant_bytes, first_fds) = recv_packet(socket_fd, max_grant_bytes, cmsg_capacity)?;
    all_fds.push_all(first_fds);

    if grant_bytes.is_empty() {
        return Err(io::Error::new(
            ErrorKind::UnexpectedEof,
            if all_fds.is_empty() {
                "unexpected EOF before grant packet"
            } else {
                "empty grant packet with attached descriptors"
            },
        ));
    }

    let grant: Grant = decode_object(&grant_bytes, "grant")?;
    grant.validate()?;

    if grant.count == 0 {
        if !all_fds.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("grant declared 0 descriptors, received {}", all_fds.len()),
            ));
        }
    } else {
        if all_fds.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "grant declared {} descriptor(s), first packet carried 0",
                    grant.count
                ),
            ));
        }
        if all_fds.len() > grant.count || all_fds.len() > MAX_FDS_PER_BATCH {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "first packet carried {} descriptor(s), exceeding expected {}",
                    all_fds.len(),
                    grant.count.min(MAX_FDS_PER_BATCH)
                ),
            ));
        }
    }

    let mut expected_batch = 1usize;
    while all_fds.len() < grant.count {
        let (batch_bytes, batch_fds) = recv_packet(socket_fd, MAX_BATCH_BYTES, cmsg_capacity)?;
        let batch_received = batch_fds.len();
        all_fds.push_all(batch_fds);

        if batch_bytes.is_empty() {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                format!(
                    "truncated descriptor transfer: expected {}, received {}",
                    grant.count,
                    all_fds.len()
                ),
            ));
        }

        let header: BatchHeader = decode_object(&batch_bytes, "batch header")?;
        if header.batch != expected_batch {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "unexpected batch index {}, expected {expected_batch}",
                    header.batch
                ),
            ));
        }
        if header.count == 0 || header.count > MAX_FDS_PER_BATCH {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "batch {} count {} must be in 1..={MAX_FDS_PER_BATCH}",
                    header.batch, header.count
                ),
            ));
        }
        if batch_received != header.count {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "batch {} declared {} descriptor(s), received {batch_received}",
                    header.batch, header.count
                ),
            ));
        }
        if all_fds.len() > grant.count {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "received {} descriptor(s), exceeding grant count {}",
                    all_fds.len(),
                    grant.count
                ),
            ));
        }
        expected_batch += 1;
    }

    let (tail_bytes, tail_fds) = recv_packet(socket_fd, MAX_BATCH_BYTES, cmsg_capacity)?;
    let tail_fd_count = tail_fds.len();
    all_fds.push_all(tail_fds);
    if !tail_bytes.is_empty() || tail_fd_count > 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "unexpected trailing packet ({} byte(s), {tail_fd_count} descriptor(s)) after complete grant",
                tail_bytes.len()
            ),
        ));
    }

    Ok(ReceivedGrant {
        grant,
        fds: all_fds,
    })
}

/// Check that a handoff uses a connected local packet socket before acquiring any resources.
///
/// # Errors
/// Returns an error when the descriptor or either endpoint cannot be verified.
pub fn validate_seqpacket_socket(socket_fd: RawFd) -> io::Result<()> {
    if socket_fd < 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("invalid socket descriptor {socket_fd}"),
        ));
    }
    let local: SockaddrStorage = getsockname(socket_fd).map_err(|err| {
        io::Error::new(
            ErrorKind::InvalidInput,
            format!("handoff fd {socket_fd} is not a valid socket: {err}"),
        )
    })?;
    if local.family() != Some(AddressFamily::Unix) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "handoff socket must use AF_UNIX",
        ));
    }
    let peer: SockaddrStorage = getpeername(socket_fd).map_err(|err| {
        io::Error::new(
            ErrorKind::InvalidInput,
            format!("handoff socket fd {socket_fd} is not connected: {err}"),
        )
    })?;
    if peer.family() != Some(AddressFamily::Unix) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "handoff socket peer must use AF_UNIX",
        ));
    }

    let stat = fstat(socket_fd).map_err(io::Error::from)?;
    verify_unix_seqpacket_inode(stat.st_ino)
}

fn verify_unix_seqpacket_inode(inode: u64) -> io::Result<()> {
    let table = fs::read_to_string("/proc/self/net/unix")?;
    let expected_type = SockType::SeqPacket as u32;
    for line in table.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let (Some(_num), Some(_refcnt), Some(_proto), Some(_flags), Some(ty), Some(st), Some(ino)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        if ino.parse::<u64>().ok() != Some(inode) {
            continue;
        }
        let sock_type = u32::from_str_radix(ty, 16).map_err(|_| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("malformed socket type {ty:?} in /proc/self/net/unix"),
            )
        })?;
        let state = u32::from_str_radix(st, 16).map_err(|_| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("malformed socket state {st:?} in /proc/self/net/unix"),
            )
        })?;
        if sock_type != expected_type {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("handoff socket must be SOCK_SEQPACKET, got type {sock_type}"),
            ));
        }
        if state != UNIX_STATE_CONNECTED {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("handoff socket must be connected, got state {state}"),
            ));
        }
        return Ok(());
    }
    Err(io::Error::new(
        ErrorKind::InvalidInput,
        format!("handoff socket inode {inode} not found in /proc/self/net/unix"),
    ))
}

fn send_packet(socket_fd: RawFd, payload: &[u8], fds: &[RawFd]) -> io::Result<()> {
    let iov = [IoSlice::new(payload)];
    let cmsg_storage = [ControlMessage::ScmRights(fds)];
    let cmsgs: &[ControlMessage<'_>] = if fds.is_empty() { &[] } else { &cmsg_storage };
    loop {
        match sendmsg::<UnixAddr>(socket_fd, &iov, cmsgs, MsgFlags::MSG_NOSIGNAL, None) {
            Ok(sent) if sent == payload.len() => return Ok(()),
            Ok(sent) => {
                return Err(io::Error::new(
                    ErrorKind::WriteZero,
                    format!(
                        "short SEQPACKET sendmsg: sent {sent} of {} byte(s)",
                        payload.len()
                    ),
                ));
            }
            Err(Errno::EINTR) => continue,
            Err(err) => return Err(io::Error::from(err)),
        }
    }
}

fn recv_packet(
    socket_fd: BorrowedFd<'_>,
    max_bytes: usize,
    cmsg_capacity: usize,
) -> io::Result<(Vec<u8>, ReceivedFds)> {
    let mut payload = vec![0u8; max_bytes];
    let mut storage = vec![MaybeUninit::uninit(); cmsg_capacity];
    // Linux may install some rights even when it reports MSG_CTRUNC.
    // Own the ancillary buffer through every error return. Its destructor
    // closes any rights we have not moved into the completed grant.
    let mut control = RecvAncillaryBuffer::new(&mut storage);
    loop {
        let mut iov = [IoSliceMut::new(&mut payload)];
        let msg = match recvmsg(socket_fd, &mut iov, &mut control, RecvFlags::CMSG_CLOEXEC) {
            Ok(msg) => msg,
            Err(rustix::io::Errno::INTR) => continue,
            Err(err) => return Err(io::Error::from(err)),
        };
        if msg.flags.contains(ReturnFlags::TRUNC) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "handoff payload truncated (MSG_TRUNC)",
            ));
        }
        if msg.flags.contains(ReturnFlags::CTRUNC) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "handoff control data truncated (MSG_CTRUNC)",
            ));
        }
        let allowed = ReturnFlags::CMSG_CLOEXEC | ReturnFlags::EOR;
        let unexpected_flags = msg.flags.difference(allowed);
        if !unexpected_flags.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("unexpected recvmsg flags: {unexpected_flags:?}"),
            ));
        }
        let mut received_fds = ReceivedFds::default();
        let mut invalid = None;
        // Drain the original iterator to completion even on invalid content.
        // Later control messages may carry additional installed descriptors.
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                if !received_fds.is_empty() {
                    invalid = Some("multiple SCM_RIGHTS control messages in one packet");
                }
                received_fds.0.extend(fds.map(IntoRawFd::into_raw_fd));
                if received_fds.is_empty() {
                    invalid = Some("empty SCM_RIGHTS control message");
                }
            } else {
                invalid = Some("unexpected non-SCM_RIGHTS ancillary message");
            }
        }
        if let Some(reason) = invalid {
            return Err(io::Error::new(ErrorKind::InvalidData, reason));
        }

        for &fd in received_fds.as_slice() {
            if fd < 0 {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("received negative file descriptor {fd}"),
                ));
            }
            let flags = fcntl(fd, FcntlArg::F_GETFD).map_err(io::Error::from)?;
            if !FdFlag::from_bits_truncate(flags).contains(FdFlag::FD_CLOEXEC) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("received descriptor {fd} is missing FD_CLOEXEC"),
                ));
            }
        }

        let len = msg.bytes;
        payload.truncate(len);
        return Ok((payload, received_fds));
    }
}

#[cfg(test)]
mod tests {
    mod controls;
    use super::*;
    use crate::lock_probe::{assert_closed, assert_only_handle};
    use nix::sys::socket::{SockFlag, socket, socketpair};
    use psiv_testkit::scratch_dir;
    use std::os::fd::OwnedFd;
    use std::thread;

    fn seqpacket_pair() -> (OwnedFd, OwnedFd) {
        socketpair(
            AddressFamily::Unix,
            SockType::SeqPacket,
            None,
            SockFlag::SOCK_CLOEXEC,
        )
        .unwrap()
    }

    fn locked_temp_file(dir: &std::path::Path, name: &str) -> (PathBuf, File) {
        let path = dir.join(name);
        let file = File::create(&path).unwrap();
        file.try_lock().unwrap();
        (path, file)
    }

    #[test]
    fn round_trip_zero_descriptors() {
        let (parent, child) = seqpacket_pair();
        let grant = Grant {
            path: PathBuf::from("/tmp/psiv-nested.lock"),
            lock_class: "exclusive".into(),
            slots: 3,
            nested: true,
            count: 0,
        };
        send_grant(child.as_raw_fd(), &grant, Vec::new()).unwrap();
        let received = recv_grant(&parent).unwrap();
        assert_eq!(received.grant, grant);
        assert!(received.fds.is_empty());
    }

    #[test]
    fn round_trip_preserves_flock_and_sets_cloexec() {
        let dir = scratch_dir("handoff-unit-lock");
        let (path, file) = locked_temp_file(dir.path(), "heavy.lock");
        let (parent, child) = seqpacket_pair();
        let grant = Grant {
            path: path.clone(),
            lock_class: "exclusive".into(),
            slots: 3,
            nested: false,
            count: 1,
        };

        send_grant(child.as_raw_fd(), &grant, vec![file]).unwrap();
        // Opening the probe can reuse the sender's descriptor number.
        // The socket queue must be the sole owner of the locked description.
        let probe = File::open(&path).unwrap();
        assert_only_handle(&probe);
        drop(child);
        assert!(matches!(
            probe.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));

        let received = recv_grant(&parent).unwrap();
        assert_eq!(received.grant, grant);
        assert_eq!(received.fds.len(), 1);
        let fd = received.fds.as_slice()[0];
        let fd_flags = fcntl(fd, FcntlArg::F_GETFD).unwrap();
        assert!(FdFlag::from_bits_truncate(fd_flags).contains(FdFlag::FD_CLOEXEC));

        // Lock remains held by receiver until received fds are closed.
        assert!(matches!(
            probe.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        received.fds.close_all();
        // A newly opened, unrelated file may now occupy the receiver's slot.
        let _unrelated = File::open(dir.path()).unwrap();
        assert_closed(&probe);
    }

    #[test]
    fn multi_batch_with_small_batch_size() {
        let dir = scratch_dir("handoff-unit-batch");
        // First test 4 batches with small batch size (10 = 3+3+3+1).
        let (parent, child) = seqpacket_pair();
        let mut files = Vec::new();
        let mut paths = Vec::new();
        for idx in 0..10 {
            let (p, f) = locked_temp_file(dir.path(), &format!("small-{idx}.lock"));
            paths.push(p);
            files.push(f);
        }
        let grant = Grant {
            path: paths[0].clone(),
            lock_class: "build".into(),
            slots: 0,
            nested: false,
            count: files.len(),
        };
        let grant_clone = grant.clone();
        let sender = thread::spawn(move || {
            send_grant_with_batch_size(child.as_raw_fd(), &grant_clone, files, 3).unwrap();
        });
        let received = recv_grant(&parent).unwrap();
        sender.join().unwrap();
        assert_eq!(received.grant, grant);
        assert_eq!(received.fds.len(), 10);
        for path in &paths {
            let probe = File::open(path).unwrap();
            assert!(matches!(
                probe.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
        }
        received.fds.close_all();
        for path in &paths {
            let probe = File::open(path).unwrap();
            assert_closed(&probe);
        }
    }

    #[test]
    fn rejects_non_seqpacket_and_unconnected_sockets_and_closes_files() {
        let dir = scratch_dir("handoff-unit-sock");
        let (path, file) = locked_temp_file(dir.path(), "bad-sock.lock");
        let grant = Grant {
            path: path.clone(),
            lock_class: "exclusive".into(),
            slots: 1,
            nested: false,
            count: 1,
        };

        // SOCK_STREAM must be rejected, and `file` must be closed so the lock releases.
        let (stream_a, _stream_b) = socketpair(
            AddressFamily::Unix,
            SockType::Stream,
            None,
            SockFlag::SOCK_CLOEXEC,
        )
        .unwrap();
        let err = send_grant(stream_a.as_raw_fd(), &grant, vec![file]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert_closed(&File::open(&path).unwrap());

        // SOCK_DGRAM must be rejected.
        let (path2, file2) = locked_temp_file(dir.path(), "bad-sock2.lock");
        let (dgram_a, _dgram_b) = socketpair(
            AddressFamily::Unix,
            SockType::Datagram,
            None,
            SockFlag::SOCK_CLOEXEC,
        )
        .unwrap();
        let err = send_grant(dgram_a.as_raw_fd(), &grant, vec![file2]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert_closed(&File::open(&path2).unwrap());

        // Unconnected SOCK_SEQPACKET must be rejected.
        let (path3, file3) = locked_temp_file(dir.path(), "bad-sock3.lock");
        let unconn = socket(
            AddressFamily::Unix,
            SockType::SeqPacket,
            SockFlag::SOCK_CLOEXEC,
            None,
        )
        .unwrap();
        let err = send_grant(unconn.as_raw_fd(), &grant, vec![file3]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert_closed(&File::open(&path3).unwrap());
    }

    #[test]
    fn rejects_invalid_grants_and_mismatched_counts_and_closes_files() {
        let dir = scratch_dir("handoff-unit-invalid");
        let (parent, child) = seqpacket_pair();
        let (path, file) = locked_temp_file(dir.path(), "mismatch.lock");

        // Mismatched count closes the supplied file.
        let bad_count = Grant {
            path: path.clone(),
            lock_class: "exclusive".into(),
            slots: 1,
            nested: false,
            count: 2,
        };
        let err = send_grant(child.as_raw_fd(), &bad_count, vec![file]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert_closed(&File::open(&path).unwrap());

        // Relative path rejected.
        let rel_grant = Grant {
            path: PathBuf::from("relative/heavy.lock"),
            lock_class: "exclusive".into(),
            slots: 1,
            nested: true,
            count: 0,
        };
        assert_eq!(
            send_grant(child.as_raw_fd(), &rel_grant, Vec::new())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );

        // Empty class rejected.
        let empty_class = Grant {
            path: path.clone(),
            lock_class: String::new(),
            slots: 1,
            nested: true,
            count: 0,
        };
        assert_eq!(
            send_grant(child.as_raw_fd(), &empty_class, Vec::new())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );

        drop(child);
        // Peer saw no packets (EOF before grant).
        assert_eq!(
            recv_grant(&parent).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn receiver_rejects_truncation_partial_batches_and_trailing_packets_closing_fds() {
        let dir = scratch_dir("handoff-unit-recv-err");

        // 1. MSG_TRUNC on oversized payload still closes any attached FDs.
        let (parent, child) = seqpacket_pair();
        let (path1, file1) = locked_temp_file(dir.path(), "trunc.lock");
        let oversized = vec![b'x'; 128];
        send_packet(child.as_raw_fd(), &oversized, &[file1.as_raw_fd()]).unwrap();
        drop(file1);
        drop(child);
        let err = recv_grant_with_limits(
            parent.as_fd(),
            32,
            cmsg_space::<[RawFd; MAX_FDS_PER_BATCH + 1]>(),
        )
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("MSG_TRUNC"));
        // Lock was released because receiver closed the delivered fd on rejection.
        assert_closed(&File::open(&path1).unwrap());

        // 2. Partial batch (grant claims 2 fds, sender sends 1 then EOF) closes received fd.
        let (parent, child) = seqpacket_pair();
        let (path2, file2) = locked_temp_file(dir.path(), "partial.lock");
        let grant_json = serde_json::to_vec(&Grant {
            path: path2.clone(),
            lock_class: "build".into(),
            slots: 0,
            nested: false,
            count: 2,
        })
        .unwrap();
        send_packet(child.as_raw_fd(), &grant_json, &[file2.as_raw_fd()]).unwrap();
        drop(file2);
        drop(child);
        let err = recv_grant(&parent).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
        assert_closed(&File::open(&path2).unwrap());

        // 3. Trailing packet after complete grant rejects and closes all received fds.
        let (parent, child) = seqpacket_pair();
        let (path3, file3) = locked_temp_file(dir.path(), "trailing.lock");
        let grant_json = serde_json::to_vec(&Grant {
            path: path3.clone(),
            lock_class: "build".into(),
            slots: 0,
            nested: false,
            count: 1,
        })
        .unwrap();
        send_packet(child.as_raw_fd(), &grant_json, &[file3.as_raw_fd()]).unwrap();
        send_packet(child.as_raw_fd(), b"extra", &[]).unwrap();
        drop(file3);
        drop(child);
        let err = recv_grant(&parent).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("trailing"));
        assert_closed(&File::open(&path3).unwrap());

        // 4. Unknown JSON field rejected and closes attached fd.
        let (parent, child) = seqpacket_pair();
        let (path4, file4) = locked_temp_file(dir.path(), "unknown-field.lock");
        let bad_json = format!(
            r#"{{"path":"{}","class":"build","slots":0,"nested":false,"count":1,"extra":true}}"#,
            path4.display()
        );
        send_packet(child.as_raw_fd(), bad_json.as_bytes(), &[file4.as_raw_fd()]).unwrap();
        drop(file4);
        drop(child);
        let err = recv_grant(&parent).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert_closed(&File::open(&path4).unwrap());

        // 5. Wrong batch index in continuation packet closes all earlier + current fds.
        let (parent, child) = seqpacket_pair();
        let (path5a, file5a) = locked_temp_file(dir.path(), "batch-a.lock");
        let (path5b, file5b) = locked_temp_file(dir.path(), "batch-b.lock");
        let grant_json = serde_json::to_vec(&Grant {
            path: path5a.clone(),
            lock_class: "build".into(),
            slots: 0,
            nested: false,
            count: 2,
        })
        .unwrap();
        send_packet(child.as_raw_fd(), &grant_json, &[file5a.as_raw_fd()]).unwrap();
        let bad_batch = serde_json::to_vec(&BatchHeader { batch: 2, count: 1 }).unwrap();
        send_packet(child.as_raw_fd(), &bad_batch, &[file5b.as_raw_fd()]).unwrap();
        drop(file5a);
        drop(file5b);
        drop(child);
        let err = recv_grant(&parent).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert_closed(&File::open(&path5a).unwrap());
        assert_closed(&File::open(&path5b).unwrap());
    }
}
