import hashlib
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
import uuid
from pathlib import Path
from types import SimpleNamespace

from rdc.jobs import Jobs
from rdc.store import Store

NATIVE = os.environ.get("RDC_TEST_NATIVE")
if NATIVE:
    NATIVE = str(Path(NATIVE).expanduser().resolve())


def until(predicate, timeout=10, message="condition"):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = predicate()
        if last:
            return last
        time.sleep(0.01)
    raise AssertionError(
        "timed out waiting for %s (last=%r)" % (message, last)
    )


def read_pidfile(path):
    try:
        fields = Path(path).read_text(encoding="ascii").split()
        if len(fields) != 2:
            return None
        return tuple(int(field) for field in fields)
    except (OSError, ValueError):
        return None


def pid_alive(pid):
    if not pid or pid < 0:
        return False
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    try:
        result = subprocess.check_output(
            ["/bin/ps", "-o", "stat=", "-p", str(pid)],
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=2,
        )
    except subprocess.CalledProcessError:
        return False
    except (OSError, subprocess.TimeoutExpired):
        return True
    state = result.strip()
    return bool(state) and not state.startswith("Z")


@unittest.skipUnless(
    sys.platform == "darwin" and bool(NATIVE),
    "macOS native lifecycle tests require RDC_TEST_NATIVE",
)
class NativeBridgeLifecycleTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="rdc-native-lifecycle-")
        self.root = Path(self._tmp.name)
        self.store = Store(self.root / "state")
        self.jobs_dir = self.store.directory / "jobs"
        self.jobs_dir.mkdir(mode=0o700, exist_ok=True)
        self.workers = []
        self.gates = []
        self.pidfiles = []

    def tearDown(self):
        for worker in self.workers:
            if worker.poll() is None:
                try:
                    worker.kill()
                except OSError:
                    pass
        for gate in self.gates:
            try:
                gate.touch()
            except OSError:
                pass
        for worker in self.workers:
            try:
                worker.wait(timeout=2)
            except (OSError, subprocess.TimeoutExpired):
                pass
        for path in self.pidfiles:
            pids = read_pidfile(path)
            if pids:
                try:
                    until(
                        lambda pids=pids: all(
                            not pid_alive(pid) for pid in pids
                        ),
                        timeout=2,
                        message="fixture descendants to exit",
                    )
                except AssertionError:
                    pass
        self._tmp.cleanup()

    def write_script(self, name, body):
        path = self.root / name
        path.write_text(textwrap.dedent(body).lstrip(), encoding="utf-8")
        return path

    def new_gate(self, name):
        path = self.root / name
        self.gates.append(path)
        return path

    def add_job(self, argv, timeout_seconds=20, max_output_bytes=65536):
        job_id = str(uuid.uuid4())
        spec = json.dumps(
            {
                "argv": [str(arg) for arg in argv],
                "cwd": str(self.root),
                "timeout": timeout_seconds,
                "max_output_bytes": int(max_output_bytes),
            }
        )
        with self.store.connection() as db:
            db.execute(
                "INSERT INTO jobs(id,fingerprint,spec,status,created_at) "
                "VALUES (?,?,?,'queued',?)",
                (job_id, "test-" + job_id, spec, time.time()),
            )
        return job_id

    def start_worker(self, job_id):
        worker = subprocess.Popen(
            [NATIVE, str(self.store.directory), job_id],
            cwd=str(self.root),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.workers.append(worker)
        return worker

    def wait_worker(self, worker, timeout=10):
        return worker.wait(timeout=timeout)

    def wait_job(self, job_id, statuses, timeout=10):
        statuses = set(statuses)

        def poll():
            job = self.store.job(job_id)
            if job is not None and job["status"] in statuses:
                return job
            return None

        return until(
            poll,
            timeout=timeout,
            message="job %s to reach %s" % (job_id, sorted(statuses)),
        )

    def output_path(self, job_id):
        return self.jobs_dir / (job_id + ".output")

    def test_output_cap_merged_streams_and_nonzero_status(self):
        merged = self.write_script(
            "merged.py",
            r"""
            import sys
            sys.stderr.write("ERR-BEGIN\n")
            sys.stderr.flush()
            sys.stdout.write("OUT-BEGIN\n")
            sys.stdout.flush()
            sys.stderr.write("E" * 2048 + "\nERR-END\n")
            sys.stderr.flush()
            sys.stdout.write("O" * 2048 + "\nOUT-END\n")
            sys.stdout.flush()
            sys.exit(7)
            """,
        )
        job_id = self.add_job(
            [sys.executable, "-u", str(merged)], max_output_bytes=65536
        )
        self.wait_worker(self.start_worker(job_id))
        job = self.wait_job(job_id, {"failed"})
        data = self.output_path(job_id).read_bytes()
        self.assertEqual(job["exit_code"], 7)
        self.assertEqual(job["bytes_written"], len(data))
        self.assertFalse(job["truncated"])
        for marker in (b"ERR-BEGIN", b"OUT-BEGIN", b"ERR-END", b"OUT-END"):
            self.assertIn(marker, data)

        cap = 4096
        capped = self.write_script(
            "capped.py",
            r"""
            import sys
            sys.stdout.buffer.write(b"0123456789abcdef" * 16384)
            sys.stdout.buffer.flush()
            """,
        )
        job_id = self.add_job(
            [sys.executable, "-u", str(capped)], max_output_bytes=cap
        )
        self.wait_worker(self.start_worker(job_id))
        job = self.wait_job(job_id, {"completed"})
        data = self.output_path(job_id).read_bytes()
        self.assertEqual(data, (b"0123456789abcdef" * 16384)[:cap])
        self.assertEqual(job["bytes_written"], cap)
        self.assertTrue(job["truncated"])

    def test_ordered_large_input_and_close_ack(self):
        child = self.write_script(
            "input_hash.py",
            r"""
            import hashlib
            import sys
            data = sys.stdin.buffer.read()
            sys.stdout.write(
                "ACK %d %s\n" % (len(data), hashlib.sha256(data).hexdigest())
            )
            """,
        )
        chunks = [b"A" * 100000, b"B" * 262145, b"C" * 100001]
        payload = b"".join(chunks)
        self.assertGreater(len(payload), 262144)
        job_id = self.add_job([sys.executable, "-u", str(child)])
        with self.store.connection() as db:
            for index, chunk in enumerate(chunks):
                db.execute(
                    "INSERT INTO job_input(job_id,text,close_input) "
                    "VALUES (?,?,?)",
                    (
                        job_id,
                        chunk.decode("ascii"),
                        1 if index == len(chunks) - 1 else 0,
                    ),
                )
        self.wait_worker(self.start_worker(job_id), timeout=20)
        self.wait_job(job_id, {"completed"})
        expected = "ACK %d %s" % (
            len(payload),
            hashlib.sha256(payload).hexdigest(),
        )
        self.assertIn(
            expected, self.output_path(job_id).read_text(encoding="ascii")
        )
        with self.store.connection() as db:
            rows = db.execute(
                "SELECT close_input,delivered FROM job_input "
                "WHERE job_id=? ORDER BY seq",
                (job_id,),
            ).fetchall()
        self.assertEqual(
            [tuple(row) for row in rows], [(0, 1), (0, 1), (1, 1)]
        )

    def test_pre_cancel_has_no_side_effect(self):
        marker = self.root / "pre-cancel-ran"
        child = self.write_script(
            "pre_cancel.py",
            r"""
            from pathlib import Path
            import sys
            Path(sys.argv[1]).write_text("ran", encoding="utf-8")
            """,
        )
        job_id = self.add_job([sys.executable, "-u", str(child), str(marker)])
        with self.store.connection() as db:
            db.execute(
                "UPDATE jobs SET cancel_requested=1 WHERE id=?", (job_id,)
            )
        self.wait_worker(self.start_worker(job_id))
        job = self.wait_job(job_id, {"cancelled"})
        self.assertFalse(marker.exists())
        self.assertFalse(job["pid"])
        self.assertFalse(job["bytes_written"])
        output = self.output_path(job_id)
        self.assertFalse(output.exists() and output.stat().st_size)

    def test_concurrent_duplicate_claim_executes_once(self):
        gate = self.new_gate("duplicate-release")
        log = self.root / "duplicate-runs.log"
        child = self.write_script(
            "duplicate_child.py",
            r"""
            import os
            import sys
            import time
            log, gate = sys.argv[1:3]
            fd = os.open(
                log, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600
            )
            os.write(fd, (str(os.getpid()) + "\n").encode("ascii"))
            os.close(fd)
            deadline = time.monotonic() + 20
            while not os.path.exists(gate) and time.monotonic() < deadline:
                time.sleep(0.005)
            if not os.path.exists(gate):
                raise SystemExit(9)
            """,
        )
        job_id = self.add_job(
            [sys.executable, "-u", str(child), str(log), str(gate)]
        )
        first = self.start_worker(job_id)
        until(
            lambda: log.exists()
            and len(log.read_text(encoding="ascii").splitlines()) == 1,
            message="first duplicate claimant to start",
        )
        second = self.start_worker(job_id)
        try:
            second.wait(timeout=2)
        except subprocess.TimeoutExpired:
            pass
        self.assertEqual(
            len(log.read_text(encoding="ascii").splitlines()), 1
        )
        gate.touch()
        self.wait_worker(first)
        self.wait_worker(second)
        job = self.wait_job(job_id, {"completed"})
        lines = log.read_text(encoding="ascii").splitlines()
        self.assertEqual(len(lines), 1)
        self.assertEqual(int(lines[0]), job["pid"])

    def check_group_cleanup(self, cancel):
        gate = self.new_gate("cancel-gate" if cancel else "timeout-gate")
        pidfile = self.root / (
            "cancel-pids" if cancel else "timeout-pids"
        )
        self.pidfiles.append(pidfile)
        waiter = self.write_script(
            "wait_gate.py",
            r"""
            import os
            import sys
            import time
            gate = sys.argv[1]
            deadline = time.monotonic() + 40
            while not os.path.exists(gate) and time.monotonic() < deadline:
                time.sleep(0.01)
            """,
        )
        parent_script = self.write_script(
            "group_parent.py",
            r"""
            import os
            import subprocess
            import sys
            import time
            pidfile, gate, waiter = sys.argv[1:4]
            grandchild = subprocess.Popen(
                [sys.executable, "-u", waiter, gate]
            )
            with open(pidfile, "w") as stream:
                stream.write("%d %d\n" % (os.getpid(), grandchild.pid))
            print("ready", flush=True)
            deadline = time.monotonic() + 40
            while not os.path.exists(gate) and time.monotonic() < deadline:
                time.sleep(0.01)
            """,
        )
        job_id = self.add_job(
            [
                sys.executable,
                "-u",
                str(parent_script),
                str(pidfile),
                str(gate),
                str(waiter),
            ],
            timeout_seconds=30 if cancel else 3,
        )
        worker = self.start_worker(job_id)
        pids = until(
            lambda: read_pidfile(pidfile), message="group descendants"
        )
        parent, grandchild = pids
        self.assertEqual(os.getpgid(parent), os.getpgid(grandchild))
        if cancel:
            with self.store.connection() as db:
                db.execute(
                    "UPDATE jobs SET cancel_requested=1 WHERE id=?",
                    (job_id,),
                )
            job = self.wait_job(job_id, {"cancelled"}, timeout=10)
        else:
            job = self.wait_job(job_id, {"timed_out"}, timeout=12)
        self.wait_worker(worker, timeout=5)
        until(
            lambda: not pid_alive(parent) and not pid_alive(grandchild),
            timeout=8,
            message="same-group descendants to be reaped",
        )
        self.assertEqual(job["pid"], parent)
        self.assertEqual(job["worker_pid"], worker.pid)
        gate.touch()

    def test_timeout_kills_same_group_grandchild(self):
        self.check_group_cleanup(cancel=False)

    def test_cancel_kills_same_group_grandchild(self):
        self.check_group_cleanup(cancel=True)

    def test_external_interrupted_row_is_preserved(self):
        marker = self.root / "interrupted-ran"
        child = self.write_script(
            "interrupted_child.py",
            r"""
            from pathlib import Path
            import sys
            Path(sys.argv[1]).write_text("ran", encoding="utf-8")
            """,
        )
        job_id = self.add_job(
            [sys.executable, "-u", str(child), str(marker)]
        )
        with self.store.connection() as db:
            db.execute(
                "UPDATE jobs SET status='interrupted', exit_code=23, "
                "bytes_written=17, truncated=1, error='external', "
                "heartbeat=? WHERE id=?",
                (time.time() - 1000, job_id),
            )
        Jobs.reconcile(SimpleNamespace(store=self.store))
        before = self.store.job(job_id)
        self.assertEqual(before["status"], "interrupted")
        self.assertEqual(before["error"], "external")
        self.wait_worker(self.start_worker(job_id), timeout=5)
        after = self.store.job(job_id)
        for key in (
            "status",
            "pid",
            "worker_pid",
            "exit_code",
            "bytes_written",
            "truncated",
            "error",
        ):
            self.assertEqual(after[key], before[key])
        self.assertFalse(marker.exists())

    def test_sigkill_reconcile_has_no_replay_and_recovers_same_id(self):
        gate = self.new_gate("crash-release")
        pidfile = self.root / "crash-pids"
        self.pidfiles.append(pidfile)
        log = self.root / "crash-runs.log"
        grandchild_script = self.write_script(
            "crash_grandchild.py",
            r"""
            import os
            import sys
            import time
            gate, log = sys.argv[1:3]
            deadline = time.monotonic() + 45
            while not os.path.exists(gate) and time.monotonic() < deadline:
                time.sleep(0.01)
            fd = os.open(
                log, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600
            )
            os.write(
                fd,
                ("grandchild %d\n" % os.getpid()).encode("ascii"),
            )
            os.close(fd)
            """,
        )
        parent_script = self.write_script(
            "crash_parent.py",
            r"""
            import os
            import subprocess
            import sys
            import time
            pidfile, gate, grandchild_script, log = sys.argv[1:5]

            def record(kind):
                fd = os.open(
                    log, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600
                )
                os.write(
                    fd,
                    (kind + " " + str(os.getpid()) + "\n").encode("ascii"),
                )
                os.close(fd)

            record("start")
            grandchild = subprocess.Popen(
                [sys.executable, "-u", grandchild_script, gate, log]
            )
            with open(pidfile, "w") as stream:
                stream.write("%d %d\n" % (os.getpid(), grandchild.pid))
            print("ready", flush=True)
            deadline = time.monotonic() + 45
            while not os.path.exists(gate) and time.monotonic() < deadline:
                time.sleep(0.01)
            record("parent-release")
            """,
        )
        job_id = self.add_job(
            [
                sys.executable,
                "-u",
                str(parent_script),
                str(pidfile),
                str(gate),
                str(grandchild_script),
                str(log),
            ],
            timeout_seconds=60,
        )
        worker = self.start_worker(job_id)
        running = self.wait_job(job_id, {"running"})
        self.assertEqual(running["worker_pid"], worker.pid)
        parent, grandchild = until(
            lambda: read_pidfile(pidfile), message="crash descendants"
        )
        worker.kill()
        self.wait_worker(worker, timeout=5)
        until(lambda: not pid_alive(parent) and not pid_alive(grandchild),
              message="owned group cleanup independent of database reconciliation")

        with self.store.connection() as db:
            db.execute(
                "UPDATE jobs SET heartbeat=? WHERE id=?",
                (time.time() - 121, job_id),
            )
        Jobs.reconcile(SimpleNamespace(store=self.store))
        until(
            lambda: not pid_alive(parent) and not pid_alive(grandchild),
            timeout=10,
            message="stale descendants to be reaped",
        )
        after = self.store.job(job_id)
        self.assertIsNotNone(after)
        self.assertEqual(after["status"], "interrupted")
        self.wait_worker(self.start_worker(job_id), timeout=5)
        self.assertEqual(self.store.job(job_id), after)
        lines = log.read_text(encoding="ascii").splitlines()
        self.assertEqual(len(lines), 1)
        self.assertTrue(lines[0].startswith("start "))


if __name__ == "__main__":
    unittest.main()
