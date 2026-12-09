"""Experimental one-shot warm wrapper for the existing durable supervisor."""
import os
import socket
import sys
import subprocess
from . import native_terminal
from .worker import run
from .warm_protocol import HandoffError, notify_ready, receive_assignment

IDLE_TIMEOUT_SECONDS = 120


def serve(sock, helper, state_dir):
    log_fd = notice_fd = None
    try:
        with subprocess.Popen(
            [str(helper), str(state_dir), "--standby"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            close_fds=True,
        ) as child:
            if child.stdout.read(1) == b"R":
                notify_ready(sock)
                assignment = receive_assignment(sock, timeout_seconds=IDLE_TIMEOUT_SECONDS)
                if assignment is not None:
                    job_uuid, log_fd, notice_fd = assignment
                    sock.close()
                    child.stdin.write(job_uuid.encode("ascii"))
            child.stdin.close()
            # Release the existing notice after commit, before process teardown.
            # EOF or an absent hint still takes the ordinary reap path.
            if notice_fd is not None and child.stdout.read(1) == b"D":
                fd, notice_fd = notice_fd, None
                os.close(fd)
            status = child.wait()
    finally:
        sock.close()
        if log_fd is not None:
            os.close(log_fd)
        if notice_fd is not None:
            os.close(notice_fd)
    return status


def main():
    if len(sys.argv) != 3:
        return 2
    state_dir = sys.argv[1]
    inherited = int(sys.argv[2])
    with socket.socket(fileno=inherited) as sock:
        sock.settimeout(2.0)
        helper = native_terminal.validated_helper()
        if helper is not None:
            return serve(sock, helper, state_dir)
        notify_ready(sock)
        try:
            assignment = receive_assignment(sock, timeout_seconds=IDLE_TIMEOUT_SECONDS)
        except HandoffError:
            return 2
    if assignment is None:
        return 0
    job_id, log_fd, notice_fd = assignment
    try:
        try:
            os.dup2(log_fd, 2)
        finally:
            os.close(log_fd)
        # Existing durable worker atomically claims only a queued job, checks
        # cancellation and runs the already-approved specification.
        run(state_dir, job_id)
    finally:
        if notice_fd is not None:
            os.close(notice_fd)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
