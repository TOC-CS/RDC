import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'deploy' / 'macos_worker_profile.py'


class WorkerProfileTests(unittest.TestCase):
    def render(self, state, port):
        return subprocess.run([sys.executable, str(SCRIPT), '--state-dir', str(state),
                               '--port', str(port)], capture_output=True,
                              env=dict(os.environ, PRIVATE_TEST_MARKER='excluded-value'))

    def test_existing_profile_keeps_interpreter_and_grants(self):
        with tempfile.TemporaryDirectory(prefix='rdc space ') as root:
            state = Path(root).resolve()
            (state/'config.json').write_text('{}')
            r = self.render(state, 18880)
            self.assertEqual(r.returncode, 0, r.stderr)
            p = plistlib.loads(r.stdout)
            self.assertEqual(p['ProgramArguments'], [sys.executable, '-B', '-m', 'rdc',
                'serve', '--state-dir', str(state), '--host', '127.0.0.1', '--port', '18880'])
            self.assertFalse(p['RunAtLoad'])
            self.assertFalse(p['KeepAlive'])
            self.assertNotIn(b'excluded-value', r.stdout)
            self.assertEqual(set(p['EnvironmentVariables']), {'PATH','PYTHONPATH'})
            self.assertEqual(list(state.iterdir()), [state/'config.json'])

    def test_invalid_port_or_missing_state_produces_no_profile(self):
        with tempfile.TemporaryDirectory() as root:
            missing = Path(root)/'absent'
            r = self.render(missing, 18880)
            self.assertNotEqual(r.returncode, 0)
            self.assertFalse(missing.exists())
            self.assertFalse(r.stdout)
            (Path(root)/'config.json').write_text('{}')
            for port in (0, 65536):
                r = self.render(root, port)
                self.assertNotEqual(r.returncode, 0)
                self.assertFalse(r.stdout)
