"""One-slot, owner-local preview feed. Never authorizes or performs input."""
from __future__ import annotations

import math
import threading
from time import monotonic
from .errors import RDCError

MAX_AGE_MS = 300
MAX_DATA = 12 * 1024 * 1024


def waiting():
    return RDCError('mobile_preview_busy', 'Waiting for the next verified mobile frame.')


def _number(value, minimum, maximum):
    if type(value) not in (int, float):
        return False
    try:
        return math.isfinite(value) and minimum <= value <= maximum
    except (OverflowError, TypeError):
        return False


class _IdleDelivery:
    """Private request-local receipt, never included in a frame or tool result."""
    def __init__(self, feed, session_id, generation):
        self.feed = feed
        self.session_id = session_id
        self.generation = generation
        self.started = False
        self.retired = False


class LocalPreviewFeed:
    """Share a freshly verified frame without waiting for the execution lock.

    Internal only: the owner-local control loop owns the token and publishes
    only frames admitted by the existing Mobile privacy and geometry checks.
    No input ticket, handle, app identifier, cursor or hierarchy is exported.
    A missing, expired or revoked frame is never replaced by an older image.
    """
    def __init__(self):
        self._lock = threading.Lock()
        self._token = None
        self._session = None
        self._frame = None
        self._captured = None
        self._sequence = 0
        self._quarantined = False
        self._generation = 0

    def generation(self):
        """Private epoch, never part of a serialized preview."""
        with self._lock:
            return self._generation

    def idle_delivery(self, session_id):
        with self._lock:
            return _IdleDelivery(self, session_id, self._generation)

    def claim_idle_delivery(self, session_id, delivery):
        with self._lock:
            if (type(delivery) is not _IdleDelivery or delivery.feed is not self
                    or delivery.session_id != session_id or delivery.started
                    or delivery.generation != self._generation or self._token is not None):
                raise waiting()
            delivery.started = True

    def validate_delivery(self, session_id, generation, present):
        """Commit a copied preview at this lock-protected freshness boundary.

        A later revoke cannot recall a delivery already committed here.
        Conservative refusal on any intervening mutation prevents stale
        copies, including across same-session ownership replacement.
        """
        with self._lock:
            if type(generation) is _IdleDelivery:
                if (generation.feed is not self or generation.session_id != session_id
                        or (not present and (not generation.started or self._token is not None))):
                    raise waiting()
                generation = generation.generation
            if generation != self._generation:
                raise waiting()
            if present:
                if (self._token is None or self._session != session_id or
                        self._quarantined or self._frame is None or
                        self._captured is None):
                    raise waiting()
                if not self._fresh_locked():
                    self._discard_frame_locked()
                    raise waiting()

    def _discard_frame_locked(self):
        if self._frame is not None or self._captured is not None:
            self._generation += 1
        self._frame = None
        self._captured = None

    def _fresh_locked(self):
        # Clock failure invalidates this frame, even if a later read recovers.
        try:
            return 0 <= (monotonic()-self._captured)*1000 <= MAX_AGE_MS
        except BaseException:
            self._discard_frame_locked()
            raise

    def begin(self, session_id):
        with self._lock:
            if self._token is not None:
                raise RuntimeError('Local preview feed already owned')
            self._generation += 1
            self._token = object()
            self._session = session_id
            self._frame = None
            self._captured = None
            self._sequence = 0
            self._quarantined = False
            return self._token

    def publish(self, token, result, captured_monotonic):
        with self._lock:
            if token is not self._token or self._token is None or self._quarantined:
                return False
            self._generation += 1
            self._frame = None
            self._captured = None
            now = monotonic()
            if (type(result) is not dict
                    or result.get('session_id') != self._session
                    or result.get('observation_source') != 'verified_frame'
                    or result.get('privacy_sensitive') is not False
                    or result.get('visual_gesture_available') is not True
                    or result.get('mime_type') != 'image/jpeg'
                    or result.get('capture_time_source') != 'host_receive'
                    or not _number(captured_monotonic, now-MAX_AGE_MS/1000, now)
                    or not _number(result.get('captured_at_ms'), 1, 10**16)):
                return False
            w, h = result.get('source_width'), result.get('source_height')
            iw, ih = result.get('input_width'), result.get('input_height')
            data = result.get('data')
            if (type(w) is not int or type(h) is not int
                    or not 1 <= w <= 1600 or not 1 <= h <= 1600
                    or not _number(iw, 1, 16384) or not _number(ih, 1, 16384)
                    or not isinstance(data, str) or not 4 <= len(data) <= MAX_DATA):
                return False
            self._sequence += 1
            self._frame = {
                'session_id': self._session, 'backend': 'appium', 'kind': 'mobile',
                'mime_type': 'image/jpeg', 'data': data,
                'width': iw, 'height': ih, 'source_width': w, 'source_height': h,
                'input_width': iw, 'input_height': ih,
                'captured_at_ms': result['captured_at_ms'],
                'capture_time_source': 'host_receive',
                'preview_only': True, 'preview_frame_source': 'local_control_verified',
                'preview_sequence': self._sequence,
                'observation_id': None, 'visual_gesture_available': False,
                'privacy_sensitive': False,
            }
            self._captured = captured_monotonic
            return True

    def read(self, session_id):
        with self._lock:
            if self._token is None or self._session != session_id:
                return None
            if (self._quarantined or self._frame is None or self._captured is None or
                    not self._fresh_locked()):
                self._discard_frame_locked()
                raise waiting()
            return dict(self._frame)

    def revoke(self, session_id, *, delivery=None):
        with self._lock:
            # The delivery epoch also protects guarded idle captures, which
            # have no feed token. Invalidate all outstanding copies at this
            # commit boundary, even when no local feed is owned. A foreign
            # session's revoke conservatively refuses an in-flight copy but
            # does not discard the still-valid owned frame.
            # Only the exact successful capture may advance its own receipt
            # over retirement of obsolete controls. Never absorb another
            # mutation, even one occurring immediately before this revoke.
            own_retirement = (type(delivery) is _IdleDelivery
                and delivery.feed is self and delivery.session_id == session_id
                and delivery.started and not delivery.retired
                and delivery.generation == self._generation and self._token is None)
            self._generation += 1
            if own_retirement:
                delivery.generation = self._generation
                delivery.retired = True
            if self._session == session_id:
                self._frame = None
                self._captured = None

    def quarantine(self, token):
        """Fence an owned slot before teardown; never release ownership here."""
        with self._lock:
            if token is not None and token is self._token:
                self._generation += 1
                self._quarantined = True
                self._frame = None
                self._captured = None

    def end(self, token):
        with self._lock:
            if token is not None and token is self._token:
                self._generation += 1
                self._frame = None
                self._captured = None
                self._session = None
                self._token = None
                self._quarantined = False
