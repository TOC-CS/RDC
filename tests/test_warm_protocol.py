import array, math, os, socket, stat, tempfile, time, unittest, uuid
from rdc.warm_protocol import HandoffError, READY_MARKER, _ASSIGNMENT_MAGIC, _COUNT_OFFSET, _FRAME_SIZE, _LOG_AND_NOTICE_COUNT, _LOG_ONLY_COUNT, _MAGIC_SIZE, _UUID_SIZE, await_ready, notify_ready, receive_assignment, send_assignment

def _close_fd(fd):
    try:
        os.close(fd)
    except OSError:
        pass


def _open_fd_count():
    for directory in ("/dev/fd", "/proc/self/fd"):
        try:
            return len(os.listdir(directory))
        except OSError:
            continue
    return None


def _test_frame(job_id, count, magic=None):
    parsed = uuid.UUID(job_id)
    return (
        (magic if magic is not None else _ASSIGNMENT_MAGIC)
        + parsed.bytes
        + bytes((count,))
    )


def _send_frame_with_fds(sock, frame, fds):
    if fds:
        fd_array = array.array("i", fds)
        sock.sendmsg(
            [frame],
            [(socket.SOL_SOCKET, socket.SCM_RIGHTS, fd_array)],
        )
    else:
        sock.sendmsg([frame])
    sock.shutdown(socket.SHUT_WR)


def _read_from_start(file_object, size):
    os.lseek(file_object.fileno(), 0, os.SEEK_SET)
    return os.read(file_object.fileno(), size)


class _FakeReadySocket:
    def __init__(self):
        self.calls = []

    def sendall(self, data):
        self.calls.append(bytes(data))


class _FakeSendSocket:
    def __init__(
        self,
        send_result=None,
        send_error=None,
        shutdown_error=None,
    ):
        self._send_result = send_result
        self._send_error = send_error
        self._shutdown_error = shutdown_error
        self.sendmsg_calls = 0
        self.shutdown_calls = 0
        self.shutdown_how = None
        self.buffers = None
        self.ancillary = None

    def sendmsg(self, buffers, ancdata=(), flags=0, address=None):
        self.sendmsg_calls += 1
        self.buffers = b"".join(bytes(part) for part in buffers)
        self.ancillary = list(ancdata)
        if self._send_error is not None:
            raise self._send_error
        if self._send_result is not None:
            return self._send_result
        return len(self.buffers)

    def shutdown(self, how):
        self.shutdown_calls += 1
        self.shutdown_how = how
        if self._shutdown_error is not None:
            raise self._shutdown_error


class _ScriptedReceiveSocket:
    def __init__(self, responses, timeout=3.0):
        self._responses = list(responses)
        self._timeout = timeout
        self.recvmsg_calls = 0

    def gettimeout(self):
        return self._timeout

    def settimeout(self, value):
        self._timeout = value

    def recvmsg(self, bufsize, ancbufsize, flags=0):
        self.recvmsg_calls += 1
        if not self._responses:
            return b"", [], 0, None
        response = self._responses.pop(0)
        if isinstance(response, BaseException):
            raise response
        return response


@unittest.skipUnless(hasattr(socket, 'SCM_RIGHTS') and hasattr(socket.socket, 'recvmsg'), 'POSIX local descriptor passing required')
class HandoffTests(unittest.TestCase):
    def _socketpair(self):
        left, right = socket.socketpair(
            socket.AF_UNIX, socket.SOCK_STREAM
        )
        self.addCleanup(left.close)
        self.addCleanup(right.close)
        return left, right

    def _temp_file(self):
        file_object = tempfile.TemporaryFile(mode="w+b")
        self.addCleanup(file_object.close)
        return file_object

    def _pipe(self):
        read_fd, write_fd = os.pipe()
        self.addCleanup(_close_fd, read_fd)
        self.addCleanup(_close_fd, write_fd)
        return read_fd, write_fd

    def _own_fd(self, fd):
        self.addCleanup(_close_fd, fd)
        return fd

    def test_ready_marker_and_handshake(self):
        fake = _FakeReadySocket()
        notify_ready(fake)
        self.assertEqual(fake.calls, [READY_MARKER])

        parent, child = self._socketpair()
        parent.settimeout(2.5)
        notify_ready(child)
        self.assertIsNone(await_ready(parent, 1.0))
        self.assertEqual(parent.gettimeout(), 2.5)

    def test_ready_rejects_bad_marker_and_eof(self):
        parent, child = self._socketpair()
        bad_marker = (
            bytes((READY_MARKER[0] ^ 0xFF,)) + READY_MARKER[1:]
        )
        child.sendall(bad_marker)
        with self.assertRaises(HandoffError):
            await_ready(parent, 1.0)

        parent, child = self._socketpair()
        child.shutdown(socket.SHUT_WR)
        with self.assertRaises(HandoffError):
            await_ready(parent, 1.0)

    def test_idle_eof_returns_none_and_restores_timeout(self):
        parent, child = self._socketpair()
        parent.settimeout(1.5)
        child.shutdown(socket.SHUT_WR)
        self.assertIsNone(receive_assignment(parent, 0.5))
        self.assertEqual(parent.gettimeout(), 1.5)

    def test_assignment_with_notice_round_trip(self):
        parent, child = self._socketpair()
        log = self._temp_file()
        read_fd, write_fd = self._pipe()
        job_id = str(uuid.uuid4())

        send_assignment(parent, job_id, log.fileno(), write_fd)
        os.fstat(log.fileno())
        os.fstat(write_fd)

        result = receive_assignment(child, 1.0)
        self.assertIsNotNone(result)
        received_job, received_log, received_notice = result
        self._own_fd(received_log)
        self._own_fd(received_notice)

        self.assertEqual(received_job, job_id)
        self.assertNotEqual(received_log, log.fileno())
        self.assertNotEqual(received_notice, write_fd)
        self.assertFalse(os.get_inheritable(received_log))
        self.assertFalse(os.get_inheritable(received_notice))

        self.assertEqual(os.write(received_log, b"LOG"), 3)
        self.assertEqual(_read_from_start(log, 3), b"LOG")

        self.assertEqual(os.write(received_notice, b"DONE"), 4)
        self.assertEqual(os.read(read_fd, 4), b"DONE")

    def test_assignment_without_notice_round_trip(self):
        parent, child = self._socketpair()
        log = self._temp_file()
        job_id = str(uuid.uuid4())

        send_assignment(parent, job_id, log.fileno())
        result = receive_assignment(child, 1.0)
        self.assertIsNotNone(result)
        received_job, received_log, received_notice = result
        self._own_fd(received_log)

        self.assertEqual(received_job, job_id)
        self.assertIsNone(received_notice)
        self.assertFalse(os.get_inheritable(received_log))

        self.assertEqual(os.write(received_log, b"LOG"), 3)
        self.assertEqual(_read_from_start(log, 3), b"LOG")

    def test_notice_fifo_write_end_without_reader_is_accepted(self):
        parent, child = self._socketpair()
        log = self._temp_file()
        read_fd, write_fd = os.pipe()
        os.close(read_fd)
        self.addCleanup(_close_fd, write_fd)

        send_assignment(parent, str(uuid.uuid4()), log.fileno(), write_fd)
        result = receive_assignment(child, 1.0)
        self.assertIsNotNone(result)
        self._own_fd(result[1])
        self._own_fd(result[2])
        self.assertFalse(os.get_inheritable(result[2]))

    def test_fragmented_frame_and_ancillary_fd_array(self):
        parent, child = self._socketpair()
        log = self._temp_file()
        _read_fd, write_fd = self._pipe()
        job_id = str(uuid.uuid4())
        frame = _test_frame(job_id, _LOG_AND_NOTICE_COUNT)
        fd_array = array.array("i", [log.fileno(), write_fd])

        sent = parent.sendmsg(
            [frame[:1]],
            [(socket.SOL_SOCKET, socket.SCM_RIGHTS, fd_array)],
        )
        self.assertEqual(sent, 1)
        parent.sendall(frame[1:])
        parent.shutdown(socket.SHUT_WR)

        result = receive_assignment(child, 1.0)
        self.assertIsNotNone(result)
        received_job, received_log, received_notice = result
        self._own_fd(received_log)
        self._own_fd(received_notice)
        self.assertEqual(received_job, job_id)
        self.assertIsNotNone(received_notice)

    def test_send_rejects_invalid_uuid_without_sending(self):
        canonical = "123e4567-e89b-42d3-a456-426614174000"
        invalid_values = [
            canonical.upper(),
            canonical.replace("-", ""),
            "{" + canonical + "}",
            "urn:uuid:" + canonical,
            " " + canonical,
            canonical + " ",
            "00000000-0000-0000-0000-000000000000",
            "not-a-uuid",
            "$(true)",
            "",
            None,
            uuid.UUID(canonical),
        ]
        fake = _FakeSendSocket()
        with tempfile.TemporaryFile(mode="w+b") as log:
            for index, invalid in enumerate(invalid_values):
                with self.subTest(index=index):
                    with self.assertRaises(HandoffError):
                        send_assignment(fake, invalid, log.fileno())
        self.assertEqual(fake.sendmsg_calls, 0)
        self.assertEqual(fake.shutdown_calls, 0)

    def test_send_frame_layout_and_single_commit(self):
        canonical = "123e4567-e89b-42d3-a456-426614174000"
        fake = _FakeSendSocket()
        with tempfile.TemporaryFile(mode="w+b") as log:
            log_fd = log.fileno()
            send_assignment(fake, canonical, log_fd)

        self.assertEqual(fake.sendmsg_calls, 1)
        self.assertEqual(fake.shutdown_calls, 1)
        self.assertEqual(fake.shutdown_how, socket.SHUT_WR)
        self.assertEqual(len(fake.buffers), _FRAME_SIZE)
        self.assertEqual(
            fake.buffers[:_MAGIC_SIZE], _ASSIGNMENT_MAGIC
        )
        self.assertEqual(
            fake.buffers[_MAGIC_SIZE:_COUNT_OFFSET],
            uuid.UUID(canonical).bytes,
        )
        self.assertEqual(
            fake.buffers[_COUNT_OFFSET], _LOG_ONLY_COUNT
        )

        self.assertEqual(len(fake.ancillary), 1)
        level, cmsg_type, cmsg_data = fake.ancillary[0]
        self.assertEqual(level, socket.SOL_SOCKET)
        self.assertEqual(cmsg_type, socket.SCM_RIGHTS)
        sent_fds = array.array("i")
        sent_fds.frombytes(bytes(cmsg_data))
        self.assertEqual(list(sent_fds), [log_fd])

    def test_send_rejects_invalid_descriptors_without_sending(self):
        job_id = str(uuid.uuid4())
        log = self._temp_file()
        read_fd, write_fd = self._pipe()

        fd, path = tempfile.mkstemp()
        os.close(fd)
        read_only_fd = os.open(path, os.O_RDONLY)
        os.unlink(path)
        self._own_fd(read_only_fd)

        fake = _FakeSendSocket()
        invalid_fds = [-1, 1 << 30, True, None, "1"]
        for index, invalid_fd in enumerate(invalid_fds):
            with self.subTest(invalid_fd=index):
                with self.assertRaises(HandoffError):
                    send_assignment(fake, job_id, invalid_fd)

        with self.assertRaises(HandoffError):
            send_assignment(fake, job_id, read_only_fd)
        with self.assertRaises(HandoffError):
            send_assignment(fake, job_id, read_fd)
        with self.assertRaises(HandoffError):
            send_assignment(
                fake, job_id, log.fileno(), log.fileno()
            )
        with self.assertRaises(HandoffError):
            send_assignment(fake, job_id, log.fileno(), read_fd)
        with self.assertRaises(HandoffError):
            send_assignment(fake, job_id, log.fileno(), -1)

        self.assertEqual(fake.sendmsg_calls, 0)
        self.assertEqual(fake.shutdown_calls, 0)

        valid_fake = _FakeSendSocket()
        send_assignment(
            valid_fake, job_id, log.fileno(), write_fd
        )
        self.assertEqual(valid_fake.sendmsg_calls, 1)
        self.assertEqual(
            valid_fake.buffers[_COUNT_OFFSET],
            _LOG_AND_NOTICE_COUNT,
        )

    def test_receive_rejects_malformed_truncated_and_extra_data(self):
        job_id = str(uuid.uuid4())
        valid = _test_frame(job_id, _LOG_ONLY_COUNT)
        cases = [
            ("short garbage", b"garbage"),
            ("truncated frame", valid[:-1]),
            ("unknown magic", b"X" * _MAGIC_SIZE + valid[_MAGIC_SIZE:]),
            ("zero descriptor count", valid[:-1] + b"\x00"),
            ("excess descriptor count", valid[:-1] + b"\x03"),
            (
                "nil uuid",
                _ASSIGNMENT_MAGIC + bytes(_UUID_SIZE) + b"\x01",
            ),
            ("extra data", valid + b"X"),
            ("missing descriptors", valid),
        ]

        for name, payload in cases:
            with self.subTest(case=name):
                parent, child = self._socketpair()
                parent.sendall(payload)
                parent.shutdown(socket.SHUT_WR)
                with self.assertRaises(HandoffError):
                    receive_assignment(child, 1.0)

    def test_receive_rejects_wrong_descriptor_types_and_counts(self):
        job_id = str(uuid.uuid4())
        log = self._temp_file()
        other_regular = self._temp_file()
        read_fd, write_fd = self._pipe()

        fd, path = tempfile.mkstemp()
        os.close(fd)
        read_only_fd = os.open(path, os.O_RDONLY)
        os.unlink(path)
        self._own_fd(read_only_fd)

        cases = [
            (
                "missing notice descriptor",
                _LOG_AND_NOTICE_COUNT,
                [log.fileno()],
            ),
            (
                "extra descriptor",
                _LOG_ONLY_COUNT,
                [log.fileno(), write_fd],
            ),
            (
                "log descriptor is not regular",
                _LOG_ONLY_COUNT,
                [read_fd],
            ),
            (
                "notice descriptor is not a FIFO",
                _LOG_AND_NOTICE_COUNT,
                [log.fileno(), other_regular.fileno()],
            ),
            (
                "log descriptor is not writable",
                _LOG_ONLY_COUNT,
                [read_only_fd],
            ),
        ]

        for name, count, fds in cases:
            with self.subTest(case=name):
                parent, child = self._socketpair()
                frame = _test_frame(job_id, count)
                _send_frame_with_fds(parent, frame, fds)
                with self.assertRaises(HandoffError):
                    receive_assignment(child, 1.0)

    def test_unexpected_control_message_is_rejected(self):
        job_id = str(uuid.uuid4())
        frame = _test_frame(job_id, _LOG_ONLY_COUNT)
        fake = _ScriptedReceiveSocket(
            [
                (
                    frame,
                    [
                        (
                            socket.SOL_SOCKET,
                            socket.SO_TYPE,
                            b"\x00" * 4,
                        )
                    ],
                    0,
                    None,
                ),
                (b"", [], 0, None),
            ]
        )
        with self.assertRaises(HandoffError):
            receive_assignment(fake, 1.0)

    def test_truncation_flags_close_received_descriptors(self):
        job_id = str(uuid.uuid4())
        frame = _test_frame(job_id, _LOG_ONLY_COUNT)
        log = self._temp_file()
        tested = False

        for flag_name in ("MSG_CTRUNC", "MSG_TRUNC"):
            flag = getattr(socket, flag_name, 0)
            if not flag:
                continue
            tested = True
            duplicate = os.dup(log.fileno())
            cmsg = (
                socket.SOL_SOCKET,
                socket.SCM_RIGHTS,
                array.array("i", [duplicate]),
            )
            fake = _ScriptedReceiveSocket(
                [(frame, [cmsg], flag, None)]
            )
            with self.assertRaises(HandoffError):
                receive_assignment(fake, 1.0)
            with self.assertRaises(OSError):
                os.fstat(duplicate)

        self.assertTrue(tested)

    def test_cancellation_closes_received_descriptors(self):
        job_id = str(uuid.uuid4())
        frame = _test_frame(job_id, _LOG_ONLY_COUNT)
        log = self._temp_file()
        duplicate = os.dup(log.fileno())
        cmsg = (
            socket.SOL_SOCKET,
            socket.SCM_RIGHTS,
            array.array("i", [duplicate]),
        )
        fake = _ScriptedReceiveSocket(
            [
                (frame, [cmsg], 0, None),
                KeyboardInterrupt(),
            ],
            timeout=4.0,
        )

        with self.assertRaises(KeyboardInterrupt):
            receive_assignment(fake, 1.0)
        with self.assertRaises(OSError):
            os.fstat(duplicate)
        self.assertEqual(fake.gettimeout(), 4.0)

    def test_short_or_failed_send_is_uncertain_and_not_retried(self):
        job_id = str(uuid.uuid4())
        log = self._temp_file()

        short_fake = _FakeSendSocket(send_result=_FRAME_SIZE - 1)
        with self.assertRaises(HandoffError) as caught:
            send_assignment(short_fake, job_id, log.fileno())
        self.assertIn("uncertain", str(caught.exception))
        self.assertEqual(short_fake.sendmsg_calls, 1)
        self.assertEqual(short_fake.shutdown_calls, 0)
        os.fstat(log.fileno())

        error_fake = _FakeSendSocket(send_error=OSError())
        with self.assertRaises(HandoffError) as caught:
            send_assignment(error_fake, job_id, log.fileno())
        self.assertIn("uncertain", str(caught.exception))
        self.assertEqual(error_fake.sendmsg_calls, 1)
        self.assertEqual(error_fake.shutdown_calls, 0)

        commit_fake = _FakeSendSocket(shutdown_error=OSError())
        with self.assertRaises(HandoffError) as caught:
            send_assignment(commit_fake, job_id, log.fileno())
        self.assertIn("uncertain", str(caught.exception))
        self.assertEqual(commit_fake.sendmsg_calls, 1)
        self.assertEqual(commit_fake.shutdown_calls, 1)

    def test_bounded_wait_and_timeout_restoration(self):
        parent, _child = self._socketpair()
        parent.settimeout(6.0)

        start = time.monotonic()
        with self.assertRaises(HandoffError):
            receive_assignment(parent, 0.1)
        elapsed = time.monotonic() - start
        self.assertGreaterEqual(elapsed, 0.04)
        self.assertLess(elapsed, 5.0)
        self.assertEqual(parent.gettimeout(), 6.0)

        start = time.monotonic()
        with self.assertRaises(HandoffError):
            await_ready(parent, 0.1)
        elapsed = time.monotonic() - start
        self.assertGreaterEqual(elapsed, 0.04)
        self.assertLess(elapsed, 5.0)
        self.assertEqual(parent.gettimeout(), 6.0)

    def test_failure_does_not_leak_received_descriptors(self):
        before = _open_fd_count()
        if before is None:
            self.skipTest("no portable open-descriptor listing available")

        parent = child = None
        log = None
        read_fd = write_fd = None
        try:
            parent, child = socket.socketpair(
                socket.AF_UNIX, socket.SOCK_STREAM
            )
            log = tempfile.TemporaryFile(mode="w+b")
            read_fd, write_fd = os.pipe()

            job_id = str(uuid.uuid4())
            frame = _test_frame(job_id, _LOG_AND_NOTICE_COUNT)
            fd_array = array.array(
                "i", [log.fileno(), write_fd]
            )
            parent.sendmsg(
                [frame + b"X"],
                [(socket.SOL_SOCKET, socket.SCM_RIGHTS, fd_array)],
            )
            parent.shutdown(socket.SHUT_WR)

            with self.assertRaises(HandoffError):
                receive_assignment(child, 1.0)
        finally:
            if parent is not None:
                parent.close()
            if child is not None:
                child.close()
            if log is not None:
                log.close()
            if read_fd is not None:
                _close_fd(read_fd)
            if write_fd is not None:
                _close_fd(write_fd)

        after = _open_fd_count()
        self.assertEqual(after, before)


if __name__ == "__main__":
    unittest.main()
