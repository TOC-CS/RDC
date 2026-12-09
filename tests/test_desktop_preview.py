import base64
import io
import json
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

from PIL import Image

try:
    from rdc.desktop_preview import DesktopPreview
except ImportError:
    DesktopPreview = None
from rdc.errors import RDCError
from rdc.desktop_preview_platform import native_preview_supported

SESSION = '11111111-1111-4111-8111-111111111111'
OTHER = '22222222-2222-4222-8222-222222222222'
JOB = '33333333-3333-4333-8333-333333333333'


def frame(session=SESSION, **changes):
    out = io.BytesIO()
    Image.new('RGB', (100, 50), 'blue').save(out, format='PNG')
    result = dict(session_id=session, device_id='fixture-device',
                  mime_type='image/png', data=base64.b64encode(out.getvalue()).decode(),
                  width=100, height=50, viewport={'width':100, 'height':50},
                  cursor={'x':50, 'y':25, 'visible':True})
    result.update(changes)
    return result


class Process:
    def __init__(self):
        self.code = None
        self.stopped = 0
    def poll(self):
        return self.code
    def terminate(self):
        self.stopped += 1
        self.code = 0
    def wait(self, timeout=None):
        return self.code
    def kill(self):
        self.code = -9


class ReceivedFrames:
    """Record complete packets without introducing another poller in the tests."""
    def __init__(self, reader):
        self.socket = reader.dup()
        self.socket.setblocking(False)
        self.pending = bytearray()
        self.last = {}

    def latest(self):
        while True:
            try:
                part = self.socket.recv(65536)
            except BlockingIOError:
                break
            if not part:
                break
            self.pending.extend(part)
        while len(self.pending) >= 4:
            length, = struct.unpack('!I', self.pending[:4])
            if len(self.pending) < 4 + length:
                break
            self.last = json.loads(self.pending[4:4+length])
            del self.pending[:4+length]
        return self.last


class Backend:
    def __init__(self):
        self.started = []
    def start(self, reader, status_path, preview_id, session_id):
        p = Process()
        self.started.append((p, ReceivedFrames(reader), Path(status_path), preview_id, session_id))
        Path(status_path).write_text(json.dumps({'status':'open','preview_id':preview_id,'session_id':session_id}))
        return p


class DesktopPreviewTests(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(DesktopPreview, 'DesktopPreview controller is not implemented')
        self.tmp = tempfile.TemporaryDirectory()
        self.backend = Backend()
        self.controller = DesktopPreview(Path(self.tmp.name), lambda session_id, job_id=None:frame(session_id), backend=self.backend)
    def tearDown(self):
        if hasattr(self, 'controller'):
            self.controller.shutdown()
            for _, frames, _, _, _ in self.backend.started:
                frames.socket.close()
            self.tmp.cleanup()
    def eventually(self, predicate, timeout=2):
        end = time.monotonic()+timeout
        while time.monotonic()<end:
            if predicate():
                return
            time.sleep(.02)
        self.fail('Expected lifecycle transition did not arrive')
    def opened(self, **kwargs):
        return self.controller.open(SESSION, **kwargs)
    def test_disarm_before_arrival_creates_no_panel_and_cannot_hit_new_binding(self):
        self.controller.disarm(OTHER)
        self.controller.admit(OTHER, SESSION, None)
        result = self.controller.open(SESSION, open_id=OTHER)
        self.assertEqual(result['status'], 'closed')
        self.assertEqual(result['open_id'], OTHER)
        self.assertEqual(self.backend.started, [])
        legacy = self.opened()
        self.controller.disarm(OTHER)
        self.assertEqual(self.opened()['preview_id'], legacy['preview_id'])
        self.assertEqual(self.opened()['status'], 'open')

    def test_two_panes_share_exact_binding_until_both_release_it(self):
        for token in (OTHER, JOB):
            self.controller.admit(token, SESSION, None)
        first = self.controller.open(SESSION, open_id=OTHER)
        second = self.controller.open(SESSION, open_id=JOB)
        self.assertEqual(first['preview_id'], second['preview_id'])
        self.assertEqual(self.controller.disarm(OTHER)['status'], 'closed')
        self.assertIsNone(self.backend.started[0][0].poll())
        self.controller.disarm(JOB)
        self.assertIsNotNone(self.backend.started[0][0].poll())

    def test_lease_deadline_and_source_bound_renewal(self):
        from unittest.mock import patch
        with patch('rdc.desktop_preview._LEASE_SECONDS', .12):
            self.controller.admit(OTHER, SESSION, None)
            self.controller.open(SESSION, open_id=OTHER)
            time.sleep(.07)
            self.controller.observe(OTHER, SESSION, None)
            time.sleep(.07)
            self.assertIsNone(self.backend.started[0][0].poll())
            self.controller.observe(OTHER, JOB, None)
            self.eventually(lambda:self.backend.started[0][0].poll() is not None)
            self.assertEqual(self.controller.open(SESSION, open_id=OTHER)['status'],'closed')
        with self.assertRaises(RDCError):
            self.controller.admit(OTHER, JOB, None)

    def test_expired_approval_and_unknown_after_restart_are_fail_closed(self):
        from unittest.mock import patch
        with patch('rdc.desktop_preview._LEASE_SECONDS', .04):
            self.controller.admit(OTHER, SESSION, None)
            time.sleep(.06)
            self.controller.observe(OTHER, SESSION, None)
            self.assertEqual(self.controller.open(SESSION, open_id=OTHER)['status'],'closed')
        with self.assertRaises(RDCError):
            self.controller.open(SESSION, open_id=JOB)
        self.assertEqual(self.backend.started, [])

    def test_exact_binding_deduplicates_and_close_preserves_capture_source(self):
        calls=[]
        self.controller.capture=lambda s,job_id=None:(calls.append(s) or frame(s))
        a=self.opened();b=self.opened()
        self.assertEqual(a['preview_id'],b['preview_id'])
        self.assertEqual(len(self.backend.started),1)
        self.assertTrue(self.controller.close(a['preview_id'])['close_keeps_working'])
        count=len(calls);time.sleep(.6)
        self.assertEqual(len(calls),count)
        self.assertEqual(self.backend.started[0][0].stopped,1)
    def test_closed_tombstone_requires_explicit_reopen(self):
        a=self.opened();self.controller.close(a['preview_id'])
        self.assertEqual(self.opened()['status'],'closed')
        self.assertEqual(len(self.backend.started),1)
        b=self.opened(reopen=True)
        self.assertEqual(b['status'],'open')
        self.assertNotEqual(a['preview_id'],b['preview_id'])
        self.assertEqual(len(self.backend.started),2)
    def test_job_bindings_are_separate_and_passed_to_capture(self):
        calls=[]
        self.controller.capture=lambda s,job_id=None:(calls.append((s,job_id)) or frame(s,task={'job_id':job_id,'complete':False}) if job_id else frame(s))
        a=self.opened();b=self.opened(job_id=JOB)
        self.assertNotEqual(a['preview_id'],b['preview_id'])
        self.assertIn((SESSION,JOB),calls)
        self.assertEqual(b['job_id'],JOB)
    def test_invalid_or_unconfirmed_images_never_launch(self):
        for invalid in [frame(OTHER),frame(data='bad'),frame(mime_type='image/svg+xml'),frame(width=100000),frame(width=0),frame(device_id=''),frame(viewport={'width':0,'height':50})]:
            with self.subTest(invalid=list(invalid)):
                self.controller.capture=lambda *a,**k:invalid
                with self.assertRaises(RDCError):
                    self.opened(reopen=True)
                self.assertEqual(len(self.backend.started),0)
    def test_completed_task_does_not_launch(self):
        self.controller.capture=lambda s,job_id=None:{'session_id':s,'device_id':'fixture','task':{'job_id':JOB,'complete':True}}
        result=self.opened(job_id=JOB)
        self.assertEqual(result['status'],'closed')
        self.assertEqual(len(self.backend.started),0)
    def test_task_completion_closes_viewer_only(self):
        complete=threading.Event()
        self.controller.capture=lambda s,job_id=None:({'session_id':s,'device_id':'fixture','task':{'job_id':JOB,'complete':True}} if complete.is_set() else frame(s,task={'job_id':JOB,'complete':False}))
        a=self.opened(job_id=JOB);complete.set()
        self.eventually(lambda:self.backend.started[0][0].poll() is not None)
        self.assertEqual(self.opened(job_id=JOB)['status'],'closed')
    def test_foreign_closed_status_cannot_close_another_viewer(self):
        first = self.opened()
        second = self.controller.open(OTHER)
        proc, _, status, preview_id, session_id = self.backend.started[0]
        other_proc, _, other_status, other_id, other_session = self.backend.started[1]
        foreign = [
            {'status':'closed'},
            {'status':'closed','preview_id':other_id,'session_id':other_session},
            {'status':'closed','preview_id':preview_id,'session_id':other_session},
            {'status':'closed','preview_id':other_id,'session_id':session_id},
        ]
        for value in foreign:
            with self.subTest(value=value):
                status.write_text(json.dumps(value))
                observed = self.opened()
                self.assertEqual(observed['preview_id'], first['preview_id'])
                self.assertEqual(observed['status'], 'open')
                self.assertIsNone(proc.poll())
                self.assertIsNone(other_proc.poll())
        # A genuine close affects only its original viewer.
        status.write_text(json.dumps({'status':'closed','preview_id':preview_id,'session_id':session_id}))
        self.assertEqual(self.opened()['status'], 'closed')
        self.assertIsNotNone(proc.poll())
        self.assertEqual(self.controller.open(OTHER)['preview_id'], second['preview_id'])
        self.assertEqual(self.controller.open(OTHER)['status'], 'open')
        self.assertIsNone(other_proc.poll())

    def test_foreign_closed_start_ack_is_ignored_until_owned_open(self):
        original = self.backend.start
        timer = None
        def start(reader, status_path, preview_id, session_id):
            nonlocal timer
            proc = original(reader, status_path, preview_id, session_id)
            status = Path(status_path)
            status.write_text(json.dumps({'status':'closed','preview_id':OTHER,'session_id':session_id}))
            def acknowledge():
                tmp = status.with_suffix('.fixture')
                tmp.write_text(json.dumps({'status':'open','preview_id':preview_id,'session_id':session_id}))
                tmp.replace(status)
            timer = threading.Timer(.15, acknowledge)
            timer.start()
            return proc
        self.backend.start = start
        try:
            result = self.opened()
            self.assertEqual(result['status'], 'open')
            self.assertEqual(len(self.backend.started), 1)
            self.assertIsNone(self.backend.started[0][0].poll())
        finally:
            if timer is not None:
                timer.cancel()
                timer.join(1)

    def test_foreign_open_ack_alone_never_establishes_window(self):
        original = self.backend.start
        def start(reader, status_path, preview_id, session_id):
            proc = original(reader, status_path, preview_id, session_id)
            Path(status_path).write_text(json.dumps({'status':'open','preview_id':OTHER,'session_id':session_id}))
            return proc
        self.backend.start = start
        with self.assertRaises(RDCError):
            self.opened()
        self.assertEqual(self.backend.started[0][0].stopped, 1)
        self.assertEqual(self.opened()['status'], 'closed')

    def test_crash_or_user_close_never_reopens(self):
        a=self.opened();proc,_,status,_,_=self.backend.started[0]
        status.write_text(json.dumps({'status':'closed','preview_id':a['preview_id'],'session_id':SESSION}))
        self.eventually(lambda:proc.poll() is not None)
        self.assertEqual(self.opened()['status'],'closed')
        b=self.opened(reopen=True);self.backend.started[1][0].code=7
        self.eventually(lambda:self.opened()['status']=='closed')
        self.assertEqual(len(self.backend.started),2)
    def test_active_and_retained_bounds(self):
        for i in range(4):
            self.controller.open(f'{i+10:08x}-1111-4111-8111-111111111111')
        with self.assertRaises(RDCError):
            self.opened()
        self.controller.shutdown()
        self.controller=DesktopPreview(Path(self.tmp.name),lambda s,job_id=None:frame(s),backend=self.backend)
        for i in range(128):
            r=self.controller.open(f'{i+10:08x}-1111-4111-8111-111111111111')
            self.controller.close(r['preview_id'])
        with self.assertRaises(RDCError):
            self.opened()
    def test_capacity_reclaims_only_closed_confirmed_ended_sessions(self):
        for i in range(128):
            session = f'{i+10:08x}-1111-4111-8111-111111111111'
            result = self.controller.open(session)
            self.controller.close(result['preview_id'])
        survivor = session
        self.controller.active_sources = lambda: {survivor}
        self.assertEqual(self.opened()['status'], 'open')
        self.assertEqual(self.controller.open(survivor)['status'], 'closed')
        self.assertLess(len(self.controller.entries), 4)

    def test_unbound_disarms_expire_only_after_delivery_horizon(self):
        from unittest.mock import patch
        with patch('rdc.desktop_preview.time', wraps=time) as clock:
            clock.monotonic.return_value = 0
            for i in range(512):
                self.controller.disarm(f'{i+10:08x}-1111-4111-8111-111111111111')
            with self.assertRaises(RDCError):
                self.controller.disarm(OTHER)
            clock.monotonic.return_value = 48*3600+1
            self.assertEqual(self.controller.disarm(OTHER)['status'], 'closed')

    @unittest.skipUnless(native_preview_supported(), 'Native Swift preview helper requires macOS 14 or later')
    def test_native_inbox_accepts_only_complete_bounded_packets(self):
        from unittest.mock import patch
        import rdc.desktop_preview as module
        # Exercise the production Swift reader without creating an OS window.
        root = Path(self.tmp.name)
        native = root/'fixture'/'native'
        native.mkdir(parents=True)
        source = Path(module.__file__).with_name('native')/'DesktopPreview.swift'
        harness = source.read_text().split('@main\n')[0] + '''
@main
struct InboxTest {
    static func main() {
        let inbox = FrameInbox(fd: STDIN_FILENO,decode:{$0})
        inbox.start()
        for _ in 0..<500 {
            let value = inbox.take()
            if let raw = value.value { print("frame", raw.count, raw.first!, raw.last!); return }
            if value.ended { print("ended"); return }
            usleep(10000)
        }
        exit(3)
    }
}
'''
        (native/'DesktopPreview.swift').write_text(harness)
        with patch.object(module, '__file__', str(native.parent/'desktop_preview.py')):
            helper = module.NativeDesktopBackend(root).prepare()
        packets = [(struct.pack('!I', 262144), b'A' + b'B'*262142 + b'C', False, b'frame 262144 65 67'),
                   (struct.pack('!I', 16), b'partial', True, b'ended'),
                   (struct.pack('!I', 12*1024*1024+1), b'', True, b'ended'),
                   (b'\x00\x01', b'', True, b'ended')]
        for header, body, stop, expected in packets:
            writer, reader = socket.socketpair()
            with self.subTest(expected=expected, header=header), writer, reader:
                with subprocess.Popen([helper], stdin=reader, stdout=subprocess.PIPE) as child:
                    try:
                        reader.close()
                        writer.settimeout(5)
                        writer.sendall(header[:1])
                        writer.sendall(header[1:])
                        if body:
                            writer.sendall(body[:1])
                            writer.sendall(body[1:])
                        if stop:
                            writer.shutdown(socket.SHUT_WR)
                        output, _ = child.communicate(timeout=7)
                    finally:
                        # Even an early helper exit or failed send must close
                        # the fixture endpoint and reap only the owned child.
                        writer.close()
                        if child.poll() is None:
                            child.kill()
                            child.wait(timeout=5)
                    self.assertEqual(child.returncode, 0)
                    self.assertEqual(output.strip(), expected)

    def test_open_preview_never_leaves_a_named_frame(self):
        self.opened()
        fixture_bytes = frame()['data'].encode()
        files = [path for path in Path(self.tmp.name).rglob('*') if path.is_file()]
        retained = [path.name for path in files if fixture_bytes in path.read_bytes()]
        self.assertEqual(retained, [], 'A simultaneous crash would strand these pixels')

    def test_private_ipc_and_valid_cursor(self):
        a=self.opened();_,frames,status,_,_=self.backend.started[0]
        value=frames.latest()
        if sys.platform == 'darwin':
            self.assertEqual(frames.socket.family, socket.AF_UNIX)
        self.assertEqual(status.parent.stat().st_mode & 0o777,0o700)
        self.assertEqual(value['session_id'],SESSION)
        self.assertEqual(value['cursor'],{'x':50,'y':25})
        self.assertEqual(value['preview_id'],a['preview_id'])
    def test_baked_invalid_and_out_of_bounds_cursor_are_hidden(self):
        for changes in [{'cursor_in_image':True},{'cursor':{'x':float('nan'),'y':20,'visible':True}},{'cursor':{'x':100,'y':20,'visible':True}}]:
            self.controller.capture=lambda s,job_id=None:frame(s,**changes)
            a=self.opened(reopen=True)
            self.assertNotIn('cursor',self.backend.started[-1][1].latest())
            self.controller.close(a['preview_id'])
    def test_permission_error_clears_frame_and_retries_are_bounded(self):
        calls=[]
        def capture(s,job_id=None):
            calls.append(s)
            if len(calls)>1:raise RDCError('screen_permission_required','Grant via owner setup.')
            return frame(s)
        self.controller.capture=capture
        self.opened()
        frames=self.backend.started[0][1]
        self.eventually(lambda:frames.latest().get('status')=='permission_required')
        self.assertNotIn('data',frames.latest())
        time.sleep(2.1)
        self.assertLessEqual(len(calls),4)
    def test_shutdown_never_waits_for_slow_capture_or_late_result(self):
        blocked=threading.Event();release=threading.Event();calls=[]
        def capture(s,job_id=None):
            calls.append(s)
            if len(calls)>1:blocked.set();release.wait(10)
            return frame(s)
        self.controller.capture=capture
        a=self.opened();self.assertTrue(blocked.wait(2))
        start=time.monotonic();self.controller.shutdown()
        self.assertLess(time.monotonic()-start,.5)
        release.set()
        self.assertEqual(self.backend.started[0][0].stopped,1)
        self.assertEqual(self.controller.open(SESSION)['status'],'closed')
    def test_concurrent_open_has_only_one_launch(self):
        started=threading.Event();release=threading.Event();results=[]
        def capture(s,job_id=None):
            started.set();release.wait(3);return frame(s)
        self.controller.capture=capture
        one=threading.Thread(target=lambda:results.append(self.opened()))
        two=threading.Thread(target=lambda:results.append(self.opened()))
        one.start();self.assertTrue(started.wait(1));two.start();release.set()
        one.join(3);two.join(3)
        self.assertEqual(len(results),2)
        self.assertEqual(results[0]['preview_id'],results[1]['preview_id'])
        self.assertEqual(len(self.backend.started),1)

    def test_reopen_waits_for_closed_capture_to_settle(self):
        entered = threading.Event()
        release = threading.Event()
        workers, calls = [], []

        def capture(session, job_id=None):
            calls.append(session)
            if len(calls) == 2:
                workers.append(threading.current_thread())
                entered.set()
                if not release.wait(5):
                    raise RuntimeError('fixture capture release missing')
            return frame(session)

        self.controller.capture = capture
        first = self.opened()
        try:
            self.assertTrue(entered.wait(2))
            self.controller.close(first['preview_id'])
            self.assertIsNotNone(self.backend.started[0][0].poll())
            with self.assertRaises(RDCError) as rejected:
                self.opened(reopen=True)
            self.assertEqual(rejected.exception.code, 'desktop_preview_unknown')
            self.assertEqual(len(self.backend.started), 1)
        finally:
            release.set()
            for worker in workers:
                worker.join(2)
        self.assertTrue(all(not worker.is_alive() for worker in workers))
        replacement = self.opened(reopen=True)
        self.assertEqual(replacement['status'], 'open')
        self.assertNotEqual(replacement['preview_id'], first['preview_id'])

    def test_closed_captures_retain_capacity_until_settled(self):
        sessions = [f'{i+40:08x}-1111-4111-8111-111111111111' for i in range(4)]
        entered = {session: threading.Event() for session in sessions}
        release = threading.Event()
        counts, workers = {}, []
        lock = threading.Lock()

        def capture(session, job_id=None):
            with lock:
                counts[session] = counts.get(session, 0) + 1
                hold = session in entered and counts[session] == 2
                if hold:
                    workers.append(threading.current_thread())
            if hold:
                entered[session].set()
                if not release.wait(5):
                    raise RuntimeError('fixture capture release missing')
            return frame(session)

        self.controller.capture = capture
        results = [self.controller.open(session) for session in sessions]
        try:
            self.assertTrue(all(event.wait(2) for event in entered.values()))
            for result in results:
                self.controller.close(result['preview_id'])
            self.assertTrue(all(process.poll() is not None for process, *_ in self.backend.started))
            with self.assertRaises(RDCError) as rejected:
                self.opened()
            self.assertEqual(rejected.exception.code, 'desktop_preview_limit')
            self.assertEqual(len(self.backend.started), 4)
        finally:
            release.set()
            for worker in workers:
                worker.join(2)
        self.assertTrue(all(not worker.is_alive() for worker in workers))
        self.assertEqual(self.opened()['status'], 'open')
        self.assertEqual(len(self.backend.started), 5)

    def test_prune_retains_closed_capture_until_settled(self):
        entered = threading.Event()
        release = threading.Event()
        workers, calls = [], []

        def capture(session, job_id=None):
            calls.append(session)
            if len(calls) == 2:
                workers.append(threading.current_thread())
                entered.set()
                if not release.wait(5):
                    raise RuntimeError('fixture capture release missing')
            return frame(session)

        self.controller.capture = capture
        first = self.opened()
        try:
            self.assertTrue(entered.wait(2))
            self.controller.close(first['preview_id'])
            self.controller.active_sources = lambda: set()
            with self.controller.lock:
                self.controller._prune()
                self.assertIn(first['preview_id'], self.controller.entries)
                self.assertEqual(self.controller.bindings[(SESSION, None)], first['preview_id'])
        finally:
            release.set()
            for worker in workers:
                worker.join(2)
        self.assertTrue(all(not worker.is_alive() for worker in workers))
        with self.controller.lock:
            self.controller._prune()
            self.assertNotIn(first['preview_id'], self.controller.entries)
            self.assertNotIn((SESSION, None), self.controller.bindings)

    def test_reopen_waits_for_original_launch_to_settle(self):
        started = threading.Event()
        release = threading.Event()
        results, errors, calls = [], [], []
        original = self.backend.start

        def start(*args):
            calls.append(args[2])
            if len(calls) == 1:
                started.set()
                if not release.wait(5):
                    raise RuntimeError('fixture release missing')
            return original(*args)

        def open_original():
            try:
                results.append(self.opened())
            except Exception as exc:
                errors.append(exc)

        self.backend.start = start
        opener = threading.Thread(target=open_original)
        opener.start()
        try:
            self.assertTrue(started.wait(2))
            first_id = calls[0]
            self.controller.close(first_id)
            with self.assertRaises(RDCError) as rejected:
                self.opened(reopen=True)
            self.assertEqual(rejected.exception.code, 'desktop_preview_unknown')
            self.assertEqual(calls, [first_id])
        finally:
            release.set()
            opener.join(5)
        self.assertFalse(opener.is_alive())
        self.assertEqual(errors, [])
        self.assertEqual(results[0]['status'], 'closed')
        self.assertTrue(self.controller.entries[first_id]['settled'])
        self.assertIsNotNone(self.backend.started[0][0].poll())
        replacement = self.opened(reopen=True)
        self.assertNotEqual(replacement['preview_id'], first_id)
        self.assertEqual(len(calls), 2)

    def delayed_exit_backend(self):
        original = self.backend.start
        release = threading.Event()
        self.addCleanup(release.set)

        class DelayedProcess(Process):
            def terminate(self):
                self.stopped += 1
            def wait(self, timeout=None):
                # Deliberately hold the asynchronous exit acknowledgment.
                if not release.wait(5):
                    raise subprocess.TimeoutExpired('fixture', timeout)
                self.code = 0
                return self.code

        def start(*args):
            original(*args)
            _, frames, status, preview_id, session_id = self.backend.started[-1]
            process = DelayedProcess()
            self.backend.started[-1] = (process, frames, status, preview_id, session_id)
            return process

        self.backend.start = start
        return release

    def test_reopen_and_repeat_close_do_not_overlap_live_teardown(self):
        release = self.delayed_exit_backend()
        first = self.opened()
        process = self.backend.started[0][0]
        try:
            self.controller.close(first['preview_id'])
            self.controller.close(first['preview_id'])
            self.assertEqual(process.stopped, 1)
            self.assertIsNone(process.poll())
            with self.assertRaises(RDCError) as rejected:
                self.opened(reopen=True)
            self.assertEqual(rejected.exception.code, 'desktop_preview_unknown')
            self.assertEqual(len(self.backend.started), 1)
            other = self.controller.open(OTHER)
            self.assertEqual(other['status'], 'open')
            self.assertEqual(len(self.backend.started), 2)
        finally:
            release.set()
        self.eventually(lambda: process.poll() is not None)
        replacement = self.opened(reopen=True)
        self.assertNotEqual(replacement['preview_id'], first['preview_id'])
        self.assertEqual(len(self.backend.started), 3)
        self.assertEqual(self.controller.open(OTHER)['preview_id'], other['preview_id'])

    def test_closing_helpers_retain_capacity_until_confirmed_exit(self):
        release = self.delayed_exit_backend()
        try:
            results = [self.controller.open(f'{i+10:08x}-1111-4111-8111-111111111111') for i in range(4)]
            for result in results:
                self.controller.close(result['preview_id'])
            self.assertTrue(all(p.poll() is None for p, *_ in self.backend.started))
            with self.assertRaises(RDCError) as rejected:
                self.opened()
            self.assertEqual(rejected.exception.code, 'desktop_preview_limit')
            self.assertEqual(len(self.backend.started), 4)
        finally:
            release.set()
        self.eventually(lambda: all(p.poll() is not None for p, *_ in self.backend.started))
        self.assertEqual(self.opened()['status'], 'open')
        self.assertEqual(len(self.backend.started), 5)

    def test_unresolved_launches_retain_bounded_capacity(self):
        calls = []
        def fail(*args):
            calls.append(args[2])
            raise RuntimeError('launch outcome unknown')
        self.backend.start = fail
        for i in range(4):
            with self.assertRaises(RDCError):
                self.controller.open(f'{i+10:08x}-1111-4111-8111-111111111111')
        self.assertEqual(len(calls), 4)
        with self.assertRaises(RDCError) as rejected:
            self.opened()
        self.assertEqual(rejected.exception.code, 'desktop_preview_limit')
        self.assertEqual(len(calls), 4)

    def test_unknown_launch_is_latched_until_explicit_reopen(self):
        def fail(*args):raise RuntimeError('unknown launch')
        self.backend.start=fail
        with self.assertRaises(RDCError):self.opened()
        self.assertEqual(self.opened()['status'],'closed')
    def test_missing_session_during_poll_closes_and_invalid_binding_never_captures(self):
        count=[]
        def capture(s,job_id=None):
            count.append(s)
            if len(count)>1:raise RDCError('session_not_found','gone')
            return frame(s)
        self.controller.capture=capture
        with self.assertRaises(RDCError):self.controller.open('desktop')
        self.assertEqual(count,[])
        self.opened()
        self.eventually(lambda:self.backend.started[0][0].poll() is not None)

    def test_truncated_jpeg_is_rejected_before_launch(self):
        out=io.BytesIO()
        Image.new('RGB',(100,50),'red').save(out,format='JPEG')
        malformed=base64.b64encode(out.getvalue()[:-30]).decode()
        self.controller.capture=lambda s,job_id=None:frame(s,mime_type='image/jpeg',data=malformed)
        with self.assertRaises(RDCError):
            self.opened()
        self.assertEqual(len(self.backend.started),0)

    def test_permission_retry_exhaustion_still_observes_viewer_exit(self):
        calls=[]
        def capture(s,job_id=None):
            calls.append(s)
            if len(calls)>1:raise RDCError('screen_permission_required','blocked')
            return frame(s)
        self.controller.capture=capture
        self.opened()
        self.eventually(lambda:len(calls)==4,timeout=3)
        self.backend.started[0][0].code=0
        time.sleep(.7)
        self.controller.capture=lambda s,job_id=None:frame(s)
        for i in range(4):
            self.controller.open(f'{i+10:08x}-1111-4111-8111-111111111111')

    def test_scaled_image_preserves_pixels_and_css_cursor_coordinates(self):
        self.controller.capture=lambda s,job_id=None:frame(s,width=50,height=25,
            viewport={'width':50,'height':25},cursor={'x':25,'y':12,'visible':True})
        self.opened()
        value=self.backend.started[-1][1].latest()
        self.assertEqual((value['width'],value['height']),(100,50))
        self.assertEqual(value['viewport'],{'width':50,'height':25})
        self.assertEqual(value['cursor'],{'x':25,'y':12})

    def test_monotonic_compile_delay_recaptures(self):
        from unittest.mock import patch
        now=[10.]
        original=self.backend.start
        def slow_start(*args):
            now[0]+=5
            return original(*args)
        self.backend.start=slow_start
        with patch('rdc.desktop_preview._frame_clock',side_effect=lambda:now[0]), patch('rdc.desktop_preview.time',wraps=time) as clock:
            clock.time.return_value=100.
            self.opened()
            value=self.backend.started[0][1].latest()
            self.assertEqual(value['capture_monotonic'],15.)

    def test_initial_stall_retries_once_and_cleans_up_if_still_stale(self):
        from unittest.mock import patch
        now=[10.]
        calls=[]
        def slow(session,job_id=None):
            calls.append(session)
            now[0]+=3
            return frame(session)
        self.controller.capture=slow
        with patch('rdc.desktop_preview._frame_clock',side_effect=lambda:now[0]), patch('rdc.desktop_preview.time',wraps=time) as clock:
            with self.assertRaises(RDCError):
                self.opened()
        self.assertEqual(calls,[SESSION,SESSION])
        self.assertTrue(self.backend.started[0][0].stopped)
        self.assertEqual(next(iter(self.controller.entries.values()))['status'],'closed')

    def test_initial_stall_recovers_on_fresh_second_capture(self):
        from unittest.mock import patch
        now=[10.]
        calls=[]
        def capture(session,job_id=None):
            calls.append(session)
            if len(calls)==1:
                now[0]+=3
            return frame(session)
        self.controller.capture=capture
        with patch('rdc.desktop_preview._frame_clock',side_effect=lambda:now[0]), patch('rdc.desktop_preview.time',wraps=time) as clock:
            self.opened()
        self.assertEqual(calls,[SESSION,SESSION])
        self.assertEqual(self.backend.started[0][1].latest()['capture_monotonic'],13.)

    def test_capture_age_starts_before_screenshot_and_validation(self):
        from unittest.mock import patch
        entry=dict(id=OTHER,session_id=SESSION,job_id=None)
        wall=[100.]
        def capture(session,job_id=None):
            wall[0]+=1.25
            return frame(session)
        self.controller.capture=capture
        with patch('rdc.desktop_preview.time',wraps=time) as clock:
            clock.time.side_effect=lambda:wall[0]
            value=self.controller._capture(entry)
        self.assertEqual(value['updated_at'],100.)

    def test_stalled_capture_drops_pixels_then_recovers_same_source(self):
        from unittest.mock import patch
        entry=dict(id=OTHER,session_id=SESSION,job_id=None)
        elapsed=[20.]
        def capture(session,job_id=None):
            elapsed[0]+=3
            return frame(session)
        self.controller.capture=capture
        with patch('rdc.desktop_preview._frame_clock',side_effect=lambda:elapsed[0]), patch('rdc.desktop_preview.time',wraps=time) as clock:
            clock.time.return_value=100.
            value=self.controller._capture(entry)
            self.assertEqual(value['status'],'waiting')
            self.assertNotIn('data',value)
            self.assertNotIn('cursor',value)
            self.controller.capture=lambda s,job_id=None:frame(s)
            self.assertEqual(self.controller._capture(entry)['status'],'frame')

    @unittest.skipUnless(native_preview_supported(), 'Native Swift preview helper requires macOS 14 or later')
    def test_native_freshness_and_drag_tracking(self):
        from unittest.mock import patch
        import rdc.desktop_preview as module
        root=Path(self.tmp.name)
        native=root/'fixture'/'native'
        native.mkdir(parents=True)
        source=Path(module.__file__).with_name('native')/'DesktopPreview.swift'
        harness=Path(__file__).with_name('fixtures')/'desktop_preview_freshness.swift'
        (native/'DesktopPreview.swift').write_text(source.read_text().split('@main\n')[0]+harness.read_text())
        with patch.object(module,'__file__',str(native.parent/'desktop_preview.py')):
            helper=module.NativeDesktopBackend(root).prepare()
        data=dict(frame(),preview_id=OTHER,status='frame',updated_at=100.)
        before=module._frame_clock()
        output=subprocess.run([helper],input=json.dumps(data),text=True,capture_output=True,timeout=20)
        after=module._frame_clock()
        self.assertEqual(output.returncode,0,output.stderr[-1200:])
        self.assertIn('freshness verified',output.stdout)
        swift_clock=float(output.stdout.split()[-1])
        self.assertLessEqual(before,swift_clock)
        self.assertLessEqual(swift_clock,after)

    @unittest.skipUnless(native_preview_supported(), 'Native Swift preview helper requires macOS 14 or later')
    def test_native_event_notifications_work_without_polling(self):
        from unittest.mock import patch
        import rdc.desktop_preview as module
        root = Path(self.tmp.name)
        native = root / 'fixture' / 'native'
        native.mkdir(parents=True)
        source = Path(module.__file__).with_name('native') / 'DesktopPreview.swift'
        harness = Path(__file__).with_name('fixtures') / 'desktop_preview_event_delivery.swift'
        (native / 'DesktopPreview.swift').write_text(
            source.read_text().split('@main\n')[0] + harness.read_text())
        with patch.object(module, '__file__', str(native.parent / 'desktop_preview.py')):
            try:
                helper = module.NativeDesktopBackend(root).prepare()
            except RDCError as exc:
                self.fail(f'Native event-notification fixture did not compile: {exc}')
        output = subprocess.run([helper, '--correctness-only'], text=True,
                                capture_output=True, timeout=20)
        self.assertEqual(output.returncode, 0, output.stderr[-1200:])
        result = json.loads(output.stdout)
        self.assertEqual(result['checks'], {
            'event_tracking_without_polling': True,
            'duplicate_start': True,
            'eof_notification': True,
            'bounded_latest_burst': True,
            'post_drain_progress': True,
        })
        self.assertEqual(result['rows'], [], 'The regression must not run timing trials.')

    def test_slow_helper_start_refreshes_initial_pixels_before_acknowledgment(self):
        from unittest.mock import patch
        now = [time.time()]
        calls = []
        self.controller.capture = lambda session, job_id=None: (calls.append(session) or frame(session))
        original = self.backend.start
        def start(*args):
            now[0] += 5  # Compilation can age a correctly validated first capture.
            return original(*args)
        self.backend.start = start
        with patch('rdc.desktop_preview.time', wraps=time) as clock:
            clock.time.side_effect = lambda: now[0]
            self.opened()
        self.assertEqual(self.backend.started[0][1].latest()['updated_at'], now[0])
        self.assertEqual(calls, [SESSION, SESSION])

    def test_shutdown_interrupts_a_blocked_frame_write(self):
        self.opened()
        entry = next(iter(self.controller.entries.values()))
        entry['writer'].setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
        started = threading.Event()
        errors = []
        def publish():
            started.set()
            try:
                self.controller._publish(entry, {'data':'X' * (2 * 1024 * 1024)})
            except OSError as exc:
                errors.append(exc)
        thread = threading.Thread(target=publish)
        thread.start()
        self.assertTrue(started.wait(1))
        # The test reader is deliberately idle, so the packet cannot fully fit.
        time.sleep(.05)
        self.assertTrue(thread.is_alive())
        self.controller.shutdown()
        thread.join(.7)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_unacknowledged_launch_never_reports_open(self):
        def start(reader,status_path,preview_id,session_id):
            p=Process()
            self.backend.started.append((p,ReceivedFrames(reader),Path(status_path),preview_id,session_id))
            return p
        self.backend.start=start
        with self.assertRaises(RDCError):
            self.opened()
        self.assertEqual(self.backend.started[-1][0].stopped,1)
        self.assertEqual(self.opened()['status'],'closed')

    def test_polling_ipc_failure_closes_owned_viewer(self):
        from unittest.mock import patch
        self.opened()
        with patch('rdc.desktop_preview._send_frame',side_effect=OSError('socket closed')):
            self.eventually(lambda:self.backend.started[0][0].poll() is not None)
        self.assertEqual(self.opened()['status'],'closed')

    def test_task_callback_closes_after_capture_retries_exhausted(self):
        calls=[];complete=threading.Event()
        self.controller.task=lambda job_id:{'job_id':job_id,'complete':complete.is_set()}
        def capture(s,job_id=None):
            calls.append(s)
            if len(calls)>1:raise RDCError('screen_permission_required','blocked')
            return frame(s,task={'job_id':job_id,'complete':False})
        self.controller.capture=capture
        self.opened(job_id=JOB)
        self.eventually(lambda:len(calls)==4,timeout=3)
        complete.set()
        self.eventually(lambda:self.backend.started[0][0].poll() is not None)
        self.assertEqual(len(calls),4)

if __name__=='__main__':
    unittest.main()
