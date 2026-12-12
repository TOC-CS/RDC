"""Bounded owner-opt-in warm helpers for the existing detached job worker.

One inherited private socket per helper. No listener, command parser, extra
gateway or persistent service. Only a durable job ID and existing job-owned
file descriptors cross the handoff. A lost handoff is never redispatched.
"""
from dataclasses import dataclass
import os
import socket
import subprocess
import sys
import threading
import time

from .errors import RDCError
from .warm_protocol import await_ready, send_assignment

# Measured macOS preparation-age threshold and bounded refill budget.
REFILL_MIN_AGE_NS = 60_000_000
REFILL_WAIT_NS = 90_000_000
# Parent age starts before launch, earlier than the child's 120s idle timer.
# Retain margin for dispatch and scheduling; never offer an expiring helper.
BORROW_MAX_AGE_NS = 110_000_000_000


@dataclass
class PreparedWorker:
    channel: socket.socket
    process: subprocess.Popen
    borrow_deadline_ns: int | None = None

    def discard_unused(self):
        # No assignment has ever been sent to this helper. EOF is sufficient.
        self.channel.close()

    def assign(self, job_id, log_fd, notice_fd):
        try:
            self.channel.settimeout(2.0)
            send_assignment(self.channel, job_id, log_fd, notice_fd)
            return self.process
        except Exception:
            # Conservatively uncertain even if validation failed before send.
            # The original durable row remains recoverable; no cold fallback.
            raise RDCError('launch_uncertain',
                           'The warm-worker handoff could not be confirmed. Recover the original job_id; do not launch again.',
                           {'job_id':job_id}) from None
        finally:
            try:
                self.channel.close()
            except OSError:
                # The handoff may already be committed. A local close error
                # cannot reclassify it as a proven launch failure.
                raise RDCError('launch_uncertain',
                               'The warm-worker handoff could not be confirmed. Recover the original job_id; do not launch again.',
                               {'job_id':job_id}) from None


class WarmWorkerPool:
    """At most capacity ready/preparing helpers; assigned workers detach."""

    def __init__(self, state_dir, package_root, capacity, environment):
        if sys.platform != 'darwin' or type(capacity) is not int or not 1 <= capacity <= 2:
            raise ValueError('Unsupported warm worker configuration')
        self.state_dir = str(state_dir)
        self.package_root = str(package_root)
        self.capacity = capacity
        self._lock = threading.RLock()
        self._available = threading.Condition(self._lock)
        self._environment = dict(environment)
        self._generation = 0
        self._ready = []
        self._retiring = []  # unassigned closed slots still consuming resources
        self._preparing = {}  # thread -> (launch environment generation, monotonic start ns)
        self._closed = False
        self.warm_dispatches = 0
        self.cold_fallbacks = 0
        self.prepare_failures = 0
        self.uncertain_dispatches = 0
        self.refill_waits = 0
        self.refill_wait_hits = 0
        with self._lock:
            self._fill()

    def _retire(self, slot):
        # This slot has never received a job. Track it until actual process
        # exit, so changing generations cannot exceed the idle helper cap.
        try:
            slot.discard_unused()
        except OSError:
            self.prepare_failures += 1
        if slot.process.poll() is None:
            self._retiring.append(slot)

    def _prune(self):
        self._retiring = [slot for slot in self._retiring if slot.process.poll() is None]
        now = time.perf_counter_ns()
        alive = []
        for slot in self._ready:
            if (slot.process.poll() is None and
                    (slot.borrow_deadline_ns is None or now < slot.borrow_deadline_ns)):
                alive.append(slot)
            else:
                self._retire(slot)
        self._ready = alive

    def _fill(self):
        # Called under lock. No unbounded retry loop on preparation failure.
        if self._closed:
            return
        while len(self._ready) + len(self._preparing) + len(self._retiring) < self.capacity:
            thread = threading.Thread(target=self._prepare,
                                      args=(self._generation, dict(self._environment)),
                                      daemon=True)
            self._preparing[thread] = (self._generation, time.perf_counter_ns())
            try:
                thread.start()
            except RuntimeError:
                self._preparing.pop(thread, None)
                self._available.notify_all()
                self.prepare_failures += 1
                break

    def _prepare(self, generation, environment):
        parent = child = process = None
        retained = False
        failed = False
        try:
            with self._lock:
                if self._closed or generation != self._generation:
                    return
            parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
            process = subprocess.Popen(
                [sys.executable, '-m', 'rdc.warm_worker', self.state_dir, str(child.fileno())],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, cwd=self.package_root, env=environment,
                pass_fds=(child.fileno(),), close_fds=True, start_new_session=True)
            child.close()
            child = None
            await_ready(parent, timeout_seconds=5)
            if process.poll() is not None:
                raise OSError('Warm helper exited during preparation')
            # Reap this exact child, whether idle or assigned. Do not bind an
            # admitted job's lifetime to the parent's pool or its connection.
            threading.Thread(target=process.wait, daemon=True).start()
            with self._lock:
                if not self._closed and generation == self._generation:
                    # Publish readiness and release the preparation slot atomically.
                    _, prepared_at = self._preparing.pop(threading.current_thread())
                    self._ready.append(PreparedWorker(parent, process, prepared_at + BORROW_MAX_AGE_NS))
                    retained = True
                    self._available.notify_all()
        except Exception:
            failed = True
        finally:
            if child is not None:
                child.close()
            if not retained:
                if parent is not None:
                    parent.close()
                if process is not None:
                    # This helper was never offered to an admitted job.
                    try:
                        process.wait(timeout=1)
                    except subprocess.TimeoutExpired:
                        try:
                            process.terminate()
                            process.wait(timeout=2)
                        except (OSError, subprocess.TimeoutExpired):
                            # Still only our unassigned child.
                            try:
                                process.kill()
                                process.wait(timeout=2)
                            except (OSError, subprocess.TimeoutExpired):
                                pass
            with self._lock:
                self._preparing.pop(threading.current_thread(), None)
                if failed:
                    self.prepare_failures += 1
                self._available.notify_all()

    def take(self, environment):
        """Called only after the existing durable job admission has committed."""
        with self._lock:
            if self._closed:
                self.cold_fallbacks += 1
                return None
            if environment != self._environment:
                # Preserve exact launch environment semantics. Old helpers may
                # not serve a job with a changed process environment.
                self._generation += 1
                self._environment = dict(environment)
                for slot in self._ready:
                    self._retire(slot)
                self._ready.clear()
                self._available.notify_all()
            self._prune()
            generation = self._generation
            started = time.perf_counter_ns()
            waited = not self._ready and any(
                gen == generation and started - since >= REFILL_MIN_AGE_NS
                for gen,since in self._preparing.values()
            )
            if waited:
                self.refill_waits += 1
                deadline = started + REFILL_WAIT_NS
                # No command or descriptor has been handed off yet. Let a
                # near-ready helper finish rather than launch another cold
                # interpreter. The condition releases the pool lock.
                while (not self._closed and generation == self._generation
                       and not self._ready
                       and any(gen == generation for gen,_ in self._preparing.values())):
                    remaining = (deadline-time.perf_counter_ns())/1e9
                    if remaining <= 0:
                        break
                    self._available.wait(remaining)
                    self._prune()
            # A concurrent close or environment change invalidates this
            # borrow, even if a new-generation helper has become ready.
            if self._closed or generation != self._generation:
                self.cold_fallbacks += 1
                return None
            slot = self._ready.pop(0) if self._ready else None
            if waited and slot is not None:
                self.refill_wait_hits += 1
            if slot is None:
                self.cold_fallbacks += 1
            else:
                self.warm_dispatches += 1
            self._fill()
            return slot

    def note_uncertain(self):
        with self._lock:
            self.uncertain_dispatches += 1

    def snapshot(self):
        with self._lock:
            self._prune()
            return {'ready_workers':len(self._ready),
                    'preparing_workers':len(self._preparing),
                    'retiring_workers':len(self._retiring),
                    'warm_dispatches':self.warm_dispatches,
                    'cold_fallbacks':self.cold_fallbacks,
                    'prepare_failures':self.prepare_failures,
                    'uncertain_dispatches':self.uncertain_dispatches,
                    'refill_waits':self.refill_waits,
                    'refill_wait_hits':self.refill_wait_hits,
                    'closed':self._closed}

    def close(self):
        # Only idle/preparing helpers are ours to close. Assigned supervisors
        # retain the original durable job behavior and are not stopped here.
        with self._lock:
            self._closed = True
            self._available.notify_all()
            slots = self._ready
            self._ready = []
            threads = list(self._preparing)
            for slot in slots:
                try:
                    slot.discard_unused()
                except OSError:
                    pass
            slots += self._retiring
            self._retiring = []
        deadline = time.monotonic() + 8
        for thread in threads:
            thread.join(timeout=max(0,deadline-time.monotonic()))
        for slot in slots:
            try:
                slot.process.wait(timeout=max(0,deadline-time.monotonic()))
            except subprocess.TimeoutExpired:
                try:
                    slot.process.terminate()
                    slot.process.wait(timeout=2)
                except (OSError,subprocess.TimeoutExpired):
                    try:
                        slot.process.kill()
                        slot.process.wait(timeout=2)
                    except (OSError,subprocess.TimeoutExpired):
                        pass
