import os
import shutil
import sys
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from rdc import native_terminal
from rdc.errors import RDCError
from rdc.files import Files
from rdc.jobs import Jobs
from rdc.store import Store


ORIGINAL_PLATFORM = sys.platform
ORIGINAL_RDC = Path(native_terminal.__file__).resolve().parent
HELPER_RELATIVE = Path('native/terminal-capture/target/release/rdc-terminal-bridge')
FAKE_HELPER = """#!/bin/sh
if [ -n "$RDC_TEST_NATIVE_MARKER" ]; then
    printf '%s|%s|%s\\n' "$$" "$0" "$*" >> "$RDC_TEST_NATIVE_MARKER"
fi
sleep 1
"""


class _FakeProcess:
    def __init__(self, pid=424242):
        self.pid = pid

    def wait(self):
        return 0


class _FakeWarmPool:
    def __init__(self, slot=None):
        self.slot = slot
        self.take_calls = 0
        self.uncertain = 0

    def take(self, environment):
        self.take_calls += 1
        return self.slot

    def note_uncertain(self):
        self.uncertain += 1

    def snapshot(self):
        return {}

    def close(self):
        pass


class _UncertainSlot:
    def __init__(self, error):
        self.error = error
        self.identifier = None

    def assign(self, identifier, log_fd, notice_fd):
        self.identifier = identifier
        raise self.error


def _error_parts(error):
    code = getattr(error, 'code', None)
    details = getattr(error, 'details', None)
    if code is None and error.args:
        code = error.args[0]
    if details is None and len(error.args) > 2:
        details = error.args[2]
    return code, details or {}


class NativeTerminalTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.checkout = self.root / 'checkout'
        self.checkout.mkdir()
        shutil.copytree(ORIGINAL_RDC, self.checkout / 'rdc')
        self.helper = self.checkout / HELPER_RELATIVE

        environment = mock.patch.dict(os.environ, {native_terminal.ENV_NAME: '1'})
        environment.start()
        self.addCleanup(environment.stop)

        platform = mock.patch.object(native_terminal.sys, 'platform', 'darwin')
        platform.start()
        self.addCleanup(platform.stop)

        native_file = mock.patch.object(
            native_terminal, '__file__',
            str(self.checkout / 'rdc' / 'native_terminal.py'))
        native_file.start()
        self.addCleanup(native_file.stop)

        jobs_file = mock.patch(
            'rdc.jobs.__file__', str(self.checkout / 'rdc' / 'jobs.py'))
        jobs_file.start()
        self.addCleanup(jobs_file.stop)

    def _write_helper(self, mode=0o755, text=FAKE_HELPER):
        self.helper.parent.mkdir(parents=True, exist_ok=True)
        self.helper.write_text(text)
        self.helper.chmod(mode)
        return self.helper

    def _settings(self, warm=0, timeout=10):
        return SimpleNamespace(
            state_dir=self.root / 'state',
            allow_exec=True,
            roots=[self.root],
            access_mode='workspace',
            job_timeout=timeout,
            max_output_bytes=65536,
            max_read_bytes=65536,
            max_concurrent_jobs=4,
            warm_terminal_workers=warm,
        )

    def _jobs(self, warm=0, timeout=10):
        settings = self._settings(warm=warm, timeout=timeout)
        jobs = Jobs(settings, Store(settings.state_dir), Files(settings))
        self.addCleanup(jobs.close)
        return jobs

    @staticmethod
    def _wait_for(predicate, timeout=5.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if predicate():
                return True
            time.sleep(0.01)
        return predicate()

    @staticmethod
    def _marker_lines(path):
        try:
            return [line for line in path.read_text().splitlines() if line]
        except FileNotFoundError:
            return []

    def test_opt_in_is_explicit_fixed_and_platform_scoped(self):
        self._write_helper()
        self.assertEqual(native_terminal.validated_helper(), self.helper)

        with mock.patch.dict(os.environ, {native_terminal.ENV_NAME: '0'}):
            self.assertIsNone(native_terminal.validated_helper())

        with mock.patch.object(native_terminal.sys, 'platform', 'linux'):
            self.assertIsNone(native_terminal.validated_helper())

        decoy_dir = self.root / 'path-bin'
        decoy_dir.mkdir()
        decoy = decoy_dir / 'rdc-terminal-bridge'
        decoy.write_text('#!/bin/sh\\nexit 0\\n')
        decoy.chmod(0o755)
        self.helper.unlink()
        with mock.patch.dict(os.environ, {'PATH': str(decoy_dir)}):
            self.assertIsNone(native_terminal.validated_helper())

    def test_helper_and_checkout_permissions_are_validated(self):
        self._write_helper(mode=0o777)
        self.assertIsNone(native_terminal.validated_helper())

        self.helper.chmod(0o755)
        self.assertIsNotNone(native_terminal.validated_helper())

        release = self.helper.parent
        release.chmod(0o777)
        self.assertIsNone(native_terminal.validated_helper())
        release.chmod(0o755)

        elsewhere = self.root / 'elsewhere-helper'
        elsewhere.write_text(FAKE_HELPER)
        elsewhere.chmod(0o755)
        self.helper.unlink()
        self.helper.symlink_to(elsewhere)
        self.assertIsNone(native_terminal.validated_helper())

    def test_symlinked_home_is_canonicalized(self):
        home = self.root / 'home'
        checkout = home / 'checkout'
        shutil.copytree(ORIGINAL_RDC, checkout / 'rdc')
        helper = checkout / HELPER_RELATIVE
        helper.parent.mkdir(parents=True, exist_ok=True)
        helper.write_text(FAKE_HELPER)
        helper.chmod(0o755)

        home_link = self.root / 'home-link'
        home_link.symlink_to(home, target_is_directory=True)
        with mock.patch.dict(os.environ, {'HOME': str(home_link)}):
            with mock.patch.object(
                    native_terminal, '__file__',
                    str(home_link / 'checkout' / 'rdc' / 'native_terminal.py')):
                self.assertEqual(native_terminal.validated_helper(), helper)

    def test_native_spec_support_matches_documented_limits(self):
        payload = {
            'argv': ['/bin/echo', ''],
            'cwd': '/tmp',
            'timeout': 604800,
            'max_output_bytes': 65536,
        }
        self.assertTrue(native_terminal.supported_spec(payload))

        for timeout in (0, -1, 604800.1, True, float('inf')):
            self.assertFalse(
                native_terminal.supported_spec(dict(payload, timeout=timeout)),
                timeout)

        for argv in ([], ['/bin/echo', 1], 'echo'):
            self.assertFalse(
                native_terminal.supported_spec(dict(payload, argv=argv)),
                argv)

        self.assertTrue(
            native_terminal.supported_spec(dict(payload, max_output_bytes=0)))
        self.assertFalse(
            native_terminal.supported_spec(dict(payload, max_output_bytes=-1)))

    def test_missing_helper_falls_back_before_any_dispatch(self):
        jobs = self._jobs(warm=0)
        pool = _FakeWarmPool()
        jobs._warm_pool = pool
        process = _FakeProcess()

        with mock.patch('rdc.jobs.subprocess.Popen', return_value=process) as popen:
            result = jobs.run(['/bin/cat'], str(self.root), wait_ms=0)

        self.assertEqual(pool.take_calls, 0)
        popen.assert_called_once()
        command = popen.call_args.args[0]
        self.assertEqual(command[:3], [sys.executable, '-m', 'rdc.worker'])
        self.assertEqual(result['job']['status'], 'queued')
        self.assertEqual(result['job']['worker_pid'], process.pid)

    def test_untrusted_helper_falls_back_before_any_dispatch(self):
        self._write_helper(mode=0o777)
        jobs = self._jobs(warm=0)
        pool = _FakeWarmPool()
        jobs._warm_pool = pool
        process = _FakeProcess()

        with mock.patch('rdc.jobs.subprocess.Popen', return_value=process) as popen:
            jobs.run(['/bin/cat'], str(self.root), wait_ms=0)

        self.assertEqual(pool.take_calls, 0)
        command = popen.call_args.args[0]
        self.assertEqual(command[:3], [sys.executable, '-m', 'rdc.worker'])

    def test_unsupported_spec_uses_python_before_dispatch(self):
        self._write_helper()
        jobs = self._jobs(warm=0, timeout=604801)
        pool = _FakeWarmPool()
        jobs._warm_pool = pool
        process = _FakeProcess()

        with mock.patch('rdc.jobs.subprocess.Popen', return_value=process) as popen:
            jobs.run(['/bin/echo', ''], str(self.root),
                     timeout=604801, wait_ms=0)

        self.assertEqual(pool.take_calls, 0)
        command = popen.call_args.args[0]
        self.assertEqual(command[:3], [sys.executable, '-m', 'rdc.worker'])

    def test_default_behavior_remains_python_without_opt_in(self):
        self._write_helper()
        with mock.patch.dict(os.environ, {native_terminal.ENV_NAME: '0'}):
            jobs = self._jobs(warm=0)
            with mock.patch(
                    'rdc.jobs.subprocess.Popen',
                    return_value=_FakeProcess()) as popen:
                jobs.run(['/bin/cat'], str(self.root), wait_ms=0)

        command = popen.call_args.args[0]
        self.assertEqual(command[:3], [sys.executable, '-m', 'rdc.worker'])

    def test_native_post_dispatch_uncertainty_keeps_original_job(self):
        self._write_helper()
        jobs = self._jobs(warm=0)
        process = _FakeProcess()

        with mock.patch('rdc.jobs.subprocess.Popen', return_value=process) as popen:
            with mock.patch.object(
                    jobs.store, 'job', side_effect=RuntimeError('readback failed')):
                with self.assertRaises(RDCError) as caught:
                    jobs.run(['/bin/cat'], str(self.root),
                             wait_ms=0, idempotency_key='same')

        code, details = _error_parts(caught.exception)
        self.assertEqual(code, 'launch_uncertain')
        job_id = details['job_id']
        popen.assert_called_once()
        self.assertEqual(popen.call_args.args[0][0], str(self.helper))

        with mock.patch(
                'rdc.jobs.subprocess.Popen',
                return_value=_FakeProcess()) as retry_popen:
            recovered = jobs.run(['/bin/cat'], str(self.root),
                                 wait_ms=0, idempotency_key='same')

        retry_popen.assert_not_called()
        self.assertTrue(recovered['reused'])
        self.assertEqual(recovered['job']['id'], job_id)

    def test_warm_handoff_uncertainty_never_falls_back(self):
        self._write_helper()
        jobs = self._jobs(warm=0)
        slot = _UncertainSlot(OSError('delivered then failed'))
        pool = _FakeWarmPool(slot)
        jobs._warm_pool = pool

        with mock.patch('rdc.jobs.subprocess.Popen') as popen:
            with self.assertRaises(RDCError) as caught:
                jobs.run(['/bin/cat'], str(self.root),
                         wait_ms=0, idempotency_key='warm')

        code, _ = _error_parts(caught.exception)
        self.assertEqual(code, 'launch_uncertain')
        popen.assert_not_called()
        self.assertEqual(pool.take_calls, 1)
        self.assertEqual(pool.uncertain, 1)
        self.assertIsNotNone(slot.identifier)
        self.assertEqual(jobs.store.job(slot.identifier)['status'], 'queued')

        with mock.patch('rdc.jobs.subprocess.Popen') as retry_popen:
            recovered = jobs.run(['/bin/cat'], str(self.root),
                                 wait_ms=0, idempotency_key='warm')

        retry_popen.assert_not_called()
        self.assertEqual(pool.take_calls, 1)
        self.assertTrue(recovered['reused'])
        self.assertEqual(recovered['job']['id'], slot.identifier)

    def test_cold_native_dispatch_executes_fixed_helper_and_recovers(self):
        self._write_helper()
        marker = self.root / 'cold-native.marker'
        with mock.patch.dict(
                os.environ, {'RDC_TEST_NATIVE_MARKER': str(marker)}):
            jobs = self._jobs(warm=0)
            result = jobs.run(
                ['/bin/cat', 'unused'], str(self.root),
                wait_ms=1, idempotency_key='cold')
            self.assertTrue(self._wait_for(
                lambda: len(self._marker_lines(marker)) >= 1))

            lines = self._marker_lines(marker)
            pid_text, helper_text, arguments = lines[0].split('|', 2)
            parts = arguments.split()
            self.assertEqual(helper_text, str(self.helper))
            self.assertEqual(parts[0], str(jobs.store.directory))
            self.assertEqual(parts[1], result['job']['id'])
            self.assertTrue(parts[2].isdigit())
            self.assertFalse(result['complete'])

            again = jobs.run(
                ['/bin/cat', 'unused'], str(self.root),
                wait_ms=0, idempotency_key='cold')
            self.assertTrue(again['reused'])
            self.assertEqual(again['job']['id'], result['job']['id'])
            time.sleep(0.1)
            self.assertEqual(len(self._marker_lines(marker)), 1)

    @unittest.skipUnless(
        ORIGINAL_PLATFORM == 'darwin',
        'warm process integration requires macOS')
    @unittest.skipUnless(os.environ.get("RDC_TEST_NATIVE"), "requires built helper")
    def test_warm_native_dispatch_and_identity_recovery(self):
        self.helper.parent.mkdir(parents=True)
        shutil.copy2(os.environ["RDC_TEST_NATIVE"], self.helper)
        jobs = self._jobs(warm=1)
        self.assertTrue(self._wait_for(
            lambda: jobs.warm_status()["ready_workers"] >= 1, timeout=10))
        args = ["/bin/echo", "warm"]
        result = jobs.run(args, str(self.root), wait_ms=3000, idempotency_key="warm")
        self.assertTrue(result["complete"], result)
        self.assertEqual(result["output"]["text"], "warm\n")
        self.assertTrue(result["job"]["stdin_closed"])
        again = jobs.run(args, str(self.root), wait_ms=0, idempotency_key="warm")
        self.assertTrue(again["reused"])
        self.assertEqual(again["job"]["id"], result["job"]["id"])
        self.assertEqual(jobs.warm_status()["warm_dispatches"], 1)

    @unittest.skipUnless(ORIGINAL_PLATFORM == "darwin" and os.environ.get("RDC_TEST_NATIVE"),
                         "requires built macOS helper")
    def test_public_warm_input_close_and_cancel(self):
        self.helper.parent.mkdir(parents=True)
        shutil.copy2(os.environ["RDC_TEST_NATIVE"], self.helper)
        jobs = self._jobs(warm=1)
        for cancel in (False, True):
            self.assertTrue(self._wait_for(lambda: jobs.warm_status()["ready_workers"], 10))
            jid = jobs.start(["/bin/cat"], str(self.root))["job"]["id"]
            self.assertTrue(self._wait_for(lambda: jobs.store.job(jid)["status"] == "running"))
            if cancel:
                jobs.cancel(jid)
                expected = "cancelled"
            else:
                jobs.input(jid, "first ")
                jobs.input(jid, "second", close=True)
                expected = "completed"
            self.assertTrue(self._wait_for(lambda: jobs.store.job(jid)["status"] == expected))
            if not cancel:
                self.assertEqual(jobs.output(jid)["text"], "first second")
                with jobs.store.connection() as db:
                    self.assertEqual(db.execute(
                        "SELECT SUM(delivered) FROM job_input WHERE job_id=?", (jid,)
                    ).fetchone()[0], 2)
        self.assertEqual(jobs.warm_status()["warm_dispatches"], 2)


if __name__ == "__main__":
    unittest.main()
