"""Tests for tools/lock_transport.py: live child->parent lock survival, batching, and failures.

    PYTHONPATH=. python3 -m unittest tests.test_gate_lock_transport -v

Uses only synthetic temporary lock files and stdlib Python helpers; builds no
binary and touches no repository locks.
"""

from __future__ import annotations

import array
import errno
import fcntl
import json
import os
import socket
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

from tools.lock_transport import (
    MAX_FDS_PER_BATCH,
    MAX_GRANT_BYTES,
    MAX_TOTAL_FDS,
    ChildExitError,
    ProtocolError,
    TransportError,
    _recv_grant_with_limits,
    acquire_grant,
    close_handles,
    recv_grant,
)

_CHILD_SCRIPT = textwrap.dedent(
    """\
    import array
    import fcntl
    import json
    import os
    import socket
    import sys

    def send_packet(sock, payload, fds):
        anc = []
        if fds:
            anc.append((socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", fds)))
        sent = sock.sendmsg([payload], anc, socket.MSG_NOSIGNAL)
        assert sent == len(payload)

    def open_locked(path, shared=False):
        fd = os.open(path, os.O_CREAT | os.O_RDWR | os.O_CLOEXEC, 0o600)
        fcntl.flock(fd, (fcntl.LOCK_SH if shared else fcntl.LOCK_EX) | fcntl.LOCK_NB)
        return fd

    mode = sys.argv[1]
    work_dir = sys.argv[2]
    count = int(sys.argv[3])
    batch_size = int(sys.argv[4])
    sock_fd = int(sys.argv[-1])
    sock = socket.socket(fileno=sock_fd)

    if mode == "stderr_and_grant":
        sys.stderr.write("waiting for heavy lock...\\n")
        sys.stderr.flush()
        sys.stdout.write("stdout noise must be ignored\\n")
        sys.stdout.flush()
        p0 = os.path.join(work_dir, "lock-0000.lock")
        p1 = os.path.join(work_dir, "lock-0001.lock")
        fds = [open_locked(p0, shared=True), open_locked(p1, shared=False)]
        grant = json.dumps({
            "path": p0,
            "class": "build",
            "slots": 0,
            "nested": False,
            "count": 2,
        }).encode("utf-8")
        send_packet(sock, grant, fds)
        sock.shutdown(socket.SHUT_WR)
        for fd in fds:
            os.close(fd)
        sock.close()
        sys.exit(0)

    if mode == "zero":
        grant = json.dumps({
            "path": os.path.join(work_dir, "nested.lock"),
            "class": "exclusive",
            "slots": 3,
            "nested": True,
            "count": 0,
        }).encode("utf-8")
        send_packet(sock, grant, [])
        sock.shutdown(socket.SHUT_WR)
        sock.close()
        sys.exit(0)

    if mode == "many":
        fds = []
        paths = []
        for idx in range(count):
            path = os.path.join(work_dir, f"lock-{idx:04d}.lock")
            paths.append(path)
            fds.append(open_locked(path, shared=False))
        grant = json.dumps({
            "path": paths[0],
            "class": "godot",
            "slots": 4,
            "nested": False,
            "count": count,
        }).encode("utf-8")
        first = fds[:batch_size]
        send_packet(sock, grant, first)
        batch_idx = 1
        for offset in range(batch_size, len(fds), batch_size):
            chunk = fds[offset:offset + batch_size]
            header = json.dumps({"batch": batch_idx, "count": len(chunk)}).encode("utf-8")
            send_packet(sock, header, chunk)
            batch_idx += 1
        sock.shutdown(socket.SHUT_WR)
        for fd in fds:
            os.close(fd)
        sock.close()
        sys.exit(0)

    if mode == "grant_then_fail":
        path = os.path.join(work_dir, "lock-0000.lock")
        fd = open_locked(path, shared=False)
        grant = json.dumps({
            "path": path,
            "class": "exclusive",
            "slots": 1,
            "nested": False,
            "count": 1,
        }).encode("utf-8")
        send_packet(sock, grant, [fd])
        sock.shutdown(socket.SHUT_WR)
        os.close(fd)
        sock.close()
        sys.stderr.write("late failure\\n")
        sys.exit(2)

    if mode == "fail_without_grant":
        sys.stderr.write("refused by ancestor\\n")
        sock.close()
        sys.exit(2)

    if mode == "exit_zero_without_grant":
        sock.close()
        sys.exit(0)

    if mode == "partial_then_exit_zero":
        path = os.path.join(work_dir, "lock-0000.lock")
        fd = open_locked(path, shared=False)
        grant = json.dumps({
            "path": path,
            "class": "build",
            "slots": 0,
            "nested": False,
            "count": 2,
        }).encode("utf-8")
        send_packet(sock, grant, [fd])
        sock.shutdown(socket.SHUT_WR)
        os.close(fd)
        sock.close()
        sys.exit(0)

    raise SystemExit(99)
    """
)


def _open_fd_set() -> set[int]:
    return {int(name) for name in os.listdir("/proc/self/fd")}


def _try_flock_free(path: Path, shared: bool = False) -> bool:
    fd = os.open(path, os.O_RDWR)
    try:
        try:
            fcntl.flock(fd, (fcntl.LOCK_SH if shared else fcntl.LOCK_EX) | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        except OSError as error:
            if error.errno in (errno.EAGAIN, errno.EWOULDBLOCK):
                return False
            raise
        return True
    finally:
        os.close(fd)


def _fd_has_flock(fd: int, mode: str) -> bool:
    text = Path(f"/proc/self/fdinfo/{fd}").read_text(encoding="utf-8")
    for line in text.splitlines():
        fields = line.split()
        if fields[:1] == ["lock:"] and fields[2:5] == ["FLOCK", "ADVISORY", mode]:
            return True
    return False


def _send_raw(sock: socket.socket, payload: bytes, fds: list[int] | None = None) -> None:
    anc = []
    if fds:
        anc.append((socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", fds)))
    sent = sock.sendmsg([payload], anc, socket.MSG_NOSIGNAL)
    assert sent == len(payload)


def _make_locked_file(work_dir: Path, name: str) -> tuple[Path, int]:
    path = work_dir / name
    fd = os.open(path, os.O_CREAT | os.O_RDWR | os.O_CLOEXEC, 0o600)
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    return path, fd


@unittest.skipUnless(sys.platform == "linux", "lock_transport is Linux-only")
class LockTransportCase(unittest.TestCase):
    def _helper_argv(
        self, mode: str, work_dir: Path, count: int = 0, batch_size: int = MAX_FDS_PER_BATCH
    ) -> list[str]:
        return [
            sys.executable,
            "-c",
            _CHILD_SCRIPT,
            mode,
            str(work_dir),
            str(count),
            str(batch_size),
        ]

    def test_live_child_to_parent_lock_survival_release_cloexec_and_stderr(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            stderr_path = work_dir / "stderr.log"
            before_fds = _open_fd_set()
            with open(stderr_path, "wb") as stderr_file:
                grant = acquire_grant(
                    self._helper_argv("stderr_and_grant", work_dir),
                    stderr=stderr_file,
                )
            try:
                self.assertEqual(grant.path, work_dir / "lock-0000.lock")
                self.assertEqual(grant.lock_class, "build")
                self.assertEqual(grant.slots, 0)
                self.assertFalse(grant.nested)
                self.assertEqual(len(grant.handles), 2)
                for fd in grant.handles:
                    self.assertFalse(os.get_inheritable(fd))

                # Child has exited; locks must survive in the parent process.
                self.assertTrue(_fd_has_flock(grant.handles[0], "READ"))
                self.assertTrue(_fd_has_flock(grant.handles[1], "WRITE"))
                self.assertFalse(_try_flock_free(work_dir / "lock-0000.lock", shared=False))
                self.assertFalse(_try_flock_free(work_dir / "lock-0001.lock", shared=True))
                self.assertEqual(
                    stderr_path.read_text(encoding="utf-8"),
                    "waiting for heavy lock...\n",
                )
            finally:
                close_handles(grant.handles)

            self.assertTrue(_try_flock_free(work_dir / "lock-0000.lock", shared=False))
            self.assertTrue(_try_flock_free(work_dir / "lock-0001.lock", shared=False))
            self.assertEqual(_open_fd_set(), before_fds)

    def test_live_child_zero_descriptors_nested_grant(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            before_fds = _open_fd_set()
            grant = acquire_grant(self._helper_argv("zero", work_dir))
            self.assertEqual(grant.path, work_dir / "nested.lock")
            self.assertEqual(grant.lock_class, "exclusive")
            self.assertEqual(grant.slots, 3)
            self.assertTrue(grant.nested)
            self.assertEqual(grant.handles, ())
            self.assertEqual(_open_fd_set(), before_fds)

    def test_live_child_more_than_253_descriptors_across_batches(self):
        count = MAX_FDS_PER_BATCH + 7  # 260 descriptors -> 2 batches (253 + 7)
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            before_fds = _open_fd_set()
            grant = acquire_grant(self._helper_argv("many", work_dir, count=count))
            try:
                self.assertEqual(grant.lock_class, "godot")
                self.assertEqual(grant.slots, 4)
                self.assertFalse(grant.nested)
                self.assertEqual(len(grant.handles), count)
                for fd in grant.handles:
                    self.assertFalse(os.get_inheritable(fd))
                for idx in range(count):
                    self.assertFalse(
                        _try_flock_free(work_dir / f"lock-{idx:04d}.lock"),
                        f"lock {idx} did not survive child exit",
                    )
            finally:
                close_handles(grant.handles)

            for idx in range(count):
                self.assertTrue(_try_flock_free(work_dir / f"lock-{idx:04d}.lock"))
            self.assertEqual(_open_fd_set(), before_fds)

    def test_live_child_four_batches_with_small_chunk_size(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            before_fds = _open_fd_set()
            grant = acquire_grant(
                self._helper_argv("many", work_dir, count=10, batch_size=3)
            )
            try:
                self.assertEqual(len(grant.handles), 10)
                for idx in range(10):
                    self.assertFalse(_try_flock_free(work_dir / f"lock-{idx:04d}.lock"))
            finally:
                close_handles(grant.handles)

            for idx in range(10):
                self.assertTrue(_try_flock_free(work_dir / f"lock-{idx:04d}.lock"))
            self.assertEqual(_open_fd_set(), before_fds)

    def test_child_nonzero_exit_after_complete_grant_closes_all_fds(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            stderr_path = work_dir / "stderr.log"
            before_fds = _open_fd_set()
            with open(stderr_path, "wb") as stderr_file:
                with self.assertRaises(ChildExitError) as ctx:
                    acquire_grant(
                        self._helper_argv("grant_then_fail", work_dir),
                        stderr=stderr_file,
                    )
            self.assertEqual(ctx.exception.returncode, 2)
            self.assertFalse(ctx.exception.before_grant)
            self.assertEqual(stderr_path.read_text(encoding="utf-8"), "late failure\n")
            self.assertTrue(_try_flock_free(work_dir / "lock-0000.lock"))
            self.assertEqual(_open_fd_set(), before_fds)

    def test_child_nonzero_exit_without_grant_preserves_returncode_and_stderr(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            stderr_path = work_dir / "stderr.log"
            before_fds = _open_fd_set()
            with open(stderr_path, "wb") as stderr_file:
                with self.assertRaises(ChildExitError) as ctx:
                    acquire_grant(
                        self._helper_argv("fail_without_grant", work_dir),
                        stderr=stderr_file,
                    )
            self.assertTrue(ctx.exception.before_grant)
            self.assertEqual(ctx.exception.returncode, 2)
            self.assertEqual(stderr_path.read_text(encoding="utf-8"), "refused by ancestor\n")
            self.assertEqual(_open_fd_set(), before_fds)

    def test_child_exit_zero_without_grant_or_partial_grant_rejected_and_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            before_fds = _open_fd_set()
            with self.assertRaises(ProtocolError):
                acquire_grant(self._helper_argv("exit_zero_without_grant", work_dir))
            self.assertEqual(_open_fd_set(), before_fds)

            with self.assertRaises(ProtocolError):
                acquire_grant(self._helper_argv("partial_then_exit_zero", work_dir))
            self.assertTrue(_try_flock_free(work_dir / "lock-0000.lock"))
            self.assertEqual(_open_fd_set(), before_fds)

    def test_rejects_empty_argv_and_missing_executable(self):
        with self.assertRaises(ValueError):
            acquire_grant([])
        with self.assertRaises(TransportError):
            acquire_grant(["/nonexistent-psiv-lock-helper-binary"])

    def test_rejects_msg_trunc_and_closes_attached_fds(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            before_fds = _open_fd_set()
            parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            try:
                path, lock_fd = _make_locked_file(work_dir, "trunc.lock")
                try:
                    _send_raw(child, b"x" * (MAX_GRANT_BYTES + 16), [lock_fd])
                finally:
                    os.close(lock_fd)
                child.close()

                with self.assertRaisesRegex(ProtocolError, "MSG_TRUNC"):
                    recv_grant(parent)
                self.assertTrue(_try_flock_free(path))
            finally:
                parent.close()
                child.close()
            self.assertEqual(_open_fd_set(), before_fds)

    def test_rejects_msg_ctrunc_and_closes_partially_delivered_fds(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            before_fds = _open_fd_set()
            parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            try:
                locks = [_make_locked_file(work_dir, f"ctrunc-{i}.lock") for i in range(4)]
                paths = [p for p, _ in locks]
                fds = [fd for _, fd in locks]
                grant = json.dumps({
                    "path": str(paths[0]),
                    "class": "build",
                    "slots": 0,
                    "nested": False,
                    "count": 4,
                }).encode("utf-8")
                try:
                    _send_raw(child, grant, fds)
                finally:
                    close_handles(fds)
                child.close()

                # Space for 1 fd (8-byte aligned = at most 2 fds) forces MSG_CTRUNC on 4 fds.
                tiny_cmsg = socket.CMSG_SPACE(array.array("i").itemsize)
                with self.assertRaisesRegex(ProtocolError, "MSG_CTRUNC"):
                    _recv_grant_with_limits(parent, MAX_GRANT_BYTES, tiny_cmsg)
                for path in paths:
                    self.assertTrue(_try_flock_free(path))
            finally:
                parent.close()
                child.close()
            self.assertEqual(_open_fd_set(), before_fds)

    def test_rejects_non_scm_rights_ancillary_data_and_closes_fds(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            before_fds = _open_fd_set()
            parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            try:
                parent.setsockopt(socket.SOL_SOCKET, socket.SO_PASSCRED, 1)
                path, lock_fd = _make_locked_file(work_dir, "cred.lock")
                grant = json.dumps({
                    "path": str(path),
                    "class": "exclusive",
                    "slots": 1,
                    "nested": False,
                    "count": 1,
                }).encode("utf-8")
                try:
                    _send_raw(child, grant, [lock_fd])
                finally:
                    os.close(lock_fd)
                child.close()

                with self.assertRaisesRegex(ProtocolError, "non-SCM_RIGHTS"):
                    recv_grant(parent)
                self.assertTrue(_try_flock_free(path))
            finally:
                parent.close()
                child.close()
            self.assertEqual(_open_fd_set(), before_fds)

    def test_rejects_trailing_packet_and_bad_batch_framing_closing_all_fds(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            before_fds = _open_fd_set()

            # 1. Trailing packet with an extra fd after complete grant.
            parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            try:
                p1, fd1 = _make_locked_file(work_dir, "trail1.lock")
                p2, fd2 = _make_locked_file(work_dir, "trail2.lock")
                grant = json.dumps({
                    "path": str(p1),
                    "class": "build",
                    "slots": 0,
                    "nested": False,
                    "count": 1,
                }).encode("utf-8")
                try:
                    _send_raw(child, grant, [fd1])
                    _send_raw(child, b"extra", [fd2])
                finally:
                    close_handles((fd1, fd2))
                child.close()

                with self.assertRaisesRegex(ProtocolError, "trailing"):
                    recv_grant(parent)
                self.assertTrue(_try_flock_free(p1))
                self.assertTrue(_try_flock_free(p2))
            finally:
                parent.close()
                child.close()

            # 2. Wrong continuation batch index closes all received fds.
            parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            try:
                p1, fd1 = _make_locked_file(work_dir, "b1.lock")
                p2, fd2 = _make_locked_file(work_dir, "b2.lock")
                grant = json.dumps({
                    "path": str(p1),
                    "class": "build",
                    "slots": 0,
                    "nested": False,
                    "count": 2,
                }).encode("utf-8")
                bad_batch = json.dumps({"batch": 2, "count": 1}).encode("utf-8")
                try:
                    _send_raw(child, grant, [fd1])
                    _send_raw(child, bad_batch, [fd2])
                finally:
                    close_handles((fd1, fd2))
                child.close()

                with self.assertRaisesRegex(ProtocolError, "batch index"):
                    recv_grant(parent)
                self.assertTrue(_try_flock_free(p1))
                self.assertTrue(_try_flock_free(p2))
            finally:
                parent.close()
                child.close()

            # 3. Continuation batch count mismatch closes all received fds.
            parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            try:
                p1, fd1 = _make_locked_file(work_dir, "m1.lock")
                p2, fd2 = _make_locked_file(work_dir, "m2.lock")
                grant = json.dumps({
                    "path": str(p1),
                    "class": "build",
                    "slots": 0,
                    "nested": False,
                    "count": 3,
                }).encode("utf-8")
                bad_batch = json.dumps({"batch": 1, "count": 2}).encode("utf-8")
                try:
                    _send_raw(child, grant, [fd1])
                    _send_raw(child, bad_batch, [fd2])
                finally:
                    close_handles((fd1, fd2))
                child.close()

                with self.assertRaisesRegex(ProtocolError, "declared 2"):
                    recv_grant(parent)
                self.assertTrue(_try_flock_free(p1))
                self.assertTrue(_try_flock_free(p2))
            finally:
                parent.close()
                child.close()

            # 4. Continuation batch overshooting declared total count closes all fds.
            parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            try:
                p1, fd1 = _make_locked_file(work_dir, "o1.lock")
                p2, fd2 = _make_locked_file(work_dir, "o2.lock")
                p3, fd3 = _make_locked_file(work_dir, "o3.lock")
                grant = json.dumps({
                    "path": str(p1),
                    "class": "build",
                    "slots": 0,
                    "nested": False,
                    "count": 2,
                }).encode("utf-8")
                overshoot = json.dumps({"batch": 1, "count": 2}).encode("utf-8")
                try:
                    _send_raw(child, grant, [fd1])
                    _send_raw(child, overshoot, [fd2, fd3])
                finally:
                    close_handles((fd1, fd2, fd3))
                child.close()

                with self.assertRaisesRegex(ProtocolError, "exceeding grant count"):
                    recv_grant(parent)
                self.assertTrue(_try_flock_free(p1))
                self.assertTrue(_try_flock_free(p2))
                self.assertTrue(_try_flock_free(p3))
            finally:
                parent.close()
                child.close()

            self.assertEqual(_open_fd_set(), before_fds)

    def test_rejects_malformed_grant_payloads_and_wrong_socket_types(self):
        with tempfile.TemporaryDirectory() as tmp:
            work_dir = Path(tmp)
            valid_path = str(work_dir / "ok.lock")
            before_fds = _open_fd_set()

            invalid_cases: list[tuple[bytes, bool]] = [
                (b"not json", True),
                (b"[]", False),
                (json.dumps({"path": valid_path}).encode(), False),
                (
                    json.dumps({
                        "path": valid_path,
                        "class": "build",
                        "slots": 0,
                        "nested": False,
                        "count": 0,
                        "extra": 1,
                    }).encode(),
                    False,
                ),
                (
                    json.dumps({
                        "path": "relative/path.lock",
                        "class": "build",
                        "slots": 0,
                        "nested": False,
                        "count": 0,
                    }).encode(),
                    False,
                ),
                (
                    json.dumps({
                        "path": valid_path,
                        "class": "",
                        "slots": 0,
                        "nested": False,
                        "count": 0,
                    }).encode(),
                    False,
                ),
                (
                    json.dumps({
                        "path": valid_path,
                        "class": "build",
                        "slots": True,
                        "nested": False,
                        "count": 0,
                    }).encode(),
                    False,
                ),
                (
                    json.dumps({
                        "path": valid_path,
                        "class": "build",
                        "slots": 0,
                        "nested": "no",
                        "count": 0,
                    }).encode(),
                    False,
                ),
                (
                    json.dumps({
                        "path": valid_path,
                        "class": "build",
                        "slots": 0,
                        "nested": False,
                        "count": MAX_TOTAL_FDS + 1,
                    }).encode(),
                    False,
                ),
                (
                    json.dumps({
                        "path": valid_path,
                        "class": "build",
                        "slots": 0,
                        "nested": True,
                        "count": 0,
                    }).encode(),
                    True,  # count=0 with an attached fd must fail
                ),
                (
                    json.dumps({
                        "path": valid_path,
                        "class": "build",
                        "slots": 0,
                        "nested": False,
                        "count": 1,
                    }).encode(),
                    False,  # count=1 with 0 fds in first packet must fail
                ),
                (b"", True),  # empty payload with attached fd must fail
            ]

            for idx, (payload, attach_fd) in enumerate(invalid_cases):
                parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
                lock_path = None
                try:
                    fds: list[int] = []
                    if attach_fd:
                        lock_path, fd = _make_locked_file(work_dir, f"bad-{idx}.lock")
                        fds.append(fd)
                    try:
                        _send_raw(child, payload, fds)
                    finally:
                        close_handles(fds)
                    child.close()

                    with self.assertRaises(ProtocolError, msg=f"case {idx} should fail"):
                        recv_grant(parent)
                    if lock_path is not None:
                        self.assertTrue(_try_flock_free(lock_path))
                finally:
                    parent.close()
                    child.close()

            for kind in (socket.SOCK_STREAM, socket.SOCK_DGRAM):
                a, b = socket.socketpair(socket.AF_UNIX, kind)
                try:
                    with self.assertRaisesRegex(ProtocolError, "SOCK_SEQPACKET"):
                        recv_grant(a)
                finally:
                    a.close()
                    b.close()

            self.assertEqual(_open_fd_set(), before_fds)


if __name__ == "__main__":
    unittest.main()
