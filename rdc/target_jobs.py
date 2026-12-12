"""Correlate a durable job with the intended paired desktop and logical request."""
from copy import deepcopy
import subprocess

from . import connect_native
from .errors import RDCError

START = 'rdc_target_job_start'
STATUS = 'rdc_target_job_status'
OUTPUT = 'rdc_target_job_output'
TOOLS = (START, STATUS, OUTPUT)
PREFIX = 'rdc-target-v1:'
_ID = {'type': 'string', 'minLength': 36, 'maxLength': 36,
       'pattern': r'^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'}


def descriptors(items):
    original = {item['name']: item for item in items}
    for name, description in (
        (START, 'Start a durable job only on the explicitly assigned paired desktop. '
                'Use a fresh UUID idempotency_key per logical job. Never substitute a different worker.'),
        (STATUS, 'Recover the same desktop job by its original target and UUID idempotency_key. '
                 'Supply job_id when known. Missing evidence never authorizes replay.'),
        (OUTPUT, 'Read output for the exact desktop, original UUID idempotency_key and job_id. '
                 'Use next_offset for subsequent bytes.'),
    ):
        item = deepcopy(original[name.replace('rdc_target_', 'rdc_')])
        item.update(name=name, description=description)
        schema = item['inputSchema']
        schema['properties'].update(
            target_device_id=dict(_ID, description='Exact assigned worker UUID, independently confirmed.'),
            idempotency_key=dict(_ID, description='Original logical job UUID, distinct from cloud request ID.'))
        schema['required'] = ([] if name == STATUS else schema['required']) + [
            'target_device_id', 'idempotency_key']
        yield item


def validate(arguments, actual):
    expected = arguments['target_device_id']
    if arguments['idempotency_key'] == '00000000-0000-0000-0000-000000000000':
        raise RDCError('invalid_arguments', 'A nonzero job UUID is required.')
    if expected != actual:
        raise RDCError('target_mismatch', 'The assigned desktop is unavailable on this connection.')


def _check_native(expected, actual):
    try:
        result = subprocess.run([connect_native.executable(), 'check-target', expected, actual],
                                capture_output=True, timeout=5)
    except (OSError, RuntimeError, ValueError, TypeError, subprocess.SubprocessError) as exc:
        raise RDCError('target_unavailable', 'Native desktop verification unavailable.') from exc
    if result.returncode or result.stdout != b'target_match_v1\n' or result.stderr:
        raise RDCError('target_unavailable', 'Native desktop verification failed.')


def _unmatched():
    return RDCError('target_job_mismatch', 'No matching desktop job. Recover the original before retrying.')


def dispatch(jobs, name, args):
    params = dict(args)
    target = params.pop('target_device_id')
    key = params.pop('idempotency_key')
    actual = jobs.store.device_id
    validate(args, actual)
    _check_native(target, actual)
    binding = PREFIX + target + ':' + key
    if name == START:
        reply = jobs.start(**params, idempotency_key=binding, _target_scope=(target, key))
        job = reply['job']
    else:
        with jobs.store.connection() as db:
            row = db.execute('SELECT job_id AS id FROM target_jobs_v1 WHERE device_id=? AND operation_key=?',
                             (target, key)).fetchone()
        if not row or params.get('job_id', row['id']) != row['id']:
            raise _unmatched()
        reply = jobs.status(row['id'])
        job = reply['job']
        if job['id'] != row['id']:
            raise _unmatched()
    if job['device_id'] != target or job['client_key'] != binding or jobs.store.device_id != target:
        raise _unmatched()
    if name == OUTPUT:
        reply = jobs.output(**params, job_snapshot=job)
        if (reply['job_id'] != job['id'] or reply['device_id'] != target
                or jobs.store.device_id != target):
            raise _unmatched()
    else:
        reply = dict(reply, job=dict(job, client_key=key))
    return dict(reply, target_device_id=target, idempotency_key=key)
