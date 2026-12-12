"""One-shot, private POSIX local IPC handoff transport glue.

This module does not open job files, start processes, inspect durable state,
grant authorization, or provide durability.  The caller owns the connected
Unix stream sockets and the original descriptors passed to send_assignment().
The child must already have imported its supervisor before calling
notify_ready().

Protocol summary:
  * Readiness is one fixed marker sent by notify_ready().
  * An assignment is one immutable frame containing magic, 16 UUID bytes, and
    a descriptor-count byte, followed by exactly one SCM_RIGHTS message.
  * The sender calls sendmsg() once, requires the complete frame to be sent,
    then shuts down its write side to commit end of input.  It never retries.
  * The receiver requires exactly one frame followed by EOF.  It rejects
    truncation, extra bytes, unexpected ancillary data, and bad descriptors.

A successful send_assignment() only means the frame and descriptors were
handed to the local kernel and the write side was shut down.  It does not
assert that the job is durable, admitted, received, or executed.  After any
failure following the sendmsg() attempt, the outcome is uncertain; the caller
must not redispatch or fall back.  Each received assignment must be consumed
exactly once by the caller.  A receiver must execute only an already-admitted
job, and only after independently checking durable state.

No identifiers, frame bytes, paths, or descriptor contents are logged.
"""

import array
import math
import os
import socket
import stat
import time
import uuid


__all__ = [
    "HandoffError",
    "READY_MARKER",
    "notify_ready",
    "await_ready",
    "send_assignment",
    "receive_assignment",
]


READY_MARKER = b"DURABLE-JOB-HANDOFF-READY\x01"

_ASSIGNMENT_MAGIC = b"DJH1\x00\x00\x00\x00"
_MAGIC_SIZE = len(_ASSIGNMENT_MAGIC)
_UUID_SIZE = 16
_COUNT_OFFSET = _MAGIC_SIZE + _UUID_SIZE
_FRAME_SIZE = _COUNT_OFFSET + 1
_LOG_ONLY_COUNT = 1
_LOG_AND_NOTICE_COUNT = 2

_MAX_ANCILLARY_FDS = 4
_FD_ITEMSIZE = array.array("i").itemsize
_ANCILLARY_BUFFER_SIZE = (socket.CMSG_SPACE(
    _MAX_ANCILLARY_FDS * _FD_ITEMSIZE
) if hasattr(socket, "CMSG_SPACE") else 0)
_RECVMSG_FLAGS = getattr(socket, "MSG_CMSG_CLOEXEC", 0)


class HandoffError(Exception):
    """Raised when a handoff cannot be completed safely."""


def _validate_timeout(timeout_seconds):
    if isinstance(timeout_seconds, bool):
        raise HandoffError(
            "timeout must be a finite non-negative number of seconds"
        )
    try:
        timeout = float(timeout_seconds)
    except (TypeError, ValueError, OverflowError):
        raise HandoffError(
            "timeout must be a finite non-negative number of seconds"
        ) from None
    if not math.isfinite(timeout) or timeout < 0.0:
        raise HandoffError(
            "timeout must be a finite non-negative number of seconds"
        )
    return timeout


def _get_socket_timeout(sock):
    try:
        return sock.gettimeout()
    except (AttributeError, OSError, TypeError):
        raise HandoffError("socket timeout is not available") from None


def _restore_socket_timeout(sock, timeout):
    try:
        sock.settimeout(timeout)
    except (AttributeError, OSError, TypeError, ValueError):
        pass


def _arm_socket(sock, deadline):
    remaining = deadline - time.monotonic()
    if remaining < 0.0:
        remaining = 0.0
    try:
        sock.settimeout(remaining)
    except (AttributeError, OSError, OverflowError, TypeError, ValueError):
        raise HandoffError("could not apply bounded socket wait") from None


def _recv_bytes(sock, size, deadline):
    _arm_socket(sock, deadline)
    try:
        return sock.recv(size)
    except (socket.timeout, TimeoutError):
        raise HandoffError("timed out waiting for readiness") from None
    except BlockingIOError:
        raise HandoffError("timed out waiting for readiness") from None
    except OSError:
        raise HandoffError("failed to receive readiness marker") from None


def _recvmsg(sock, size, deadline):
    _arm_socket(sock, deadline)
    try:
        return sock.recvmsg(size, _ANCILLARY_BUFFER_SIZE, _RECVMSG_FLAGS)
    except (socket.timeout, TimeoutError):
        raise HandoffError("timed out waiting for assignment") from None
    except BlockingIOError:
        raise HandoffError("timed out waiting for assignment") from None
    except OSError:
        raise HandoffError("failed to receive assignment") from None


def _parse_job_id(job_id):
    if not isinstance(job_id, str):
        raise HandoffError(
            "job_id must be a non-nil canonical lowercase UUID string"
        )
    try:
        parsed = uuid.UUID(job_id)
    except (AttributeError, TypeError, ValueError, OverflowError):
        raise HandoffError(
            "job_id must be a non-nil canonical lowercase UUID string"
        ) from None
    if parsed.int == 0 or str(parsed) != job_id:
        raise HandoffError(
            "job_id must be a non-nil canonical lowercase UUID string"
        )
    return parsed


def _fstat_fd(fd, description):
    if not isinstance(fd, int) or isinstance(fd, bool) or fd < 0:
        raise HandoffError("%s descriptor is invalid" % description)
    try:
        return os.fstat(fd)
    except (OSError, OverflowError, TypeError):
        raise HandoffError("%s descriptor is not open" % description) from None


def _validate_log_fd(fd):
    st = _fstat_fd(fd, "log")
    if not stat.S_ISREG(st.st_mode):
        raise HandoffError("log descriptor must refer to a regular file")
    # On macOS and Linux this performs the kernel write-access check without
    # transferring data or advancing the file offset.
    try:
        os.write(fd, b"")
    except (OSError, OverflowError, TypeError):
        raise HandoffError("log descriptor must be writable") from None
    return fd


def _validate_notice_fd(fd):
    st = _fstat_fd(fd, "completion")
    if not stat.S_ISFIFO(st.st_mode):
        raise HandoffError("completion descriptor must refer to a FIFO")
    try:
        os.write(fd, b"")
    except (BrokenPipeError, BlockingIOError):
        # EPIPE/EAGAIN still proves that this is the write side of the FIFO.
        pass
    except (OSError, OverflowError, TypeError):
        raise HandoffError(
            "completion descriptor must be a writable FIFO"
        ) from None
    return fd


def _parse_frame(frame):
    if (
        len(frame) != _FRAME_SIZE
        or frame[:_MAGIC_SIZE] != _ASSIGNMENT_MAGIC
    ):
        raise HandoffError("invalid assignment frame")
    count = frame[_COUNT_OFFSET]
    if count not in (_LOG_ONLY_COUNT, _LOG_AND_NOTICE_COUNT):
        raise HandoffError("invalid assignment descriptor count")
    try:
        parsed = uuid.UUID(bytes=frame[_MAGIC_SIZE:_COUNT_OFFSET])
    except (AttributeError, TypeError, ValueError):
        raise HandoffError("invalid assignment job identifier") from None
    if parsed.int == 0:
        raise HandoffError("invalid assignment job identifier")
    return str(parsed), count


def _collect_ancillary(ancdata, received_fds):
    malformed = False
    first_new_fd = len(received_fds)

    for entry in ancdata:
        try:
            level, cmsg_type, cmsg_data = entry
        except (TypeError, ValueError):
            malformed = True
            continue

        if level != socket.SOL_SOCKET or cmsg_type != socket.SCM_RIGHTS:
            malformed = True
            continue

        try:
            data = bytes(cmsg_data)
        except (TypeError, ValueError):
            malformed = True
            continue

        remainder = len(data) % _FD_ITEMSIZE
        if len(data) == 0 or remainder:
            malformed = True

        usable = len(data) - remainder
        if usable:
            fds = array.array("i")
            try:
                fds.frombytes(data[:usable])
            except (TypeError, ValueError):
                malformed = True
                continue
            received_fds.extend(fds)

    for fd in received_fds[first_new_fd:]:
        try:
            os.set_inheritable(fd, False)
        except (OSError, TypeError, ValueError):
            raise HandoffError(
                "could not secure received descriptors"
            ) from None

    if malformed:
        raise HandoffError("unexpected or malformed ancillary data")


def _close_fds(fds):
    for fd in fds:
        try:
            os.close(fd)
        except (OSError, TypeError):
            pass


def notify_ready(sock: socket.socket) -> None:
    """Send the fixed readiness marker once; the caller invokes this once."""
    try:
        sock.sendall(READY_MARKER)
    except (AttributeError, OSError, TypeError, ValueError):
        raise HandoffError("failed to send readiness marker") from None


def await_ready(sock: socket.socket, timeout_seconds: float) -> None:
    """Wait for the exact readiness marker without retrying the handshake."""
    timeout = _validate_timeout(timeout_seconds)
    original_timeout = _get_socket_timeout(sock)
    deadline = time.monotonic() + timeout
    received = bytearray()

    try:
        while len(received) < len(READY_MARKER):
            chunk = _recv_bytes(
                sock, len(READY_MARKER) - len(received), deadline
            )
            if not chunk:
                raise HandoffError("EOF before readiness marker")
            received.extend(chunk)
            if bytes(received) != READY_MARKER[: len(received)]:
                raise HandoffError("invalid readiness marker")
        return None
    finally:
        _restore_socket_timeout(sock, original_timeout)


def send_assignment(
    sock: socket.socket,
    job_id: str,
    log_fd: int,
    notice_fd: int | None = None,
) -> None:
    """Send exactly one assignment frame with one sendmsg() call.

    The caller retains ownership of log_fd and notice_fd.  If sendmsg() was
    attempted and any subsequent failure occurs, the assignment outcome is
    uncertain and must never be redispatched or replaced by a fallback.
    """
    parsed = _parse_job_id(job_id)
    _validate_log_fd(log_fd)

    if notice_fd is None:
        count = _LOG_ONLY_COUNT
        fd_array = array.array("i", [log_fd])
    else:
        _validate_notice_fd(notice_fd)
        count = _LOG_AND_NOTICE_COUNT
        fd_array = array.array("i", [log_fd, notice_fd])

    frame = (
        _ASSIGNMENT_MAGIC
        + parsed.bytes
        + bytes((count,))
    )
    ancillary = [
        (socket.SOL_SOCKET, socket.SCM_RIGHTS, fd_array)
    ]

    try:
        sent = sock.sendmsg([frame], ancillary)
    except (AttributeError, OSError, TypeError, ValueError):
        raise HandoffError(
            "assignment send failed after an attempt; outcome is uncertain"
        ) from None

    if sent != _FRAME_SIZE:
        raise HandoffError(
            "assignment send was incomplete; outcome is uncertain"
        )

    try:
        sock.shutdown(socket.SHUT_WR)
    except (AttributeError, OSError, TypeError, ValueError):
        raise HandoffError(
            "assignment commit failed; outcome is uncertain"
        ) from None

    return None


def receive_assignment(
    sock: socket.socket,
    timeout_seconds: float = 30,
) -> tuple[str, int, int | None] | None:
    """Receive one assignment, or return None on clean idle EOF.

    On success, ownership of the returned descriptors transfers to the
    caller.  On every failure or cancellation path, all descriptors received
    by this call are closed before the error is propagated.
    """
    timeout = _validate_timeout(timeout_seconds)
    original_timeout = _get_socket_timeout(sock)
    deadline = time.monotonic() + timeout
    received_fds = []

    try:
        data = bytearray()
        frame_info = None

        while True:
            capacity = _FRAME_SIZE + 1 - len(data)
            if capacity <= 0:
                raise HandoffError("assignment data exceeds frame length")

            msg, ancdata, flags, _address = _recvmsg(
                sock, capacity, deadline
            )
            _collect_ancillary(ancdata, received_fds)

            if flags & ~_RECVMSG_FLAGS:
                raise HandoffError("invalid assignment receive flags")

            if not msg:
                if ancdata:
                    raise HandoffError(
                        "ancillary data received without assignment data"
                    )
                break

            data.extend(msg)
            if len(data) > _FRAME_SIZE:
                raise HandoffError("assignment data exceeds frame length")

            if len(data) == _FRAME_SIZE and frame_info is None:
                frame_info = _parse_frame(bytes(data))

        if frame_info is None:
            if not data:
                if received_fds:
                    raise HandoffError(
                        "descriptors received without assignment data"
                    )
                return None
            raise HandoffError("truncated assignment frame")

        job_id, expected_count = frame_info
        if len(received_fds) != expected_count:
            raise HandoffError("wrong number of assignment descriptors")

        log_fd = received_fds[0]
        _validate_log_fd(log_fd)

        if expected_count == _LOG_ONLY_COUNT:
            notice_fd = None
        else:
            notice_fd = received_fds[1]
            _validate_notice_fd(notice_fd)

        return job_id, log_fd, notice_fd

    except BaseException:
        _close_fds(received_fds)
        raise
    finally:
        _restore_socket_timeout(sock, original_timeout)


# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------
