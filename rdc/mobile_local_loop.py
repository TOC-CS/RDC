"""Owner-local, single-flight mobile control loop.

This is an in-process interface for trusted local controller code, not an MCP
tool, remote script runner, or a replacement for native application guards.
The existing Mobile adapter validates every observation and input. A missed
deadline stops the loop; an in-flight native operation is never interrupted
or retried merely because it is slow.
"""
from __future__ import annotations

from contextvars import ContextVar
from dataclasses import dataclass, field
import math
import json
from threading import Lock
from time import perf_counter_ns

from .errors import RDCError

MAX_CYCLE_MS = 300.0
NS_PER_MS = 1_000_000
MAX_CYCLE_NS = 300 * NS_PER_MS
MAX_ACTIONS = 32
MAX_FRAME_DATA = 12 * 1024 * 1024

# Owner-local wrapper invocation identity is independent of the mutable
# session dictionary. Keep it scoped to the exact synchronous call.
_local_invocation = ContextVar('rdc_local_invocation', default=None)


class LocalReportSlot:
    """One caller-owned, in-memory terminal report, never a control capability.

    Only the bounded internally generated report is serialized. No callback,
    disk/network I/O, pixels, coordinates or durable/crash guarantee.
    """
    __slots__ = ('_lock', '_claimed', '_encoded')

    def __init__(self):
        self._lock = Lock()
        self._claimed = False
        self._encoded = None

    def _claim(self):
        with self._lock:
            if self._claimed:
                raise RDCError('mobile_cleanup_required', 'Local report slot is already used.')
            self._claimed = True

    def _store(self, report):
        _validate_local_report(report)
        encoded = json.dumps(report, allow_nan=False, separators=(',', ':')).encode('utf-8')
        if len(encoded) > 65536:
            raise ValueError('Local report exceeds bounded evidence size.')
        with self._lock:
            if not self._claimed or self._encoded is not None:
                raise RuntimeError('Local report slot is not writable.')
            self._encoded = encoded

    def _committed(self):
        with self._lock:
            return self._encoded is not None

    def read(self):
        with self._lock:
            encoded = self._encoded
        return None if encoded is None else json.loads(encoded)


@dataclass(eq=False)
class _DispatchAdmission:
    """One local action's latest permissible dispatch, on the same clock."""
    latest_dispatch_ns: int
    observation_id: str
    run_token: object
    session_token: object = field(repr=False)
    demand_token: object = field(repr=False)
    _state: str = field(default='fresh',init=False,repr=False)

    @property
    def expired_before_dispatch(self):
        return self._state == 'expired'

    @property
    def protocol_ack(self):
        return self._state == 'acknowledged'

    @property
    def outcome(self):
        return ('proven_not_submitted' if self.expired_before_dispatch else
                'protocol_ack' if self.protocol_ack else 'unknown')

    def enter(self, run_token, session_token, demand_token, observation_id):
        # Identity and single-use checks must precede the deadline check.
        # A foreign or previously consumed permit cannot supply evidence.
        if (self._state != 'fresh' or self.run_token is not run_token
                or self.session_token is not session_token
                or self.demand_token is not demand_token
                or self.observation_id != observation_id):
            raise RDCError('mobile_cleanup_required',
                           'Local diagnostic permit identity or state is invalid.')
        if perf_counter_ns() > self.latest_dispatch_ns:
            self._state = 'expired'
            raise RDCError('local_dispatch_deadline',
                           'Local gesture expired before native submission.')
        self._state = 'entered'

    def remaining_transport_ns(self, run_token, session_token, demand_token, observation_id):
        # Non-consuming preflight: exactly the same identity and clock as the
        # invocation gate. An expired, still-entered permit proves no submit.
        if (self._state != 'entered' or self.run_token is not run_token
                or self.session_token is not session_token
                or self.demand_token is not demand_token
                or self.observation_id != observation_id):
            raise RDCError('mobile_cleanup_required',
                           'Local transport permit identity or state is invalid.')
        remaining = self.latest_dispatch_ns - perf_counter_ns()
        if remaining < 0:
            self._state = 'expired'
            raise RDCError('local_dispatch_deadline',
                           'Local gesture expired before transport invocation.')
        return remaining

    def enter_transport(self, run_token, session_token, demand_token, observation_id):
        # Last host-side request invocation gate, not a kernel first-byte
        # timestamp. Mark possible submission before invoking the transport.
        self.remaining_transport_ns(run_token, session_token, demand_token, observation_id)
        self._state = 'transport_entered'

    def acknowledge(self):
        if self._state != 'transport_entered':
            raise RDCError('mobile_cleanup_required',
                           'Local diagnostic permit was not entered exactly once.')
        self._state = 'acknowledged'


@dataclass(frozen=True)
class VerifiedFrame:
    observation_id: str
    jpeg_base64: str
    width: int
    height: int
    input_width: float
    input_height: float


@dataclass(frozen=True)
class Contact:
    start_x: int
    start_y: int
    end_x: int
    end_y: int


@dataclass(frozen=True)
class Gesture:
    contacts: tuple[Contact, ...]
    move_ms: int = 50
    hold_ms: int = 0


def _ms(start, end):
    # Only report conversion uses floating point, after exact subtraction.
    return (end - start) / NS_PER_MS


def _number(value, low, high):
    if type(value) not in (int, float):
        return False
    try:
        return math.isfinite(value) and low <= value <= high
    except (OverflowError, TypeError):
        return False


# Presence observations describe the internally retained receipt, not a
# physical action or a cryptographic integrity proof. A trusted consumer must
# authenticate the original receipt before relying on this redundancy.
_PHASE_FIELDS = ('dispatch_wall_ms', 'closed_loop_ms', 'driver_ack_ms',
                 'driver_action_to_frame_ms', 'feedback_to_dispatch_ms')
_PHASE_FLAGS = ('wrapper_call_entered', 'acknowledged', 'feedback_verified',
                'expired_before_dispatch')
_PHASE_SITES = ('initial', 'decision_start', 'callback', 'decision_return',
                'decision_validate', 'dispatch_start', 'admission',
                'wrapper', 'wrapper_return', 'driver_validate',
                'frame_validate', 'frame_ready', 'publication')


def _phase_observations(report):
    rows = {row['sequence']: row for row in report['samples']}
    masks = []
    for attempt in report['decision_attempts']:
        row = rows.get(attempt['sequence'], {})
        mask = int('decision_ms' in attempt) | (int(bool(row)) << 1)
        for bit, field in enumerate(_PHASE_FIELDS, 2):
            mask |= int(field in row) << bit
        for bit, field in enumerate(_PHASE_FLAGS, 7):
            mask |= int(row.get(field) is True) << bit
        mask |= int(row.get('native_action_state') == 'protocol_ack') << 11
        mask |= int(row.get('native_action_state') == 'proven_not_submitted') << 12
        masks.append(mask)
    return masks


def _phase_causality(report):
    """Check structural boundaries, not the exact exception instruction.

    An asynchronous interruption may happen between an append/assignment
    and the next phase label, including loop-index advancement immediately
    after a completed publication. Do not invent missing clock observations.
    """
    if report['terminal_failure'] != 'body':
        return True
    sequence, site = report['body_phase']
    attempts, rows, pubs = (report[k] for k in
                            ('decision_attempts', 'samples', 'publication_phases'))
    a, r, p = len(attempts), len(rows), len(pubs)
    if site == 'initial':
        if sequence == 0:
            return a == r == 0 and p <= 1
        # The for-loop can advance its index before assigning decision_start.
        # Keep the actual observed label, with proof of the completed gate.
        return (sequence == 1 and a == r == 0 and p == 1
                and pubs[0]['outcome'] == 'accepted'
                and 'gate_cycle_ns' in pubs[0]
                and pubs[0]['gate_cycle_ns'] <= MAX_CYCLE_NS)
    # Every subsequent cycle phase requires the previous accepted publication
    # and its completed, timely gate. The current publication may be partial.
    if not 1 <= sequence <= p:
        return False
    prior_gate = pubs[sequence - 1]
    if (prior_gate['outcome'] != 'accepted'
            or 'gate_cycle_ns' not in prior_gate
            or prior_gate['gate_cycle_ns'] > MAX_CYCLE_NS):
        return False
    current_attempt = attempts[-1] if a == sequence else {}
    current_row = rows[-1] if r == sequence else {}
    has_decision = 'decision_ms' in current_attempt
    has_driver = ('driver_ack_ms' in current_row
                  and 'driver_action_to_frame_ms' in current_row)
    # Adjacent assignments can be interrupted, but cannot observe markers
    # from a later phase, or omit markers already committed in an earlier one.
    if site in ('decision_start', 'callback') and has_decision:
        return False
    if site in ('decision_validate', 'dispatch_start', 'admission',
                'wrapper', 'wrapper_return', 'driver_validate',
                'frame_validate', 'frame_ready') and not has_decision:
        return False
    # Wrapper entry, return and validated driver timing are different
    # observations. An exception during wrapper setup can retain an elapsed
    # time without entry; admission itself cannot have any wrapper evidence.
    entered = current_row.get('wrapper_call_entered') is True
    acknowledged = current_row.get('acknowledged') is True
    returned = 'dispatch_wall_ms' in current_row
    elapsed = 'closed_loop_ms' in current_row
    if site == 'admission' and (entered or acknowledged or returned or elapsed
                               or has_driver):
        return False
    if site == 'wrapper_return' and not entered:
        return False
    if site in ('wrapper', 'wrapper_return') and has_driver:
        return False
    if site in ('driver_validate', 'frame_validate', 'frame_ready') and not (
            entered and acknowledged and returned):
        return False
    if site in ('frame_validate', 'frame_ready') and not has_driver:
        return False
    if site == 'frame_ready' and elapsed != (current_row.get('feedback_verified') is True):
        # The endpoint and verified flag are committed together; a failed
        # frame endpoint belongs to frame_validate, not frame_ready.
        return False
    if site == 'decision_start':
        return r == sequence - 1 and a in (sequence - 1, sequence) and p == sequence
    if site in ('callback', 'decision_return', 'decision_validate', 'dispatch_start'):
        return a == sequence and r == sequence - 1 and p == sequence
    if site == 'admission':
        return (a == sequence and r in (sequence - 1, sequence) and p == sequence
                and (r < sequence or not rows[-1]['feedback_verified']))
    if site in ('wrapper', 'wrapper_return', 'driver_validate',
                'frame_validate', 'frame_ready'):
        if a != sequence or r != sequence or p != sequence:
            return False
        # The verified flag is committed in frame_ready. It cannot already
        # be present at an earlier label, even at an adjacent boundary.
        return site == 'frame_ready' or not rows[-1]['feedback_verified']
    if site == 'publication':
        # At the next loop index, the previous publication label can
        # remain visible until the new decision_start assignment.
        if a == r == sequence - 1 and r > 0 and p == sequence:
            return (rows[-1]['feedback_verified'] and
                    pubs[-1]['outcome'] == 'accepted' and
                    'gate_cycle_ns' in pubs[-1] and
                    pubs[-1]['gate_cycle_ns'] <= MAX_CYCLE_NS)
        return (a == r == sequence and r > 0 and
                rows[-1]['feedback_verified'] and p in (sequence, sequence + 1))
    return False


def validate_revision_extensions(report, *, publication_gate, decision_gate,
                                 phase_observation=None, native_containment=None):
    """Validate host evidence against externally trusted revision expectations.

    Callers must obtain these expectations from verified source/build
    provenance, never the report itself. This does not verify that provenance,
    qualify physical performance, or authorize input. Legacy reports remain
    readable via the generic validator. The optional native_containment
    expectation must also come from independently authenticated revision
    and native adapter provenance. It selects structural rules only and
    must never be inferred from a report or used as authentication.
    """
    if native_containment is not None and (
            type(native_containment) is not int or native_containment != 1):
        raise ValueError('Unsupported native containment expectation.')
    if (type(publication_gate) is not int or publication_gate != 1
            or type(decision_gate) is not int or decision_gate != 1
            or type(report) is not dict
            or type(report.get('publication_gate_version')) is not int
            or report['publication_gate_version'] != publication_gate
            or type(report.get('decision_gate_version')) is not int
            or report['decision_gate_version'] != decision_gate):
        raise ValueError('Missing or incompatible revision evidence extensions.')
    _validate_local_report(report)
    if phase_observation is not None or 'phase_observation_version' in report:
        if (phase_observation is not None and
                (type(phase_observation) is not int or phase_observation != 1)
                or report.get('phase_observation_version') != 1
                or report.get('phase_observations') != _phase_observations(report)
                or (report['terminal_failure'] == 'body' and
                    ('body_phase' not in report or not _phase_causality(report)))):
            raise ValueError('Missing or inconsistent phase observation evidence.')
    # Revision qualification requires markers that the runtime necessarily
    # observed before admission or verified feedback. Generic historical
    # readability and partial unverified terminal outcomes remain unchanged.
    # A normal callback return (including a caught decision failure) always
    # reaches its finally clock. A body fault may interrupt the final
    # callback or wrapper clock; retain that partial evidence without
    # inventing measurements. Prior attempts cannot have such a gap.
    body_fault = report['terminal_failure'] == 'body'
    attempts = report['decision_attempts']
    for index, attempt in enumerate(attempts):
        if (attempt['outcome'] == 'admitted' or not body_fault
                or index < len(attempts) - 1) and 'decision_ms' not in attempt:
            raise ValueError('Missing observed decision duration.')
    rows = report['samples']
    for index, row in enumerate(rows):
        if (row.get('wrapper_call_entered') is True
                and (not body_fault or index < len(rows) - 1
                     or row['sequence'] < len(attempts))
                and not all(key in row for key in ('dispatch_wall_ms', 'closed_loop_ms'))):
            raise ValueError('Missing observed terminal wrapper timing.')
        if row['feedback_verified'] and not all(
                key in row for key in ('dispatch_wall_ms', 'driver_ack_ms',
                                      'driver_action_to_frame_ms', 'closed_loop_ms')):
            raise ValueError('Missing observed verified feedback timing.')
    if native_containment == 1:
        # The current native adapter stops on absent native proof, even
        # when wrapper and host feedback observations are retained. Legacy
        # and synthetic reports are intentionally unaffected by this rule.
        for row in rows:
            if row['native_action_state'] != 'protocol_ack':
                sequence = row['sequence']
                if any(a['sequence'] > sequence for a in attempts):
                    raise ValueError('Native continuation without protocol acknowledgement.')
                if any(p['sequence'] >= sequence for p in report['publication_phases']):
                    raise ValueError('Native publication without protocol acknowledgement.')


def _validate_local_report(report):
    """Validate bounded v2/v3 evidence, v4 cancellation, v5 clock, v7 acquisition and v8 conflicts.

    Missing phase markers stay absent/None; protocol and host success are
    separate. Durations are bounded at 1e9 ms, not clamped to the SLA.
    """
    def require(ok):
        if not ok:
            raise ValueError('Invalid bounded local report.')

    def shape(obj, required, optional=''):
        require(type(obj) is dict and len(obj) <= len(required.split()) + len(optional.split()))
        keys = set(obj)
        require(set(required.split()) <= keys <= set((required + ' ' + optional).split()))

    def enum(value, allowed):
        require(type(value) is str and value in allowed.split('|'))

    def count(value, upper=MAX_ACTIONS):
        require(type(value) is int and 0 <= value <= upper)

    def duration(value, nullable=False):
        require((nullable and value is None) or _number(value, 0, 1e9))

    require(type(report) is dict)
    version = report.get('terminal_report_version')
    require(type(version) is int and version in (2, 3, 4, 5, 7, 8))
    conflict = version == 8
    gate_versioned = 'publication_gate_version' in report
    if gate_versioned:
        require(type(report['publication_gate_version']) is int
                and report['publication_gate_version'] == 1)
    decision_gate_versioned = 'decision_gate_version' in report
    if decision_gate_versioned:
        require(type(report['decision_gate_version']) is int
                and report['decision_gate_version'] == 1)
    cancellation = version == 4 or (conflict and 'terminal_cancellation_stage' in report)
    prelock = version == 5
    acquisition = version == 7
    partial = version == 3 or ((cancellation or conflict) and 'clock_failures' in report)
    shape(report, 'status maximum_ms physical_qualification acknowledged_actions samples total_ms '
          'decision_attempts publication_phases final_host_feedback_tail_ms final_host_visual_tail_ms '
          'cleanup_ms preview_publication_outcomes terminal_report_version local_decision_attempts '
          'wrapper_call_attempts admitted_local_actions upstream_offered_actions wrapper_acknowledged_actions '
          'protocol_acknowledged_actions host_feedback_verified_actions native_action_outcomes '
          'cleanup_status cleanup_failures terminal_failure handoff_status' +
          (' clock_failures cleanup_entry_ms' if partial else '') +
          (' terminal_cancellation_stage' if cancellation else '') +
          (' prelock_clock_failure prelock_interrupted' if prelock else '') +
          (' acquisition_ownership acquisition_interrupted' if acquisition else ''),
          'initial_frame_ms publication_gate_version decision_gate_version'
          + (' decision_gate_failure' if decision_gate_versioned else '')
          + ' phase_observation_version phase_observations body_phase')
    phase_versioned = 'phase_observation_version' in report
    require(phase_versioned == ('phase_observations' in report))
    if phase_versioned:
        require(type(report['phase_observation_version']) is int
                and report['phase_observation_version'] == 1)
        masks = report['phase_observations']
        require(type(masks) is list and len(masks) <= MAX_ACTIONS)
        require(type(report['decision_attempts']) is list
                and len(masks) == len(report['decision_attempts']))
        for mask in masks:
            count(mask, 8191)
    if 'body_phase' in report:
        require(phase_versioned and report['terminal_failure'] == 'body')
        phase = report['body_phase']
        require(type(phase) is list and len(phase) == 2)
        count(phase[0])
        require(type(phase[1]) is str and phase[1] in _PHASE_SITES)
        require(phase[0] <= len(report['decision_attempts']) + 1)
        # Allow the first index/initial label boundary only when the
        # actual report establishes a completed initial publication gate.
        if phase == [1, 'initial']:
            require(type(report['publication_phases']) is list
                    and len(report['publication_phases']) == 1
                    and type(report['publication_phases'][0]) is dict
                    and report['publication_phases'][0].get('outcome') == 'accepted'
                    and type(report['publication_phases'][0].get('gate_cycle_ns')) is int
                    and 0 <= report['publication_phases'][0]['gate_cycle_ns'] <= MAX_CYCLE_NS
                    and report['decision_attempts'] == [] and report['samples'] == [])
        else:
            require((phase[1] == 'initial') == (phase[0] == 0))
    require(report['physical_qualification'] is False and report['upstream_offered_actions'] is None)
    require(_number(report['maximum_ms'], MAX_CYCLE_MS, MAX_CYCLE_MS))
    enum(report['handoff_status'], 'delivered')
    enum(report['status'], 'invalid_arguments|busy|session_unavailable|initial_frame_unavailable|'
         'initial_frame_deadline|preview_publication_failed|publication_deadline|decision_deadline|'
         'decision_failed|completed|invalid_decision|feedback_unavailable|dispatch_deadline|'
         'input_outcome_unknown|closed_loop_deadline|action_limit|internal_error')
    enum(report['cleanup_status'], 'not_run|failed|complete')
    if report['terminal_failure'] is not None:
        enum(report['terminal_failure'], 'acquisition' if acquisition else
             'body|cleanup|clock' if partial or prelock else 'body|cleanup')
    duration(report['total_ms'], nullable=partial or prelock or acquisition)
    measured_total = report['total_ms']
    cleanup_entry = None
    if partial:
        faults = report['clock_failures']
        require(type(faults) is list and 1 <= len(faults) <= 2)
        require(faults in (['cleanup_entry'], ['cleanup_exit'], ['cleanup_entry', 'cleanup_exit']))
        cleanup_entry = report['cleanup_entry_ms']
        duration(cleanup_entry, nullable=True)
        require((cleanup_entry is None) == ('cleanup_entry' in faults))
        require((measured_total is None) == ('cleanup_exit' in faults))
        require(report['cleanup_ms'] is None and report['cleanup_status'] != 'not_run')
        require(report['terminal_failure'] is not None)
        if measured_total is None:
            require(report['final_host_feedback_tail_ms'] is None
                    and report['final_host_visual_tail_ms'] is None)
    # An unobserved end is never reconstructed. For validation only, use
    # the known cleanup entry as a body upper bound, or the schema's
    # numeric cap when neither terminal clock is available.
    total = measured_total if measured_total is not None else (
        cleanup_entry if cleanup_entry is not None else 1e9)
    for key in ('final_host_feedback_tail_ms', 'final_host_visual_tail_ms', 'cleanup_ms', 'initial_frame_ms'):
        if key in report:
            duration(report[key], nullable=key != 'initial_frame_ms')
            require(report[key] is None or report[key] <= total + 0.000002)
    failures = report['cleanup_failures']
    require(type(failures) is list and len(failures) <= 7)
    for failure in failures:
        enum(failure, 'owned dispatch authority|owned authority fence|observation invalidation/status|preview quarantine|preview revoke|preview end|execution lock release')
    require(len(set(failures)) == len(failures))
    require(bool(failures) == (report['cleanup_status'] == 'failed'))
    terminal = report['terminal_failure']
    require(terminal != 'cleanup' or report['cleanup_status'] == 'failed')
    if prelock:
        stage = report['prelock_clock_failure']
        enum(stage, 'startup|invalid_arguments|busy')
        require(type(report['prelock_interrupted']) is bool)
        require(report['status'] == ('internal_error' if stage == 'startup' else stage))
        require(terminal == 'clock' and report['cleanup_status'] == 'not_run' and not failures)
        require(measured_total is None and report['cleanup_ms'] is None
                and report['final_host_feedback_tail_ms'] is None
                and report['final_host_visual_tail_ms'] is None
                and 'initial_frame_ms' not in report)
        require(report['samples'] == [] and report['decision_attempts'] == []
                and report['publication_phases'] == [])
    elif acquisition:
        enum(report['acquisition_ownership'], 'unknown')
        require(type(report['acquisition_interrupted']) is bool)
        require(report['status'] == 'internal_error' and terminal == 'acquisition')
        require(report['cleanup_status'] == 'not_run' and not failures)
        require(measured_total is None and report['cleanup_ms'] is None
                and report['final_host_feedback_tail_ms'] is None
                and report['final_host_visual_tail_ms'] is None
                and 'initial_frame_ms' not in report)
        require(report['samples'] == [] and report['decision_attempts'] == []
                and report['publication_phases'] == [])
    elif cancellation:
        require(report['status'] not in ('busy', 'invalid_arguments'))
        stage = report['terminal_cancellation_stage']
        enum(stage, 'cleanup_entry|cleanup_exit|owned dispatch authority|owned authority fence|observation invalidation/status|preview quarantine|preview revoke|preview end|execution lock release')
        if stage in ('cleanup_entry', 'cleanup_exit'):
            require(partial and stage in report['clock_failures'] and terminal == 'clock')
        else:
            require(stage in failures and terminal == 'cleanup')
    else:
        require(terminal != 'clock' or report['cleanup_status'] == 'complete')
        require(report['cleanup_status'] != 'failed' or terminal in ('body', 'cleanup'))
    require(terminal != 'body' or report['status'] == 'internal_error')
    if conflict:
        # V8 only: a conflicting return is internal_error exactly when the
        # body raised; cleanup-only faults cannot relabel the observed return.
        require((report['status'] == 'internal_error') == (terminal == 'body'))
    rows, attempts, pubs = (report[k] for k in ('samples', 'decision_attempts', 'publication_phases'))
    for items, cap in ((rows, MAX_ACTIONS), (attempts, MAX_ACTIONS), (pubs, MAX_ACTIONS + 1)):
        require(type(items) is list and len(items) <= cap)
    native = dict(protocol_ack=0, proven_not_submitted=0, unknown=0)
    conflicts = 0
    for seq, row in enumerate(rows, 1):
        shape(row, 'sequence contact_count decision_ms feedback_to_dispatch_ms acknowledged feedback_verified native_action_state',
              'wrapper_call_entered expired_before_dispatch dispatch_wall_ms closed_loop_ms driver_ack_ms driver_action_to_frame_ms'
              + (' evidence_conflict' if conflict else ''))
        count(row['sequence'])
        require(row['sequence'] == seq)
        count(row['contact_count'], 2)
        require(row['contact_count'] >= 1)
        for key in ('acknowledged', 'feedback_verified', 'wrapper_call_entered', 'expired_before_dispatch'):
            if key in row:
                require(type(row[key]) is bool)
        for key in ('decision_ms', 'feedback_to_dispatch_ms', 'dispatch_wall_ms', 'closed_loop_ms',
                    'driver_ack_ms', 'driver_action_to_frame_ms'):
            if key in row:
                duration(row[key])
        enum(row['native_action_state'], 'protocol_ack|proven_not_submitted|unknown')
        state = row['native_action_state']
        native[state] += 1
        if 'evidence_conflict' in row:
            enum(row['evidence_conflict'], 'expired_permit_matching_wrapper')
            conflicts += 1
            require(seq == len(rows) == len(attempts)
                    and len(pubs) == seq
                    and report['status'] in ('internal_error', 'input_outcome_unknown')
                    and state == 'unknown' and row.get('wrapper_call_entered') is True
                    and not row['acknowledged'] and not row['feedback_verified']
                    and 'expired_before_dispatch' not in row
                    and 'driver_ack_ms' not in row and 'driver_action_to_frame_ms' not in row)
            # A normal conflicting wrapper return records both durations from
            # the same clock sample. Body faults can leave partial evidence.
            require(report['cleanup_status'] != 'not_run')
            if terminal != 'body':
                require('dispatch_wall_ms' in row and 'closed_loop_ms' in row)
        if state == 'protocol_ack':
            require(row.get('wrapper_call_entered') is True)
        if state == 'proven_not_submitted':
            require(row.get('wrapper_call_entered') is True
                    and not row['acknowledged'] and not row['feedback_verified'])
        if row.get('expired_before_dispatch') is True:
            require(state == 'proven_not_submitted')
        # These are host durations on the run clock. Driver timings have
        # separate provenance; never infer host chronology from those.
        for key in ('decision_ms', 'feedback_to_dispatch_ms', 'dispatch_wall_ms', 'closed_loop_ms'):
            if key in row:
                require(row[key] <= total + 0.000002)
        require(not row['feedback_verified'] or row['acknowledged'])
        require(not row['acknowledged'] or row.get('wrapper_call_entered') is True)
        require(('driver_ack_ms' in row) == ('driver_action_to_frame_ms' in row))
        if 'driver_ack_ms' in row:
            require(row['driver_ack_ms'] <= row['driver_action_to_frame_ms'])
    require(conflicts == int(conflict))
    admitted = []
    for seq, attempt in enumerate(attempts, 1):
        shape(attempt, 'sequence outcome', 'decision_ms')
        count(attempt['sequence'])
        require(attempt['sequence'] == seq)
        enum(attempt['outcome'], 'unknown|decision_failed|decision_deadline|stop|invalid_decision|feedback_unavailable|admitted')
        if 'decision_ms' in attempt:
            duration(attempt['decision_ms'])
            require(attempt['decision_ms'] <= total + 0.000002)
        if attempt['outcome'] == 'admitted':
            admitted.append(seq)
    require(admitted == [row['sequence'] for row in rows])
    publication = dict(accepted=0, rejected=0, error=0)
    previous_end = 0
    # Each publication gate shares the run clock. Phase zero and the
    # first action use the initial run origin; later actions start at
    # the preceding verified frame. Legacy records lack the gate read.
    publication_origin_ns = 0
    latest_gate_end_ms = 0.0
    publication_origin_lower_ns = 0
    publication_end_bounds = []
    for seq, phase in enumerate(pubs):
        shape(phase, 'sequence entry_ms outcome', 'return_ms duration_ms'
              + (' gate_cycle_ns' if gate_versioned else ''))
        if seq >= 2:
            prior_cycle = rows[seq-2].get('closed_loop_ms') if seq-2 < len(rows) else None
            if prior_cycle is not None:
                publication_origin_lower_ns += round(prior_cycle * NS_PER_MS)
            publication_origin_ns = (publication_origin_ns + round(prior_cycle * NS_PER_MS)
                                     if publication_origin_ns is not None and prior_cycle is not None
                                     else None)

        count(phase['sequence'])
        require(phase['sequence'] == seq)
        enum(phase['outcome'], 'accepted|rejected|error|unknown')
        require('initial_frame_ms' in report)
        if seq == 0:
            require(report['initial_frame_ms'] <= phase['entry_ms'] + 0.000002)
        else:
            require(seq <= len(rows) and rows[seq-1]['feedback_verified'])
            require(pubs[seq-1]['outcome'] == 'accepted'
                    and 'return_ms' in pubs[seq-1])
        if phase['outcome'] != 'unknown':
            publication[phase['outcome']] += 1
        duration(phase['entry_ms'])
        require(previous_end <= phase['entry_ms'] <= total + 0.000002)
        require(('return_ms' in phase) == ('duration_ms' in phase))
        if 'return_ms' in phase:
            duration(phase['return_ms'])
            duration(phase['duration_ms'])
            require(phase['entry_ms'] <= phase['return_ms'] <= total + 0.000002)
            require(abs(phase['return_ms'] - phase['entry_ms'] - phase['duration_ms']) <= 0.000002)
            previous_end = phase['return_ms']
        else:
            require(seq == len(pubs) - 1)
        gate_lower_ms = phase.get('return_ms', phase['entry_ms'])
        gate_ns = phase.get('gate_cycle_ns')
        if 'gate_cycle_ns' in phase:
            require(type(gate_ns) is int and 0 <= gate_ns <= 10**15)
            require(phase['outcome'] == 'accepted' and 'return_ms' in phase)
            if publication_origin_ns is not None:
                gate_end_ns = publication_origin_ns + gate_ns
                require(round(phase['return_ms'] * NS_PER_MS) <= gate_end_ns
                        <= round(total * NS_PER_MS))
                latest_gate_end_ms = max(latest_gate_end_ms, gate_end_ns / NS_PER_MS)
                # The next publication cannot begin before this gate.
                previous_end = gate_end_ns / NS_PER_MS
            # Missing earlier cycle endpoints leave only a lower bound,
            # not an invented exact origin.
            gate_lower_ms = max(gate_lower_ms,
                                (publication_origin_lower_ns + gate_ns) / NS_PER_MS)
            require(gate_lower_ms <= total + 0.000002)
            latest_gate_end_ms = max(latest_gate_end_ms, gate_lower_ms)
            previous_end = max(previous_end, gate_lower_ms)
            if gate_ns > MAX_CYCLE_NS:
                require(seq == len(pubs) - 1 and len(attempts) <= seq
                        and report['status'] in ('publication_deadline', 'internal_error'))
            elif report['status'] == 'publication_deadline' and seq == len(pubs) - 1:
                require(False)
        elif gate_versioned and phase['outcome'] == 'accepted':
            # A failed gate clock or interruption retains the observed
            # publication, but cannot authorize further decisions.
            require(terminal == 'body' and seq == len(pubs) - 1 and len(attempts) <= seq)
        publication_end_bounds.append(gate_lower_ms)
        if report['status'] == 'action_limit' and publication_origin_ns is not None:
            require('return_ms' in phase and
                    round(phase['return_ms'] * NS_PER_MS) - publication_origin_ns <= MAX_CYCLE_NS)
    if gate_versioned and report['status'] == 'publication_deadline':
        require(bool(pubs) and pubs[-1].get('gate_cycle_ns', 0) > MAX_CYCLE_NS)
    for key, expected in (('native_action_outcomes', native), ('preview_publication_outcomes', publication)):
        shape(report[key], ' '.join(expected))
        for name, value in expected.items():
            count(report[key][name], MAX_ACTIONS + 1)
            require(report[key][name] == value)
    for seq, attempt in enumerate(attempts):
        require(seq < len(pubs) and pubs[seq]['outcome'] == 'accepted'
                and 'return_ms' in pubs[seq])
    # Base host phases derive from the same monotonic clock. Reconcile
    # known causal boundaries even if an intervening marker is absent.
    # Each rounded duration contributes at most 0.5 nanoseconds of
    # rounding error;
    # allow a conservative accumulating tolerance for the sum of cycles.
    # Driver timings use a separate provenance and are not included.
    cycle_start = 0.0
    frame_ready = report.get('initial_frame_ms')
    latest_verified_endpoint = None
    latest_verified_lower = None
    latest_verified_upper = None
    body_lower_bound = max(
        [frame_ready or 0.0, latest_gate_end_ms] +
        [phase.get('return_ms', phase['entry_ms']) for phase in pubs])
    for index, row in enumerate(rows):
        tolerance = 0.000002 * (index + 2)
        gap = row['feedback_to_dispatch_ms']
        decision = row['decision_ms']
        attempt_duration = attempts[index].get('decision_ms')
        require(decision <= gap + tolerance)
        if attempt_duration is not None:
            require(abs(decision - attempt_duration) <= tolerance)
        admit = None if frame_ready is None else frame_ready + gap
        prior_return = publication_end_bounds[index]
        wall = row.get('dispatch_wall_ms', 0.0)
        # Even without a cumulative frame anchor, the observed previous
        # publication, decision and wrapper durations establish a lower bound.
        row_lower_bound = prior_return + decision + wall
        if index > 0 and latest_verified_lower is not None:
            # The previous frame is still bounded when its exact cumulative
            # timestamp is missing. Carry relative work across that gap.
            # Intersect the preceding endpoint with the publication and
            # decision bound before translating by this row's exact cycle.
            # Otherwise known elapsed work can disappear across a partial row.
            latest_verified_lower = max(latest_verified_lower,
                                        prior_return + decision - gap)
            if latest_verified_upper is not None:
                require(latest_verified_lower <= latest_verified_upper + tolerance)
            row_lower_bound = max(row_lower_bound,
                                  latest_verified_lower + gap + wall)
        if admit is not None:
            require(prior_return + decision <= admit + tolerance)
            row_lower_bound = max(row_lower_bound, admit + wall)
        cycle = row.get('closed_loop_ms')
        row_upper_bound = None
        if index > 0 and cycle is not None and latest_verified_lower is not None:
            row_lower_bound = max(row_lower_bound, latest_verified_lower + cycle)
            if latest_verified_upper is not None:
                row_upper_bound = latest_verified_upper + cycle
                require(row_lower_bound <= row_upper_bound + tolerance)
        require(row_lower_bound <= total + tolerance)
        body_lower_bound = max(body_lower_bound, row_lower_bound)
        if cycle is not None:
            # Relative work is bounded even when the cumulative origin is
            # missing. Only the first cycle includes the initial capture.
            relative_min = gap + wall
            if index == 0:
                relative_min += frame_ready or 0.0
            require(relative_min <= cycle + tolerance)
            if 'evidence_conflict' in row and 'dispatch_wall_ms' in row:
                # Both endpoints derive from the wrapper return, not a later
                # visual frame. Their relative durations must agree.
                require(abs(relative_min - cycle) <= tolerance)
        if cycle_start is not None and cycle is not None:
            endpoint = cycle_start + cycle
            require(endpoint <= total + tolerance)
            if admit is not None:
                require(admit <= endpoint + tolerance)
                wall = row.get('dispatch_wall_ms')
                if wall is not None:
                    require(admit + wall <= endpoint + tolerance)
        else:
            endpoint = None
        if endpoint is not None:
            body_lower_bound = max(body_lower_bound, endpoint)
        if row['feedback_verified']:
            # Only the verified outcome establishes a next frame anchor.
            require(terminal == 'body' or cycle is not None)
            latest_verified_endpoint = endpoint
            latest_verified_lower = (max(row_lower_bound, endpoint)
                                     if endpoint is not None else row_lower_bound)
            latest_verified_upper = endpoint if endpoint is not None else row_upper_bound
            if index + 1 < len(pubs):
                next_entry = pubs[index + 1]['entry_ms']
                latest_verified_upper = (next_entry if latest_verified_upper is None
                                         else min(latest_verified_upper, next_entry))
                # A missing cumulative endpoint does not erase known work
                # that must finish before publication can begin.
                require(row_lower_bound <= next_entry + tolerance)
                if endpoint is not None:
                    require(endpoint <= next_entry + tolerance)
            cycle_start = frame_ready = endpoint
        else:
            cycle_start = frame_ready = None
    tolerance = 0.000002 * (len(rows) + 2)
    # A terminal decision can consume time without admitting input.
    # Include its known duration, without synthesizing missing markers.
    for index, attempt in enumerate(attempts):
        if attempt['outcome'] != 'admitted' and 'decision_ms' in attempt:
            body_lower_bound = max(body_lower_bound,
                                   publication_end_bounds[index] + attempt['decision_ms'])
    if decision_gate_versioned:
        has_failure = 'decision_gate_failure' in report
        require(report['status'] != 'decision_deadline' or has_failure)
        if has_failure:
            failure = report['decision_gate_failure']
            shape(failure, 'stage cycle_ns limit_ns')
            enum(failure['stage'], 'before_decision|after_decision|reserve')
            stage = failure['stage']
            cycle_ns, limit_ns = failure['cycle_ns'], failure['limit_ns']
            require(type(cycle_ns) is int and type(limit_ns) is int
                    and 0 <= limit_ns < cycle_ns <= 10**15)
            require((0 <= limit_ns <= 200000000 and limit_ns % NS_PER_MS == 0)
                    if stage == 'reserve' else limit_ns == MAX_CYCLE_NS)
            require(report['status'] == 'decision_deadline'
                    or (report['status'] == 'internal_error' and terminal == 'body'))
            i = len(rows)
            require(len(pubs) == i+1 and pubs[i]['outcome'] == 'accepted'
                    and 'return_ms' in pubs[i])
            require(all(row['feedback_verified'] for row in rows))
            if stage == 'before_decision':
                require(len(attempts) == i)
                decision_duration = 0
            else:
                require(len(attempts) == i+1
                        and attempts[i]['outcome'] == 'decision_deadline'
                        and 'decision_ms' in attempts[i])
                decision_duration = attempts[i]['decision_ms']
            # Decision gates use the current cycle origin (the preceding
            # verified frame), unlike publication gates which close the
            # previous cycle. Missing origins remain lower bounds only.
            origin_lower = sum(row.get('closed_loop_ms', 0) for row in rows)
            failure_lower = origin_lower + cycle_ns / NS_PER_MS
            # Every callback had to pass the before-decision guard. A
            # reserve failure also had to pass the after-decision guard.
            # Reported callback durations come from integer ns subtraction;
            # at this bound the conversion can recover the integer exactly.
            decision_ns = round(decision_duration * NS_PER_MS)
            if stage == 'after_decision':
                require(0 <= cycle_ns - decision_ns <= MAX_CYCLE_NS)
            elif stage == 'reserve':
                require(decision_ns <= min(cycle_ns, MAX_CYCLE_NS))
                origin_upper = (origin_lower if all('closed_loop_ms' in row for row in rows)
                                else latest_verified_upper)
                if origin_upper is not None:
                    require(max(0, publication_end_bounds[i] - origin_upper)
                            + decision_duration <= MAX_CYCLE_MS + tolerance)
            if all('closed_loop_ms' in row for row in rows):
                require(publication_end_bounds[i] + decision_duration
                        <= failure_lower + tolerance)
            body_lower_bound = max(body_lower_bound, failure_lower)
        elif terminal != 'body':
            require(all(attempt['outcome'] != 'decision_deadline' for attempt in attempts))
    require(body_lower_bound <= total + tolerance)
    if cleanup_entry is not None:
        require(body_lower_bound <= cleanup_entry + tolerance)
    if report['cleanup_ms'] is not None:
        require(body_lower_bound <= total - report['cleanup_ms'] + tolerance)
    verified = any(row['feedback_verified'] for row in rows)
    if terminal != 'body' and measured_total is not None:
        # Normal completion must retain the observed tail markers. An
        # interrupted body can have partially populated evidence instead.
        require(not verified or report['final_host_feedback_tail_ms'] is not None)
        require('initial_frame_ms' not in report or report['final_host_visual_tail_ms'] is not None)
    if report['final_host_feedback_tail_ms'] is not None:
        require(verified and report['final_host_visual_tail_ms'] == report['final_host_feedback_tail_ms'])
    # Tails use the same run clock as the corresponding known endpoint.
    # Never reconstruct a missing endpoint from a reported tail.
    visual_anchor = latest_verified_endpoint if verified else report.get('initial_frame_ms')
    visual_tail = report['final_host_visual_tail_ms']
    if visual_anchor is not None and visual_tail is not None:
        require(abs(total - visual_anchor - visual_tail) <= tolerance)
    elif verified and visual_tail is not None:
        # A tail must be compatible with the latest verified row's known
        # work and following publication; it does not establish an anchor.
        implied_endpoint = total - visual_tail
        require(latest_verified_lower <= implied_endpoint + tolerance)
        if latest_verified_upper is not None:
            require(implied_endpoint <= latest_verified_upper + tolerance)
        if report['cleanup_ms'] is not None:
            require(implied_endpoint <= total - report['cleanup_ms'] + tolerance)
    if report['status'] == 'action_limit':
        require(bool(rows) and len(rows) == len(attempts)
                and all(row['feedback_verified'] for row in rows)
                and report.get('initial_frame_ms', MAX_CYCLE_MS + 1) <= MAX_CYCLE_MS
                and all(row.get('closed_loop_ms', MAX_CYCLE_MS + 1) <= MAX_CYCLE_MS
                        and row.get('dispatch_wall_ms', 0) <= MAX_CYCLE_MS
                        and row.get('driver_action_to_frame_ms', 0) <= MAX_CYCLE_MS
                        for row in rows)
                and len(pubs) == len(rows) + 1
                and all(phase['outcome'] == 'accepted' and 'return_ms' in phase for phase in pubs))
    ack = sum(row['acknowledged'] for row in rows)
    for key, value in (
        ('acknowledged_actions', ack), ('wrapper_acknowledged_actions', ack),
        ('admitted_local_actions', len(rows)), ('local_decision_attempts', len(attempts)),
        ('wrapper_call_attempts', sum(row.get('wrapper_call_entered') is True for row in rows)),
        ('protocol_acknowledged_actions', native['protocol_ack']),
        ('host_feedback_verified_actions', sum(row['feedback_verified'] for row in rows)),
    ):
        count(report[key])
        require(report[key] == value)


def _read_frame(mobile, session, session_id, profile, result, max_edge,
                seen, expected_identity=None):
    if (type(result) is not dict or result.get('session_id') != session_id
            or result.get('observation_source') != 'verified_frame'
            or result.get('visual_gesture_available') is not True
            or result.get('privacy_sensitive') is not False
            or result.get('mime_type') != 'image/jpeg'
            or mobile._sessions.get(session_id) is not session
            or session.get('sensitive') is not False
            or session.get('setup_status')
            or session.get('active_profile', session.get('profile')) != profile):
        return None
    oid = result.get('observation_id')
    ticket = session.get('visual_frame')
    if (not isinstance(oid, str) or not 1 <= len(oid) <= 128
            or oid in seen or session.get('observation_id') != oid
            or type(ticket) is not dict or ticket.get('observation_id') != oid):
        return None
    identity = ticket.get('identity')
    if (type(identity) is not tuple or len(identity) != 2
            or not isinstance(identity[0], str) or not identity[0]
            or type(identity[1]) is not int or identity[1] <= 0
            or (expected_identity is not None and identity != expected_identity)):
        return None
    w, h = result.get('source_width'), result.get('source_height')
    iw, ih = result.get('input_width'), result.get('input_height')
    data = result.get('data')
    if (type(w) is not int or type(h) is not int
            or not 1 <= w <= max_edge or not 1 <= h <= max_edge
            or not _number(iw, 1, 16384) or not _number(ih, 1, 16384)
            or not isinstance(data, str) or not 4 <= len(data) <= MAX_FRAME_DATA):
        return None
    # The JPEG has already passed the adapter's privacy and image validation.
    # Do not decode it again, persist it, or include it in timing receipts.
    seen.add(oid)
    return VerifiedFrame(oid, data, w, h, iw, ih), identity


def _touches(decision, frame):
    if (type(decision) is not Gesture
            or type(decision.contacts) is not tuple
            or not 1 <= len(decision.contacts) <= 2
            or type(decision.move_ms) is not int
            or not 50 <= decision.move_ms <= 200
            or type(decision.hold_ms) is not int
            or not 0 <= decision.hold_ms <= 100
            or 50 + decision.move_ms + decision.hold_ms > MAX_CYCLE_MS):
        return None
    contacts, starts = [], set()
    for c in decision.contacts:
        if type(c) is not Contact:
            return None
        values = (c.start_x, c.start_y, c.end_x, c.end_y)
        if (any(type(v) is not int or v < 0 for v in values)
                or max(c.start_x, c.end_x) >= frame.input_width
                or max(c.start_y, c.end_y) >= frame.input_height
                or (c.start_x, c.start_y) in starts):
            return None
        starts.add((c.start_x, c.start_y))
        contacts.append(dict(zip(('start_x', 'start_y', 'end_x', 'end_y'), values)))
    return contacts


def _finalize_local_report(report, *, cleanup_status='not_run',
                           cleanup_failures=(), terminal_failure=None):
    """Summarize bounded, internally constructed evidence without any I/O.

    A local sample is not an independently observed upstream demand.
    A wrapper acknowledgement is not a native protocol acknowledgement,
    and host frame verification is not physical action correlation.
    """
    rows = report['samples']
    outcomes = {'protocol_ack': 0, 'proven_not_submitted': 0, 'unknown': 0}
    for row in rows:
        state = row.get('native_action_state')
        outcomes[state if state in outcomes else 'unknown'] += 1
    # The admitted sample append is the single admission record. A body
    # interruption between append and dispatch must not lose the receipt.
    # Only construct the derived attempt label from our own matching row;
    # the strict slot validator still rejects contradictory external data.
    attempts = report.get('decision_attempts', [])
    for row in rows:
        sequence = row.get('sequence')
        if type(sequence) is int and 1 <= sequence <= len(attempts):
            attempt = attempts[sequence-1]
            if attempt['sequence'] == sequence and attempt['outcome'] == 'unknown':
                attempt['outcome'] = 'admitted'
    if report.get('phase_observation_version') == 1:
        report['phase_observations'] = _phase_observations(report)
    ack = sum(row.get('acknowledged') is True for row in rows)
    publication = dict(accepted=0, rejected=0, error=0)
    for phase in report.get('publication_phases', []):
        outcome = phase['outcome']
        if outcome in publication:
            publication[outcome] += 1
    report.update(
        acknowledged_actions=ack,
        preview_publication_outcomes=publication,
        terminal_report_version=(8 if any('evidence_conflict' in row for row in rows) else
                                 7 if 'acquisition_ownership' in report else
                                 5 if 'prelock_clock_failure' in report else
                                 4 if 'terminal_cancellation_stage' in report else
                                 3 if report.get('clock_failures') else 2),
        local_decision_attempts=len(report.get('decision_attempts', [])),
        wrapper_call_attempts=sum(row.get('wrapper_call_entered') is True for row in rows),
        admitted_local_actions=len(rows),
        upstream_offered_actions=None,
        wrapper_acknowledged_actions=ack,
        protocol_acknowledged_actions=outcomes['protocol_ack'],
        host_feedback_verified_actions=sum(row.get('feedback_verified') is True for row in rows),
        native_action_outcomes=outcomes,
        cleanup_status=cleanup_status,
        cleanup_failures=list(cleanup_failures),
        terminal_failure=terminal_failure,
    )
    return report


def run_local_control(mobile, session_id, decide, *, max_actions=1, max_edge=640, report_slot=None):
    """Run a bounded foreground loop on one already authorized iOS session.

    The trusted, local callback receives only a verified image and geometry,
    and returns a typed Gesture or None (stop). It must not call the adapter
    itself or block on external work. No scripts are accepted over MCP.

    Full cycle time includes initial capture, local decision, adapter
    validation, dispatch, and receipt of the next verified frame. Subsequent
    cycles begin at the preceding verified result. Native timing is retained
    separately. Every dispatch remains single-flight and no frame is reused.
    This local receipt is not physical or hosted release qualification.
    """
    if report_slot is not None:
        if type(report_slot) is not LocalReportSlot:
            raise RDCError('mobile_cleanup_required', 'Invalid local report slot.')
        report_slot._claim()
    startup_failure = None
    try:
        started = perf_counter_ns()
    except BaseException as exc:
        startup_failure = exc
    report = {'status': 'invalid_arguments', 'maximum_ms': MAX_CYCLE_MS,
              'physical_qualification': False, 'acknowledged_actions': 0,
              'publication_gate_version': 1,
              'decision_gate_version': 1,
              'phase_observation_version': 1,
              'samples': [], 'total_ms': 0.0, 'decision_attempts': [],
              'publication_phases': [], 'final_host_feedback_tail_ms': None,
              'final_host_visual_tail_ms': None, 'cleanup_ms': None,
              'preview_publication_outcomes': {'accepted': 0, 'rejected': 0, 'error': 0}}

    def finish(status):
        report['status'] = status
        return report

    def finalize(**kwargs):
        _finalize_local_report(report, **kwargs)
        if report_slot is not None:
            report['handoff_status'] = 'delivered'
            try:
                report_slot._store(report)
            except BaseException as exc:
                # A secondary handoff interruption must not erase an existing
                # body/cleanup failure. With no primary, honor cancellation.
                # An empty slot is missing evidence, never proof of no input.
                try:
                    committed = report_slot._committed()
                except BaseException:
                    committed = None
                report['handoff_status'] = ('delivered' if committed is True else
                                            'failed' if committed is False else 'unknown')
                # The slot is immutable once committed. Caller-return evidence
                # is separate and never written back or replayed.
                report['handoff_return_status'] = ('failed' if isinstance(exc, Exception)
                                                   else 'interrupted')
                if not isinstance(exc, Exception) and kwargs.get('terminal_failure') is None:
                    raise
        return report

    def prelock_failure(stage, exc):
        # The report slot is already claimed. No lock was acquired and
        # no input was issued. Preserve the observed disposition once,
        # even when the run clock is unavailable.
        report['status'] = 'internal_error' if stage == 'startup' else stage
        report['total_ms'] = None
        report['prelock_clock_failure'] = stage
        report['prelock_interrupted'] = not isinstance(exc, Exception)
        finalize(terminal_failure='clock')
        try:
            BaseException.__setattr__(exc, 'rdc_local_report', report)
        except Exception:
            pass

    if startup_failure is not None:
        prelock_failure('startup', startup_failure)
        raise startup_failure

    def finish_prelock(stage):
        finish(stage)
        try:
            report['total_ms'] = _ms(started, perf_counter_ns())
        except BaseException as exc:
            prelock_failure(stage, exc)
            raise
        return finalize()

    def publish(result, sequence):
        entered = perf_counter_ns()
        phase = {'sequence': sequence, 'entry_ms': _ms(started, entered),
                 'outcome': 'unknown'}
        report['publication_phases'].append(phase)
        publication_failure = None
        try:
            accepted = mobile._local_preview_feed.publish(
                preview_token, result, session['visual_frame'].get('captured_monotonic'))
        except BaseException as exc:
            # An exception during the feed call does not prove that the
            # feed did not commit. No acceptance can be inferred here.
            publication_failure = exc
            phase['outcome'] = 'error'
            raise
        else:
            # Record the observed return once. An interruption after this
            # assignment cannot change it into a publication-call error.
            phase['outcome'] = 'accepted' if accepted is True else 'rejected'
            return accepted is True
        finally:
            try:
                returned = perf_counter_ns()
                phase.update(return_ms=_ms(started, returned),
                             duration_ms=_ms(entered, returned))
            except BaseException:
                # Missing return timing is unknown. Do not replace the
                # original feed failure, or continue input without a clock.
                if publication_failure is None:
                    raise

    def publication_expired(cycle_started):
        # Reuse the mandatory gate read. No extra clock call, and no
        # reconstruction from a return or cleanup timestamp.
        elapsed_ns = perf_counter_ns() - cycle_started
        report['publication_phases'][-1]['gate_cycle_ns'] = elapsed_ns
        return elapsed_ns > MAX_CYCLE_NS

    if (not isinstance(session_id, str) or not session_id or not callable(decide)
            or type(max_actions) is not int or not 1 <= max_actions <= MAX_ACTIONS
            or type(max_edge) is not int or not 320 <= max_edge <= 1600):
        return finish_prelock('invalid_arguments')
    try:
        acquired = mobile._lock.acquire(blocking=False)
    except BaseException as exc:
        # No observed acquisition return. Do not infer ownership, release
        # an unproven lock, invalidate foreign observations, or retry.
        report.update(status='internal_error', total_ms=None,
                      acquisition_ownership='unknown',
                      acquisition_interrupted=not isinstance(exc, Exception))
        finalize(terminal_failure='acquisition')
        try:
            BaseException.__setattr__(exc, 'rdc_local_report', report)
        except Exception:
            pass
        raise
    if not acquired:
        return finish_prelock('busy')
    session = None
    owned_admission = None
    owned_binding = None
    owns_observations = False
    preview_token = None
    run_token = object()
    primary = None
    sequence = 0
    body_phase = 'initial'
    try:
        session = mobile._sessions.get(session_id)
        if (mobile._closed or mobile._local_authority_fault.is_set()
                or getattr(mobile, '_local_cleanup_fault', False)
                or getattr(mobile, '_local_cleanup_pending', False)
                or getattr(mobile, '_preview_revoke_pending', False)
                or session is None or session.get('platform') != 'iOS'
                or session.get('sensitive') is not False or session.get('setup_status')):
            return finish('session_unavailable')
        profile = session.get('active_profile', session.get('profile'))
        if not isinstance(profile, str) or not profile:
            return finish('session_unavailable')
        seen = set()
        cycle_started = started
        owns_observations = True
        preview_token = mobile._local_preview_feed.begin(session_id)
        try:
            result = mobile.call('rdc_mobile_screenshot',
                                 {'session_id': session_id, 'max_edge': max_edge,
                                  'include_observation': True})
            checked = _read_frame(mobile, session, session_id, profile, result,
                                  max_edge, seen)
        except Exception:
            return finish('initial_frame_unavailable')
        if checked is None:
            return finish('initial_frame_unavailable')
        frame, identity = checked
        frame_ready = perf_counter_ns()
        report['initial_frame_ms'] = _ms(started, frame_ready)
        if frame_ready - started > MAX_CYCLE_NS:
            return finish('initial_frame_deadline')
        if not publish(result, 0):
            return finish('preview_publication_failed')
        if publication_expired(cycle_started):
            return finish('publication_deadline')
        del result, checked
        for sequence in range(1, max_actions + 1):
            body_phase = 'decision_start'
            decision_started = perf_counter_ns()
            if decision_started - cycle_started > MAX_CYCLE_NS:
                report['decision_gate_failure'] = dict(
                    stage='before_decision', cycle_ns=decision_started-cycle_started,
                    limit_ns=MAX_CYCLE_NS)
                return finish('decision_deadline')
            attempt = {'sequence': sequence, 'outcome': 'unknown'}
            report['decision_attempts'].append(attempt)
            decision_failure = None
            body_phase = 'callback'
            try:
                decision = decide(frame)
            except Exception:
                attempt['outcome'] = 'decision_failed'
                return finish('decision_failed')
            except BaseException as exc:
                # Cancellation leaves the decision outcome unknown; retain
                # the original exception rather than a secondary clock fault.
                decision_failure = exc
                raise
            finally:
                try:
                    body_phase = 'decision_return'
                    decision_done = perf_counter_ns()
                    attempt['decision_ms'] = _ms(decision_started, decision_done)
                except BaseException:
                    if decision_failure is None:
                        raise
            body_phase = 'decision_validate'
            if decision_done - cycle_started > MAX_CYCLE_NS:
                attempt['outcome'] = 'decision_deadline'
                report['decision_gate_failure'] = dict(
                    stage='after_decision', cycle_ns=decision_done-cycle_started,
                    limit_ns=MAX_CYCLE_NS)
                return finish('decision_deadline')
            if decision is None:
                attempt['outcome'] = 'stop'
                return finish('completed')
            touches = _touches(decision, frame)
            if touches is None:
                attempt['outcome'] = 'invalid_decision'
                return finish('invalid_decision')
            # No extra screenshot round trip or stale coordinates. The existing
            # visual action will still independently revalidate the frame.
            ticket = session.get('visual_frame')
            if (mobile._sessions.get(session_id) is not session
                    or mobile._closed or session.get('sensitive') is not False
                    or session.get('setup_status')
                    or session.get('active_profile', session.get('profile')) != profile
                    or session.get('observation_id') != frame.observation_id
                    or type(ticket) is not dict
                    or ticket.get('observation_id') != frame.observation_id
                    or ticket.get('identity') != identity):
                attempt['outcome'] = 'feedback_unavailable'
                return finish('feedback_unavailable')
            body_phase = 'dispatch_start'
            dispatch_started = perf_counter_ns()
            # Do not admit an action whose requested minimum gesture duration
            # cannot fit the remaining budget. The measured native outcome can
            # still overrun; an in-flight input is never replayed or cancelled.
            reserve_ns = (50 + decision.move_ms + decision.hold_ms) * NS_PER_MS
            latest_dispatch_ns = cycle_started + MAX_CYCLE_NS - reserve_ns
            if dispatch_started > latest_dispatch_ns:
                attempt['outcome'] = 'decision_deadline'
                report['decision_gate_failure'] = dict(
                    stage='reserve', cycle_ns=dispatch_started-cycle_started,
                    limit_ns=latest_dispatch_ns-cycle_started)
                return finish('decision_deadline')
            body_phase = 'admission'
            sample = {
                'sequence': sequence, 'contact_count': len(touches),
                'decision_ms': _ms(decision_started, decision_done),
                'feedback_to_dispatch_ms': _ms(frame_ready, dispatch_started),
                'acknowledged': False, 'feedback_verified': False,
                'native_action_state': 'unknown',
            }
            # Append is the canonical admission; never show the pre-action
            # frame as post-action feedback.
            report['samples'].append(sample)
            mobile._local_preview_feed.revoke(session_id)
            demand_token = object()
            admission = _DispatchAdmission(
                latest_dispatch_ns,
                observation_id=frame.observation_id, run_token=run_token,
                session_token=session, demand_token=demand_token)
            # Separate internal binding, never a public capability or parameter.
            # The execution lock is held and each row is uniquely identified.
            binding = (run_token, session, demand_token, frame.observation_id)
            if '_local_dispatch_admission' in session or '_local_dispatch_binding' in session:
                sample['native_action_state'] = 'unknown'
                return finish('session_unavailable')
            # Record the exact owned identities before either session write.
            # Outer cleanup can recover an interrupted inner finally without
            # removing foreign or subsequently replaced authority.
            owned_admission, owned_binding = admission, binding
            body_phase = 'wrapper'
            try:
                session['_local_dispatch_binding'] = binding
                session['_local_dispatch_admission'] = admission
                sample['wrapper_call_entered'] = True
                invocation = _local_invocation.set((mobile, admission, binding))
                try:
                    result = mobile.call('rdc_mobile_visual_gesture', {
                        'session_id': session_id, 'observation_id': frame.observation_id,
                        'touches': touches, 'move_ms': decision.move_ms,
                        'hold_ms': decision.hold_ms, 'post_frame_max_edge': max_edge,
                    })
                finally:
                    _local_invocation.reset(invocation)
            except Exception:
                returned = perf_counter_ns()
                sample.update(dispatch_wall_ms=_ms(dispatch_started, returned),
                              closed_loop_ms=_ms(cycle_started, returned))
                if admission.expired_before_dispatch:
                    return finish('dispatch_deadline')
                return finish('input_outcome_unknown')
            except BaseException:
                # An escaping wrapper cancellation remains the primary even
                # when the secondary return-clock read also fails.
                try:
                    returned = perf_counter_ns()
                    sample.update(dispatch_wall_ms=_ms(dispatch_started, returned),
                                  closed_loop_ms=_ms(cycle_started, returned))
                except BaseException:
                    pass
                raise
            finally:
                # Separate the protocol acknowledgement from wrapper success
                # and optical feedback. Unknown must never imply safe replay.
                sample['native_action_state'] = admission.outcome
                if admission.expired_before_dispatch:
                    sample['expired_before_dispatch'] = True
                if session.get('_local_dispatch_admission') is admission:
                    session.pop('_local_dispatch_admission', None)
                if session.get('_local_dispatch_binding') is binding:
                    session.pop('_local_dispatch_binding', None)
            # A matching wrapper result is observed independently of timing.
            # Missing return time stops the loop, but must not erase the ack.
            if (type(result) is dict and result.get('session_id') == session_id
                    and result.get('performed') == 'visual_gesture'):
                if admission.expired_before_dispatch:
                    # Contradictory observations do not establish either
                    # native success or safe non-submission. Preserve both
                    # as a bounded terminal conflict, never replay or publish.
                    sample.pop('expired_before_dispatch', None)
                    sample['native_action_state'] = 'unknown'
                    sample['evidence_conflict'] = 'expired_permit_matching_wrapper'
                else:
                    sample['acknowledged'] = True
            body_phase = 'wrapper_return'
            returned = perf_counter_ns()
            sample['dispatch_wall_ms'] = _ms(dispatch_started, returned)
            if not sample['acknowledged']:
                sample['closed_loop_ms'] = _ms(cycle_started, returned)
                return finish('input_outcome_unknown')
            if result.get('frame_status') != 'captured':
                sample['closed_loop_ms'] = _ms(cycle_started, returned)
                return finish('feedback_unavailable')
            body_phase = 'driver_validate'
            timing = result.get('timings_ms')
            if type(timing) is not dict:
                sample['closed_loop_ms'] = _ms(cycle_started, returned)
                return finish('feedback_unavailable')
            ack, action_frame = timing.get('input_acknowledgement'), timing.get('action_to_frame')
            if not _number(action_frame, 0, 1e9) or not _number(ack, 0, action_frame):
                sample['closed_loop_ms'] = _ms(cycle_started, returned)
                return finish('feedback_unavailable')
            sample.update(driver_ack_ms=ack, driver_action_to_frame_ms=action_frame)
            body_phase = 'frame_validate'
            checked = _read_frame(mobile, session, session_id, profile, result,
                                  max_edge, seen, identity)
            if checked is None:
                sample['closed_loop_ms'] = _ms(cycle_started, perf_counter_ns())
                return finish('feedback_unavailable')
            frame, _ = checked
            body_phase = 'frame_ready'
            frame_ready = perf_counter_ns()
            # Commit the verified flag, cycle and private tail anchor together.
            # The anchor is removed before the bounded report can escape.
            sample.update(feedback_verified=True, closed_loop_ms=_ms(cycle_started, frame_ready), _host_frame_ready=frame_ready)
            if (frame_ready - cycle_started > MAX_CYCLE_NS
                    or returned - dispatch_started > MAX_CYCLE_NS
                    or action_frame > MAX_CYCLE_MS):
                return finish('closed_loop_deadline')
            # A wrapper result and verified host frame are independent
            # observations, not native protocol proof. The actual adapter
            # must never publish or admit another demand on unknown input.
            # Lightweight receipt-only synthetic adapters have no native
            # transport; their historical evidence remains separately scoped.
            from .mobile import Mobile
            if isinstance(mobile, Mobile) and not admission.protocol_ack:
                return finish('input_outcome_unknown')
            body_phase = 'publication'
            if not publish(result, sequence):
                return finish('preview_publication_failed')
            # Publication acceptance is a host slot event, not display or
            # physical feedback. Account for its delay even on the final row.
            if publication_expired(cycle_started):
                return finish('publication_deadline')
            del result, checked
            cycle_started = frame_ready
        return finish('action_limit')
    except BaseException as exc:
        primary = exc
        report['status'] = 'internal_error'
        report['body_phase'] = [sequence, body_phase]
        raise
    finally:
        # Preserve the original failure, including an exception from the
        # loop body. Cleanup failure must never strand the execution lock.
        cleanup_failure = None
        cleanup_failures = []
        clock_failure = None
        clock_failures = []
        cancellation_failure = None
        cancellation_stage = None

        def record_cancellation(exc, stage):
            nonlocal cancellation_failure, cancellation_stage
            # Preserve the body primary; otherwise the first terminal
            # cancellation wins over ordinary secondary failures.
            if primary is None and cancellation_failure is None and not isinstance(exc, Exception):
                cancellation_failure = exc
                cancellation_stage = stage

        def cleanup_clock(stage):
            nonlocal clock_failure
            try:
                return perf_counter_ns()
            except BaseException as exc:
                # Timing is evidence, not authority to skip cleanup.
                clock_failures.append(stage)
                record_cancellation(exc, stage)
                if clock_failure is None:
                    clock_failure = exc
                return None
        def record_cleanup_error(exc, stage):
            nonlocal cleanup_failure
            if stage not in cleanup_failures:
                cleanup_failures.append(stage)
            record_cancellation(exc, stage)
            # A malformed or overridden exception note must not prevent
            # the remaining cleanup, or replace the primary exception.
            if primary is not None:
                try:
                    BaseException.add_note(primary, 'Local control cleanup failed: ' + stage)
                except Exception:
                    pass
            elif cleanup_failure is None:
                cleanup_failure = exc
            else:
                try:
                    BaseException.add_note(cleanup_failure, 'Additional local control cleanup failure: ' + stage)
                except Exception:
                    pass
        try:
            # Pre-arm the lock-free preview fence until owned teardown
            # completes. Never clear an earlier uncertain cleanup state.
            if owns_observations:
                mobile._local_cleanup_pending = True
            cleanup_started = cleanup_clock('cleanup_entry')
            try:
                # Still under the execution lock. Remove only objects owned
                # by this run, even if the inner finally was interrupted.
                # Never clear a foreign marker or infer safe command replay.
                if session is not None:
                    if (owned_admission is not None
                            and session.get('_local_dispatch_admission') is owned_admission):
                        session.pop('_local_dispatch_admission', None)
                    if (owned_binding is not None
                            and session.get('_local_dispatch_binding') is owned_binding):
                        session.pop('_local_dispatch_binding', None)
            except BaseException as exc:
                record_cleanup_error(exc, 'owned dispatch authority')
                # Never authorize further input on a still-current session
                # when removal of its exact owned authority is uncertain.
                if mobile._sessions.get(session_id) is session:
                    # Fence independently of the fallible session mapping.
                    # Do not reset this fence from any input or close caller.
                    mobile._local_cleanup_fault = True
                    try:
                        mobile._local_authority_fault.set()
                    except BaseException as fence_exc:
                        record_cleanup_error(fence_exc, 'owned authority fence')
                    try:
                        session.update(setup_status='cleanup_required',
                                       active_profile=None, active_identity=None)
                    except BaseException as fence_exc:
                        record_cleanup_error(fence_exc, 'owned authority fence')
            try:
                # The loop owns these single-use observations. A later
                # caller must acquire a fresh frame even after completion.
                if owns_observations and session is not None and mobile._sessions.get(session_id) is session:
                    mobile._invalidate(session)
                    mobile._publish_status()
            except BaseException as exc:
                mobile._local_cleanup_fault = True
                record_cleanup_error(exc, 'observation invalidation/status')
            if preview_token is not None:
                # Fence this token before fallible teardown. A failed end
                # leaves a quarantined owner, never a readable or reusable slot.
                try:
                    mobile._local_preview_feed.quarantine(preview_token)
                except BaseException as exc:
                    mobile._local_cleanup_fault = True
                    record_cleanup_error(exc, 'preview quarantine')
                # Revoke the displayed frame even if token teardown fails.
                try:
                    mobile._local_preview_feed.revoke(session_id)
                except BaseException as exc:
                    mobile._local_cleanup_fault = True
                    record_cleanup_error(exc, 'preview revoke')
                try:
                    mobile._local_preview_feed.end(preview_token)
                except BaseException as exc:
                    mobile._local_cleanup_fault = True
                    record_cleanup_error(exc, 'preview end')
            if owns_observations and not cleanup_failures:
                mobile._local_cleanup_pending = False
        finally:
            try:
                mobile._lock.release()
            except BaseException as exc:
                # Record uncertain release; do not retry it or mask a
                # prior failure. A failed release does not prove idle.
                record_cleanup_error(exc, 'execution lock release')
            finally:
                cleanup_done = cleanup_clock('cleanup_exit')
                report['total_ms'] = (_ms(started, cleanup_done)
                                      if cleanup_done is not None else None)
                report['cleanup_ms'] = (_ms(cleanup_started, cleanup_done)
                                        if cleanup_started is not None and cleanup_done is not None
                                        else None)
                if clock_failures:
                    report['clock_failures'] = clock_failures
                    report['cleanup_entry_ms'] = (_ms(started, cleanup_started)
                                                  if cleanup_started is not None else None)
                # Use the latest canonical verified row, never an older
                # frame's anchor when the latest one is missing. Remove every
                # private anchor before finalization/handoff.
                latest = None
                verified = False
                for row in report['samples']:
                    anchor = row.pop('_host_frame_ready', None)
                    if row['feedback_verified']:
                        verified = True
                        latest = anchor
                if verified:
                    if latest is not None and cleanup_done is not None:
                        tail = _ms(latest, cleanup_done)
                        report['final_host_feedback_tail_ms'] = tail
                        report['final_host_visual_tail_ms'] = tail
                elif 'initial_frame_ms' in report and cleanup_done is not None:
                    report['final_host_visual_tail_ms'] = round(
                        report['total_ms'] - report['initial_frame_ms'], 6)
        # Finalize only after the release attempt, preserving all outcomes
        # even when the normal return is replaced by a terminal exception.
        # The report contains only bounded diagnostic fields, never raw
        # exception text, images, coordinates or session identifiers.
        if cancellation_failure is not None:
            report['terminal_cancellation_stage'] = cancellation_stage
        finalize(
            cleanup_status='failed' if cleanup_failures else 'complete',
            cleanup_failures=cleanup_failures,
            terminal_failure='body' if primary is not None else
                ('clock' if cancellation_stage in ('cleanup_entry', 'cleanup_exit') else 'cleanup')
                if cancellation_failure is not None else
                'cleanup' if cleanup_failure is not None else
                'clock' if clock_failure is not None else None,
        )
        terminal_error = (primary if primary is not None else
                          cancellation_failure if cancellation_failure is not None else
                          cleanup_failure if cleanup_failure is not None else clock_failure)
        if terminal_error is not None:
            try:
                BaseException.__setattr__(terminal_error, 'rdc_local_report', report)
            except Exception:
                # A custom exception may forbid attachment. Preserve it.
                pass
        if primary is None and terminal_error is not None:
            raise terminal_error
