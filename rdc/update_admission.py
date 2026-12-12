"""Coordinate local installer admission without changing owner pause settings."""
from contextlib import contextmanager
import os
from pathlib import Path
import sys

from .errors import RDCError


@contextmanager
def admission(state_dir, *, exclusive=False):
    if sys.platform != "darwin":
        if exclusive:
            raise RuntimeError("The installer requires macOS")
        yield
        return
    import fcntl
    path = Path(state_dir) / "update-admission.lock"
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        try:
            mode = fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH
            fcntl.flock(fd, mode | fcntl.LOCK_NB)
        except BlockingIOError:
            raise RDCError("update_busy", "Worker update or operation in progress. Check status.") from None
        yield
    finally:
        os.close(fd)
