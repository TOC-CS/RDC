import os
import select
import signal
import subprocess
import sys
import time
import unittest
from unittest.mock import patch

from rdc.worker import terminate_tree


def live_group_members(pgid):
    result = subprocess.run(
        ['/bin/ps', '-axo', 'pid=,pgid=,stat='],
        check=True, capture_output=True, text=True, timeout=2,
    )
    members = []
    for line in result.stdout.splitlines():
        parts = line.split()
        if len(parts) == 3:
            pid, group, state = parts
            if int(group) == pgid and not state.startswith('Z'):
                members.append(int(pid))
    return members


@unittest.skipUnless(sys.platform == 'darwin', 'Darwin process-group behavior')
class DarwinOwnedCancellation(unittest.TestCase):
    def start_tree(self, ignore_term):
        child = ('import signal,time; '
                 + ('signal.signal(signal.SIGTERM, signal.SIG_IGN); ' if ignore_term else '')
                 + 'print("ready", flush=True); time.sleep(4)')
        parent = (
            'import subprocess,sys; '
            'child=subprocess.Popen([sys.executable,"-c",sys.argv[1]],'
            'stdout=subprocess.PIPE,text=True); '
            'assert child.stdout.readline().strip()=="ready"; '
            'print(child.pid,flush=True); child.wait()'
        )
        process = subprocess.Popen(
            [sys.executable, '-c', parent, child],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, start_new_session=True,
        )
        self.addCleanup(process.stderr.close)
        self.addCleanup(process.stdout.close)
        self.addCleanup(process.wait, timeout=6)
        ready, _, _ = select.select([process.stdout], [], [], 3)
        self.assertTrue(ready, 'owned fixture readiness timeout')
        child_pid = int(process.stdout.readline().strip())
        self.assertEqual(os.getpgid(process.pid), process.pid)
        self.assertEqual(os.getpgid(child_pid), process.pid)
        self.assertEqual(os.getsid(child_pid), process.pid)
        return process

    def terminate_observed(self, process):
        calls = []
        original = os.killpg

        def observe(pgid, sig):
            self.assertEqual(pgid, process.pid, 'only owned group may be signaled')
            calls.append(sig)
            return original(pgid, sig)

        with patch('rdc.worker.os.killpg', side_effect=observe):
            terminate_tree(process)
        return calls

    def test_no_force_signal_when_term_settled_owned_group(self):
        process = self.start_tree(False)
        calls = self.terminate_observed(process)
        self.assertEqual(process.wait(timeout=2), -signal.SIGTERM)
        self.assertEqual(live_group_members(process.pid), [])
        self.assertIn(signal.SIGTERM, calls)
        self.assertNotIn(signal.SIGKILL, calls,
                         'must not force-signal an already settled group')

    def test_live_term_resistant_owned_descendant_is_still_terminated(self):
        process = self.start_tree(True)
        calls = self.terminate_observed(process)
        self.assertEqual(process.wait(timeout=2), -signal.SIGTERM)
        self.assertIn(signal.SIGKILL, calls)
        deadline = time.monotonic() + 1
        while live_group_members(process.pid) and time.monotonic() < deadline:
            time.sleep(.02)
        self.assertEqual(live_group_members(process.pid), [])

    def test_live_group_permission_denial_remains_visible(self):
        process = self.start_tree(False)
        with patch('rdc.worker.os.killpg',
                   side_effect=PermissionError(1, 'Operation not permitted')):
            with self.assertRaises(PermissionError):
                terminate_tree(process)


if __name__ == '__main__':
    unittest.main(verbosity=2)
