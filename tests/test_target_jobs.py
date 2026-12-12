import os
import sys
import tempfile
import time
import unittest
import uuid
from pathlib import Path
from unittest.mock import patch

from rdc.config import Settings
from rdc.engine import Engine

START = 'rdc_target_job_start'
STATUS = 'rdc_target_job_status'
OUTPUT = 'rdc_target_job_output'


class TargetJobs(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.settings = Settings(self.root/'state', [self.root], approval_mode='trusted',
                                 allow_exec=True, browser_backend='disabled')
        self.e = Engine(self.settings)
        self.addCleanup(lambda: self.e.close())
        if os.environ.get('RDC_TEST_INSTALLED_TARGET') != '1':
            # Source-only unit tests use a synthetic return, never a synthetic job.
            if self._testMethodName not in ('test_no_native_fallback', 'test_stale_native_reply'):
                native = patch('rdc.target_jobs._check_native', return_value=None)
                native.start()
                self.addCleanup(native.stop)
        self.target = self.e.store.device_id
        self.scope = dict(target_device_id=self.target, idempotency_key=str(uuid.uuid4()))
        self.command = dict(argv=[sys.executable, '-c', 'print("task-one")'], cwd=str(self.root))

    def deny(self, name, args, code):
        outcome = self.e.call(name, args)
        self.assertEqual(outcome.get('error', {}).get('code'), code, outcome)
        self.assertNotIn('text', outcome)
        self.assertNotIn('job', outcome)

    def test_stale_host_and_legacy(self):
        for field in self.scope:
            args = {**self.scope, **self.command}
            del args[field]
            self.deny(START, args, 'invalid_arguments')
        self.deny('rdc_job_start', {**self.scope, **self.command}, 'invalid_arguments')
        self.assertEqual(self.e.jobs.count(), 0)

    def test_no_wrong_device_reservation(self):
        self.settings.approval_mode = 'review'
        self.deny(START, {**self.command, **self.scope, 'target_device_id': str(uuid.uuid4())},
                  'target_mismatch')
        self.assertEqual(self.e.jobs.count(), 0)
        with self.e.store.connection() as db:
            self.assertEqual(db.execute('select count(*) from approvals').fetchone()[0], 0)

    def test_no_native_fallback(self):
        with patch('rdc.connect_native.executable', side_effect=RuntimeError('private detail')):
            self.deny(START, {**self.scope, **self.command}, 'target_unavailable')
        self.assertEqual(self.e.jobs.count(), 0)

    def test_owner_controls(self):
        args = {**self.scope, **self.command}
        self.settings.allow_exec = False
        self.deny(START, args, 'capability_disabled')
        self.settings.allow_exec = True
        self.e.store.set('paused', 'true')
        self.deny(START, args, 'paused')
        self.e.store.set('paused', 'false')
        self.settings.approval_mode = 'review'
        request = self.e.call(START, args)
        self.assertEqual(request['status'], 'pending_approval')
        self.e.store.set('device_id', str(uuid.uuid4()))
        self.assertEqual(self.e.decide(request['request_id'], True)['error']['code'], 'target_mismatch')
        self.assertEqual(self.e.jobs.count(), 0)

    def test_persisted_recovery_conflict_and_output_isolation(self):
        args = {**self.scope, **self.command}
        first = self.e.call(START, args)
        self.assertTrue(first['ok'], first)
        job = first['job']['id']
        read = dict(self.scope, job_id=job)
        self.assertEqual(self.e.call(START, args)['job']['id'], job)
        self.deny(START, dict(args, argv=['/usr/bin/true']), 'idempotency_conflict')
        self.assertEqual(self.e.jobs.count(), 1)
        for _ in range(160):
            if self.e.call(STATUS, read)['job']['status'] == 'completed':
                break
            time.sleep(.05)
        self.assertEqual(self.e.call(STATUS, read)['job']['exit_code'], 0)
        self.e.close()
        self.e = Engine(self.settings)
        self.assertEqual(self.e.call(OUTPUT, read)['text'].strip(), 'task-one')
        self.assertEqual(self.e.call(OUTPUT, dict(read, offset=5))['text'].strip(), 'one')
        for name in (STATUS, OUTPUT):
            self.deny(name, dict(read, idempotency_key=str(uuid.uuid4())), 'target_job_mismatch')
            self.deny(name, dict(read, target_device_id=str(uuid.uuid4())), 'target_mismatch')
        self.e.store.set('device_id', str(uuid.uuid4()))
        self.deny(OUTPUT, read, 'target_mismatch')
        self.deny(OUTPUT, dict(read, target_device_id=self.e.store.device_id), 'target_job_mismatch')
        self.assertEqual(self.e.jobs.count(), 1)

    def test_missing_job_id_recovers_only_original_key(self):
        result = self.e.call(START, {**self.scope, **self.command})
        self.assertTrue(result['ok'], result)
        status = self.e.call(STATUS, self.scope)
        self.assertEqual(status['job']['id'], result['job']['id'])
        self.assertEqual(status['job']['client_key'], self.scope['idempotency_key'])
        self.deny(STATUS, dict(self.scope, job_id=str(uuid.uuid4())), 'target_job_mismatch')
        self.deny(START, {**self.command, **self.scope, 'idempotency_key': str(uuid.UUID(int=0))},
                  'invalid_arguments')
        self.deny('rdc_job_start', dict(self.command, idempotency_key='rdc-target-v1:reserved'),
                  'invalid_arguments')

    def test_identity_change_before_reservation(self):
        with patch('rdc.target_jobs._check_native',
                   side_effect=lambda *_: self.e.store.set('device_id', str(uuid.uuid4()))):
            self.deny(START, {**self.scope, **self.command}, 'target_mismatch')
        self.assertEqual(self.e.jobs.count(), 0)

    def test_stale_native_reply(self):
        with patch('rdc.target_jobs.subprocess.run') as run:
            run.return_value.returncode = 0
            run.return_value.stdout = b'target_match_v2\n'
            run.return_value.stderr = b''
            with patch('rdc.connect_native.executable', return_value='/synthetic'):
                self.deny(START, {**self.scope, **self.command}, 'target_unavailable')
        self.assertEqual(self.e.jobs.count(), 0)

    def test_legacy_record_is_never_a_scoped_result(self):
        legacy = 'rdc-target-v1:' + self.target + ':' + self.scope['idempotency_key']
        old = self.e.jobs.start(**self.command, idempotency_key=legacy)
        self.deny(STATUS, dict(self.scope, job_id=old['job']['id']), 'target_job_mismatch')
        self.deny(START, {**self.scope, **self.command}, 'target_job_mismatch')
        self.assertEqual(self.e.jobs.count(), 1)

    def test_pause_between_review_and_execution(self):
        self.settings.approval_mode = 'review'
        review = self.e.call(START, {**self.command, **self.scope})
        self.e.store.set('paused', 'true')
        self.assertEqual(self.e.decide(review['request_id'], True)['error']['code'], 'paused')
        self.assertEqual(self.e.jobs.count(), 0)
