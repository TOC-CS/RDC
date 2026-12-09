"""Local notifications are hints. The durable row always owns completion."""
import os
from pathlib import Path
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from rdc.files import Files
from rdc.jobs import Jobs
from rdc.store import Store


@unittest.skipUnless(os.name == 'posix', 'POSIX notification pipe')
class WakeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        settings = SimpleNamespace(state_dir=self.root/'state', allow_exec=True, roots=[self.root], access_mode='workspace',
            job_timeout=10, max_output_bytes=65536, max_read_bytes=65536, max_concurrent_jobs=4)
        self.jobs = Jobs(settings, Store(self.root/'state'), Files(settings))

    def call(self, code, key='original', wait=3000):
        return self.jobs.run([sys.executable, '-c', code], str(self.root),
                             idempotency_key=key, wait_ms=wait)

    def test_fresh_job_waits_for_notification_without_sleep_polling(self):
        with patch('rdc.jobs.time.sleep', side_effect=AssertionError('timer polling')):
            result = self.call("import time; time.sleep(.08); print('saved'); raise SystemExit(7)")
        self.assertTrue(result['complete'])
        self.assertEqual(result['job']['exit_code'], 7)
        self.assertEqual(result['output']['text'], 'saved\n')
        self.assertEqual(result['output']['job_id'], result['job']['id'])

    def test_deadline_then_same_key_recovers_one_execution(self):
        code = "import time; time.sleep(.15); open('count','a').write('x'); print('done')"
        first = self.call(code, wait=1)
        self.assertFalse(first['complete'])
        self.assertIsNone(first['output'])
        last = self.call(code)
        self.assertTrue(last['reused'])
        self.assertEqual(first['job']['id'], last['job']['id'])
        self.assertEqual(last['output']['text'], 'done\n')
        self.assertEqual((self.root/'count').read_text(), 'x')

    def test_pipe_setup_failure_keeps_ordinary_durable_execution(self):
        with patch('rdc.jobs._open_notice', return_value=None):
            result = self.call("print('fallback')")
        self.assertEqual(result['output']['text'], 'fallback\n')

    def test_early_close_cannot_turn_a_running_job_into_success(self):
        original = self.jobs.start
        def no_sender(*args, **kwargs):
            kwargs.pop('_notice_fd', None)
            return original(*args, **kwargs)
        code = "import time; time.sleep(.25); print('later')"
        with patch.object(self.jobs, 'start', side_effect=no_sender):
            first = self.call(code, wait=20)
        self.assertFalse(first['complete'])
        self.assertIsNone(first['output'])
        later = self.call(code)
        self.assertEqual(later['job']['id'], first['job']['id'])
        self.assertEqual(later['output']['text'], 'later\n')

    def test_launch_failure_closes_both_descriptors(self):
        import errno
        from rdc.errors import RDCError

        reader, writer = os.pipe()
        with patch('rdc.jobs._open_notice', return_value=(reader, writer)), \
             patch('rdc.jobs.subprocess.Popen', side_effect=OSError('fixture launch failed')):
            with self.assertRaises(RDCError) as caught:
                self.call("print('never')")
        self.assertEqual(caught.exception.code, 'launch_failed')
        for fd in (reader, writer):
            with self.assertRaises(OSError) as closed:
                os.fstat(fd)
            self.assertEqual(closed.exception.errno, errno.EBADF)

    def test_poll_failure_returns_original_result(self):
        with patch('rdc.jobs.select.poll') as factory:
            factory.return_value.poll.side_effect = OSError('notification lost')
            result = self.call("import time; time.sleep(.04); print('kept')")
        self.assertTrue(factory.return_value.poll.called)
        self.assertEqual(result['output']['text'], 'kept\n')
        self.assertEqual(result['job']['exit_code'], 0)
