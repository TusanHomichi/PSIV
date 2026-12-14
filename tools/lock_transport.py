"""Linux-only AF_UNIX SOCK_SEQPACKET + SCM_RIGHTS transport for lock grants.

Policy-free caller transport: launches an argv prefix with an inherited
`SOCK_SEQPACKET` descriptor appended, passes child stderr straight through,
validates the complete JSON grant plus `0..N` batched non-inheritable file
descriptors, waits for child exit, and accepts only exit status 0 plus a
complete grant. Any failure closes every received descriptor without unlocking.

Stdlib only, Python 3, Linux.
"""

from __future__ import annotations

import array
import json
import os
import socket
import subprocess
import sys
from collections.abc import Iterable, Mapping, Sequence
from contextlib import suppress
from dataclasses import dataclass
from pathlib import Path
from typing import Any

#: Linux SCM_MAX_FD: maximum descriptors sent in one SCM_RIGHTS message.
MAX_FDS_PER_BATCH = 253
#: Maximum byte size of the initial JSON grant packet.
MAX_GRANT_BYTES = 16 * 1024
#: Maximum byte size of a continuation batch header packet.
MAX_BATCH_BYTES = 256
#: Maximum total descriptors accepted in a single handoff grant.
MAX_TOTAL_FDS = 4096

_FD_ITEMSIZE = array.array("i").itemsize
_GRANT_KEYS = frozenset(("path", "class", "slots", "nested", "count"))
_BATCH_KEYS = frozenset(("batch", "count"))
_MAX_U32 = 0xFFFF_FFFF


class TransportError(RuntimeError):
    """Base error for lock grant transport failures."""


class ProtocolError(TransportError):
    """Malformed, truncated, partial, or otherwise invalid handoff message."""


class _EofBeforeGrantError(ProtocolError):
    """Peer closed the socket cleanly before sending any grant packet."""


class ChildExitError(TransportError):
    """The lock helper child exited non-zero or was terminated by a signal."""

    def __init__(self, returncode: int, message: str, *, before_grant: bool = False) -> None:
        super().__init__(message)
        self.returncode = returncode
        self.before_grant = before_grant


@dataclass(frozen=True)
class LockGrant:
    """Validated grant metadata and received non-inheritable descriptors."""

    path: Path
    lock_class: str
    slots: int
    nested: bool
    handles: tuple[int, ...] = ()


def close_handles(handles: Iterable[int]) -> None:
    """Close every descriptor in `handles` without calling flock(LOCK_UN)."""
    for fd in handles:
        with suppress(OSError):
            os.close(fd)


def _require_linux_seqpacket() -> None:
    if sys.platform != "linux" or not all(
        hasattr(socket, attr)
        for attr in ("AF_UNIX", "SOCK_SEQPACKET", "SCM_RIGHTS", "MSG_CMSG_CLOEXEC")
    ):
        raise TransportError("lock handoff transport requires Linux AF_UNIX SOCK_SEQPACKET")


def _validate_seqpacket_socket(sock: socket.socket) -> None:
    if sock.family != socket.AF_UNIX:
        raise ProtocolError(f"handoff socket must use AF_UNIX, got family {sock.family}")
    try:
        sock_type = sock.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE)
    except OSError as error:
        raise ProtocolError(f"cannot inspect handoff socket type: {error}") from error
    if sock_type != socket.SOCK_SEQPACKET:
        raise ProtocolError(f"handoff socket must be SOCK_SEQPACKET, got type {sock_type}")


def _recv_packet(
    sock: socket.socket,
    max_bytes: int,
    cmsg_space: int,
) -> tuple[bytes, list[int]]:
    try:
        data, ancdata, msg_flags, _addr = sock.recvmsg(
            max_bytes,
            cmsg_space,
            socket.MSG_CMSG_CLOEXEC,
        )
    except OSError as error:
        raise TransportError(f"recvmsg failed on handoff socket: {error}") from error

    fds: list[int] = []
    unexpected_cmsg = False
    malformed_rights = False
    rights_cmsgs = 0

    # Extract every delivered descriptor before rejecting flags or framing so
    # that error paths never leak descriptors installed by the kernel.
    for cmsg_level, cmsg_type, cmsg_data in ancdata:
        if cmsg_level == socket.SOL_SOCKET and cmsg_type == socket.SCM_RIGHTS:
            rights_cmsgs += 1
            usable = len(cmsg_data) - (len(cmsg_data) % _FD_ITEMSIZE)
            if usable != len(cmsg_data) or usable == 0:
                malformed_rights = True
            arr = array.array("i")
            arr.frombytes(cmsg_data[:usable])
            fds.extend(arr)
        else:
            unexpected_cmsg = True

    try:
        if msg_flags & socket.MSG_TRUNC:
            raise ProtocolError("handoff payload truncated (MSG_TRUNC)")
        if msg_flags & socket.MSG_CTRUNC:
            raise ProtocolError("handoff control data truncated (MSG_CTRUNC)")
        allowed_flags = socket.MSG_CMSG_CLOEXEC | getattr(socket, "MSG_EOR", 0)
        unexpected_flags = msg_flags & ~allowed_flags
        if unexpected_flags:
            raise ProtocolError(f"unexpected recvmsg flags: {msg_flags:#x}")
        if unexpected_cmsg:
            raise ProtocolError("unexpected non-SCM_RIGHTS ancillary message")
        if malformed_rights:
            raise ProtocolError("malformed or empty SCM_RIGHTS control message")
        if rights_cmsgs > 1:
            raise ProtocolError(
                f"multiple SCM_RIGHTS control messages ({rights_cmsgs}) in one packet"
            )
        for fd in fds:
            if fd < 0:
                raise ProtocolError(f"received negative file descriptor {fd}")
            try:
                inheritable = os.get_inheritable(fd)
            except OSError as error:
                raise ProtocolError(
                    f"failed to inspect received descriptor {fd}: {error}"
                ) from error
            if inheritable:
                raise ProtocolError(f"received descriptor {fd} is missing FD_CLOEXEC")
    except BaseException:
        close_handles(fds)
        raise

    return data, fds


def _parse_json_object(raw: bytes, expected_keys: frozenset[str], label: str) -> dict[str, Any]:
    try:
        decoded = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise ProtocolError(f"invalid {label} JSON payload: {error}") from error
    if type(decoded) is not dict:
        raise ProtocolError(f"{label} payload must be a JSON object")
    keys = frozenset(decoded.keys())
    if keys != expected_keys:
        missing = sorted(expected_keys - keys)
        extra = sorted(keys - expected_keys)
        raise ProtocolError(
            f"unexpected {label} keys (missing={missing}, extra={extra})"
        )
    return decoded


def _parse_grant_header(raw: bytes) -> tuple[Path, str, int, bool, int]:
    obj = _parse_json_object(raw, _GRANT_KEYS, "grant")
    raw_path = obj["path"]
    if (
        type(raw_path) is not str
        or not raw_path
        or "\x00" in raw_path
        or not os.path.isabs(raw_path)
    ):
        raise ProtocolError("grant path must be a non-empty resolved absolute path")

    lock_class = obj["class"]
    if (
        type(lock_class) is not str
        or not lock_class
        or lock_class.strip() != lock_class
        or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in lock_class)
    ):
        raise ProtocolError(
            "grant class must be a non-empty trimmed string without control characters"
        )

    slots = obj["slots"]
    if type(slots) is not int or not (0 <= slots <= _MAX_U32):
        raise ProtocolError(f"grant slots must be an integer in 0..{_MAX_U32}")

    nested = obj["nested"]
    if type(nested) is not bool:
        raise ProtocolError("grant nested must be a boolean")

    count = obj["count"]
    if type(count) is not int or not (0 <= count <= MAX_TOTAL_FDS):
        raise ProtocolError(f"grant count must be an integer in 0..{MAX_TOTAL_FDS}")

    return Path(raw_path), lock_class, slots, nested, count


def _parse_batch_header(raw: bytes) -> tuple[int, int]:
    obj = _parse_json_object(raw, _BATCH_KEYS, "batch header")
    batch = obj["batch"]
    count = obj["count"]
    if type(batch) is not int or batch < 1:
        raise ProtocolError("batch index must be a positive integer")
    if type(count) is not int or not (1 <= count <= MAX_FDS_PER_BATCH):
        raise ProtocolError(f"batch count must be an integer in 1..{MAX_FDS_PER_BATCH}")
    return batch, count


def _recv_grant_with_limits(
    sock: socket.socket,
    max_grant_bytes: int,
    cmsg_space: int,
) -> LockGrant:
    _require_linux_seqpacket()
    _validate_seqpacket_socket(sock)

    all_fds: list[int] = []
    try:
        data, first_fds = _recv_packet(sock, max_grant_bytes, cmsg_space)
        all_fds.extend(first_fds)

        if not data:
            if all_fds:
                raise ProtocolError("empty grant packet with attached descriptors")
            raise _EofBeforeGrantError("unexpected EOF before grant packet")

        path, lock_class, slots, nested, count = _parse_grant_header(data)

        if count == 0:
            if all_fds:
                raise ProtocolError(f"grant declared 0 descriptors, received {len(all_fds)}")
        else:
            if not all_fds:
                raise ProtocolError(
                    f"grant declared {count} descriptor(s), first packet carried 0"
                )
            if len(all_fds) > count or len(all_fds) > MAX_FDS_PER_BATCH:
                raise ProtocolError(
                    f"first packet carried {len(all_fds)} descriptor(s), exceeding "
                    f"expected {min(count, MAX_FDS_PER_BATCH)}"
                )

        expected_batch = 1
        while len(all_fds) < count:
            batch_data, batch_fds = _recv_packet(sock, MAX_BATCH_BYTES, cmsg_space)
            batch_received = len(batch_fds)
            all_fds.extend(batch_fds)

            if not batch_data:
                raise ProtocolError(
                    f"truncated descriptor transfer: expected {count}, received {len(all_fds)}"
                )

            batch_idx, batch_count = _parse_batch_header(batch_data)
            if batch_idx != expected_batch:
                raise ProtocolError(
                    f"unexpected batch index {batch_idx}, expected {expected_batch}"
                )
            if batch_received != batch_count:
                raise ProtocolError(
                    f"batch {batch_idx} declared {batch_count} descriptor(s), "
                    f"received {batch_received}"
                )
            if len(all_fds) > count:
                raise ProtocolError(
                    f"received {len(all_fds)} descriptor(s), exceeding grant count {count}"
                )
            expected_batch += 1

        tail_data, tail_fds = _recv_packet(sock, MAX_BATCH_BYTES, cmsg_space)
        all_fds.extend(tail_fds)
        if tail_data or tail_fds:
            raise ProtocolError(
                f"unexpected trailing packet ({len(tail_data)} byte(s), "
                f"{len(tail_fds)} descriptor(s)) after complete grant"
            )

        return LockGrant(
            path=path,
            lock_class=lock_class,
            slots=slots,
            nested=nested,
            handles=tuple(all_fds),
        )
    except BaseException:
        close_handles(all_fds)
        raise


def recv_grant(sock: socket.socket) -> LockGrant:
    """Receive and validate a complete lock grant from a connected SEQPACKET socket."""
    _require_linux_seqpacket()
    cmsg_space = socket.CMSG_SPACE((MAX_FDS_PER_BATCH + 1) * _FD_ITEMSIZE)
    return _recv_grant_with_limits(sock, MAX_GRANT_BYTES, cmsg_space)


def acquire_grant(
    argv_prefix: Sequence[str | os.PathLike[str]],
    *,
    env: Mapping[str, str] | None = None,
    cwd: str | os.PathLike[str] | None = None,
    stderr: Any = None,
    stdout: Any = subprocess.DEVNULL,
) -> LockGrant:
    """Run a lock-acquiring child with a SEQPACKET socket fd appended to `argv_prefix`.

    Child stderr passes through directly (`stderr=None` inherits parent stderr).
    Waits for the child to exit and accepts only exit status 0 plus a complete,
    validated grant. Every failure closes all received descriptors.
    """
    _require_linux_seqpacket()
    cmd = [os.fspath(arg) for arg in argv_prefix]
    if not cmd:
        raise ValueError("argv_prefix must not be empty")

    parent_sock, child_sock = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    proc: subprocess.Popen[bytes] | None = None
    grant: LockGrant | None = None
    try:
        child_fd = child_sock.fileno()
        try:
            proc = subprocess.Popen(
                [*cmd, str(child_fd)],
                stdin=subprocess.DEVNULL,
                stdout=stdout,
                stderr=stderr,
                pass_fds=(child_fd,),
                close_fds=True,
                env=env,
                cwd=cwd,
            )
        except OSError as error:
            raise TransportError(f"failed to start lock helper {cmd[0]!r}: {error}") from error
        finally:
            child_sock.close()

        recv_error: TransportError | None = None
        try:
            grant = recv_grant(parent_sock)
        except TransportError as error:
            recv_error = error
        finally:
            # Close our end before waiting so a buggy child blocked in sendmsg
            # receives EPIPE rather than deadlocking with proc.wait().
            parent_sock.close()

        returncode = proc.wait()
        if returncode != 0:
            if grant is not None:
                handles = grant.handles
                grant = None
                close_handles(handles)
                raise ChildExitError(
                    returncode,
                    f"lock helper exited with status {returncode} after sending grant",
                )
            if isinstance(recv_error, _EofBeforeGrantError) or recv_error is None:
                raise ChildExitError(
                    returncode,
                    f"lock helper exited with status {returncode}",
                    before_grant=True,
                )
            raise ChildExitError(
                returncode,
                f"lock helper exited with status {returncode} after invalid handoff: {recv_error}",
            ) from recv_error

        if recv_error is not None:
            raise recv_error
        assert grant is not None
        completed = grant
        grant = None
        return completed
    except BaseException:
        if grant is not None:
            close_handles(grant.handles)
        with suppress(OSError):
            child_sock.close()
        with suppress(OSError):
            parent_sock.close()
        if proc is not None and proc.poll() is None:
            # An interrupted receive must also interrupt a blocked flock.
            # Closing the peer alone cannot wake a helper in the kernel.
            with suppress(OSError):
                proc.kill()
            with suppress(OSError):
                proc.wait()
        raise
