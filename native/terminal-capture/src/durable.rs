#![forbid(unsafe_code)]
//! Experimental bounded adapter for an already-authorized, already-claimed
//! direct-child terminal job.
//!
//! This module is not a process-tree supervisor. It adds no cleanup, retry,
//! launch, or recovery policy; the existing lifecycle remains responsible for
//! child execution. The caller must scope every [`DurablePort`] operation with
//! its existing durable fence, and must not treat a PID or job ID alone as proof
//! of ownership.
//!
//! Persistence uncertainty is terminal for this attempt. Once an observation,
//! acknowledgement, or finish operation reports lost or uncertain ownership,
//! the adapter stops making persistence calls and returns the original evidence
//! for explicit recovery. An unresolved child is returned inside
//! [`Execution::Recovery`] and must not be dropped or treated as recovered.
//!
//! Lifecycle callbacks are synchronous, bounded, and non-panicking. Port
//! implementations must preserve those bounds and must not assume that an
//! acknowledgement or finish request was committed merely because it was sent.

use crate::control::{ControlDecision, ControlPulse, ControlSnapshot};
use crate::lifecycle::{run_owned_observed, InputFrame, PreDispatchError, RunOptions, RunOutcome};
use std::cell::RefCell;
use std::io::Write;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;

/// Result of verifying the caller's existing durable claim.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Gate {
    Owned,
    Cancelled,
    Lost,
    Uncertain,
}

/// Result of one durable port mutation.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Receipt {
    Applied,
    Lost,
    Uncertain,
}

/// Control instruction derived from a lifecycle observation.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Observation {
    Continue,
    Cancel,
    Lost,
    Uncertain,
}

/// Why this execution requires explicit recovery.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RecoveryReason {
    FenceLost,
    PersistenceUncertain,
    UnresolvedChild,
    ControlFailed,
    FinishNotConfirmed,
}

/// Evidence supplied to the durable port's terminal operation.
pub enum Completion<'a> {
    BeforeDispatch(PreDispatchError),
    Observed(&'a RunOutcome),
}

/// Caller-scoped durable operations.
///
/// Each mutation is one durable operation with an explicit lost or uncertain
/// result. [`Receipt::Applied`] means committed, not merely sent. Implementations
/// must not automatically retry mutations.
pub trait DurablePort {
    type Fence;

    fn verify_claim(&mut self, fence: &Self::Fence) -> Gate;

    fn observe(&mut self, fence: &Self::Fence, snapshot: ControlSnapshot) -> Observation;

    fn acknowledge(&mut self, fence: &Self::Fence, seq: u64) -> Receipt;

    fn finish(&mut self, fence: &Self::Fence, evidence: Completion<'_>) -> Receipt;
}

/// Terminal result of the bounded adapter attempt.
pub enum Execution {
    NotStarted(Gate),
    FinalizedBeforeDispatch(PreDispatchError),
    Finalized(RunOutcome),
    Recovery {
        reason: RecoveryReason,
        pre_dispatch: Option<PreDispatchError>,
        outcome: Option<RunOutcome>,
    },
}

struct CallbackState<'a, P: DurablePort> {
    port: &'a mut P,
    fence: &'a P::Fence,
    recovery: Option<RecoveryReason>,
}

impl<P: DurablePort> CallbackState<'_, P> {
    fn latch(&mut self, reason: RecoveryReason) {
        if self.recovery.is_none() {
            self.recovery = Some(reason);
        }
    }

    fn observe_snapshot(&mut self, snapshot: ControlSnapshot) -> ControlDecision {
        if self.recovery.is_some() {
            return ControlDecision::Interrupt;
        }

        let fence = self.fence;
        match self.port.observe(fence, snapshot) {
            Observation::Continue => ControlDecision::Continue,
            Observation::Cancel => ControlDecision::Cancel,
            Observation::Lost => {
                self.latch(RecoveryReason::FenceLost);
                ControlDecision::Interrupt
            }
            Observation::Uncertain => {
                self.latch(RecoveryReason::PersistenceUncertain);
                ControlDecision::Interrupt
            }
        }
    }

    fn acknowledge_seq(&mut self, seq: u64) -> bool {
        if self.recovery.is_some() {
            return false;
        }

        let fence = self.fence;
        match self.port.acknowledge(fence, seq) {
            Receipt::Applied => true,
            Receipt::Lost => {
                self.latch(RecoveryReason::FenceLost);
                false
            }
            Receipt::Uncertain => {
                self.latch(RecoveryReason::PersistenceUncertain);
                false
            }
        }
    }
}

/// Executes at most one already-claimed direct-child lifecycle attempt.
///
/// A non-owned gate returns before spawning or any observation, acknowledgement,
/// or finish call. Once started, the lifecycle is invoked exactly once with the
/// caller's command, input, cancellation flag, and writer. There is no replay,
/// automatic retry, second launch, artificial timeout, or implicit tree cleanup.
pub fn execute_claimed<W: Write, P: DurablePort>(
    port: &mut P,
    fence: &P::Fence,
    command: Command,
    options: RunOptions,
    input: Receiver<InputFrame>,
    cancel: &AtomicBool,
    writer: &mut W,
) -> Execution {
    let gate = port.verify_claim(fence);
    if gate != Gate::Owned {
        return Execution::NotStarted(gate);
    }

    let callbacks = RefCell::new(CallbackState {
        port,
        fence,
        recovery: None,
    });

    let acknowledge = |seq: u64| -> bool { callbacks.borrow_mut().acknowledge_seq(seq) };
    let observe = |snapshot: ControlSnapshot| -> ControlDecision {
        callbacks.borrow_mut().observe_snapshot(snapshot)
    };

    let result = run_owned_observed(
        command,
        options,
        input,
        cancel,
        writer,
        acknowledge,
        ControlPulse::new(observe),
    );

    let callback = callbacks.into_inner();
    let recovery = callback.recovery;

    match result {
        Err(error) => {
            if let Some(reason) = recovery {
                return Execution::Recovery {
                    reason,
                    pre_dispatch: Some(error),
                    outcome: None,
                };
            }

            let receipt = callback
                .port
                .finish(fence, Completion::BeforeDispatch(error));

            match receipt {
                Receipt::Applied => Execution::FinalizedBeforeDispatch(error),
                Receipt::Lost => Execution::Recovery {
                    reason: RecoveryReason::FenceLost,
                    pre_dispatch: Some(error),
                    outcome: None,
                },
                Receipt::Uncertain => Execution::Recovery {
                    reason: RecoveryReason::FinishNotConfirmed,
                    pre_dispatch: Some(error),
                    outcome: None,
                },
            }
        }
        Ok(outcome) => {
            if let Some(reason) = recovery {
                return Execution::Recovery {
                    reason,
                    pre_dispatch: None,
                    outcome: Some(outcome),
                };
            }

            if outcome.unresolved_child.is_some() {
                return Execution::Recovery {
                    reason: RecoveryReason::UnresolvedChild,
                    pre_dispatch: None,
                    outcome: Some(outcome),
                };
            }

            if outcome.control_failed {
                return Execution::Recovery {
                    reason: RecoveryReason::ControlFailed,
                    pre_dispatch: None,
                    outcome: Some(outcome),
                };
            }

            let receipt = callback.port.finish(fence, Completion::Observed(&outcome));

            match receipt {
                Receipt::Applied => Execution::Finalized(outcome),
                Receipt::Lost => Execution::Recovery {
                    reason: RecoveryReason::FenceLost,
                    pre_dispatch: None,
                    outcome: Some(outcome),
                },
                Receipt::Uncertain => Execution::Recovery {
                    reason: RecoveryReason::FinishNotConfirmed,
                    pre_dispatch: None,
                    outcome: Some(outcome),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::OutcomeKind;
    use std::sync::mpsc;
    use std::time::Duration;

    const TEST_SHELL: &str = "/bin/sh";

    #[allow(dead_code)]
    struct ObservedSummary {
        kind: OutcomeKind,
        observed_bytes: u64,
        retained_bytes: u64,
        truncated: bool,
        eof: bool,
        read_failed: bool,
        write_failed: bool,
        counter_overflow: bool,
        input_failed: bool,
        control_failed: bool,
        unresolved_child: bool,
        acknowledged_frames: u64,
        last_ack: Option<u64>,
        exit_code: Option<i32>,
    }

    struct FakePort {
        gate: Gate,
        observation: Observation,
        ack_receipt: Receipt,
        finish_receipt: Receipt,
        verify_calls: usize,
        observe_calls: usize,
        ack_seqs: Vec<u64>,
        finish_calls: usize,
        before_dispatch_finishes: usize,
        observed_finishes: usize,
        observed_summary: Option<ObservedSummary>,
    }

    impl FakePort {
        fn new() -> Self {
            Self {
                gate: Gate::Owned,
                observation: Observation::Continue,
                ack_receipt: Receipt::Applied,
                finish_receipt: Receipt::Applied,
                verify_calls: 0,
                observe_calls: 0,
                ack_seqs: Vec::new(),
                finish_calls: 0,
                before_dispatch_finishes: 0,
                observed_finishes: 0,
                observed_summary: None,
            }
        }
    }

    impl DurablePort for FakePort {
        type Fence = u64;

        fn verify_claim(&mut self, _fence: &Self::Fence) -> Gate {
            self.verify_calls += 1;
            self.gate
        }

        fn observe(&mut self, _fence: &Self::Fence, _snapshot: ControlSnapshot) -> Observation {
            self.observe_calls += 1;
            self.observation
        }

        fn acknowledge(&mut self, _fence: &Self::Fence, seq: u64) -> Receipt {
            self.ack_seqs.push(seq);
            self.ack_receipt
        }

        fn finish(&mut self, _fence: &Self::Fence, evidence: Completion<'_>) -> Receipt {
            self.finish_calls += 1;

            match evidence {
                Completion::BeforeDispatch(_) => {
                    self.before_dispatch_finishes += 1;
                }
                Completion::Observed(outcome) => {
                    self.observed_finishes += 1;
                    self.observed_summary = Some(ObservedSummary {
                        kind: outcome.kind,
                        observed_bytes: outcome.capture.observed_bytes,
                        retained_bytes: outcome.capture.retained_bytes,
                        truncated: outcome.capture.truncated,
                        eof: outcome.capture.eof,
                        read_failed: outcome.capture.read_failed,
                        write_failed: outcome.capture.write_failed,
                        counter_overflow: outcome.capture.counter_overflow,
                        input_failed: outcome.input_failed,
                        control_failed: outcome.control_failed,
                        unresolved_child: outcome.unresolved_child.is_some(),
                        acknowledged_frames: outcome.acknowledged_frames,
                        last_ack: outcome.last_ack,
                        exit_code: outcome
                            .exit_status
                            .as_ref()
                            .and_then(|status| status.code()),
                    });
                }
            }

            self.finish_receipt
        }
    }

    fn shell(script: &str) -> Command {
        let mut command = Command::new(TEST_SHELL);
        command.arg("-c").arg(script);
        command
    }

    fn options() -> RunOptions {
        RunOptions {
            timeout: Duration::from_secs(5),
            drain_grace: Duration::from_millis(500),
            reap_grace: Duration::from_millis(500),
            max_retained: 4096,
        }
    }

    fn invalid_options() -> RunOptions {
        RunOptions {
            timeout: Duration::ZERO,
            drain_grace: Duration::ZERO,
            reap_grace: Duration::ZERO,
            max_retained: 0,
        }
    }

    fn closed_input() -> Receiver<InputFrame> {
        let (sender, receiver) = mpsc::channel();
        drop(sender);
        receiver
    }

    fn input_with_frame(frame: InputFrame) -> Receiver<InputFrame> {
        let (sender, receiver) = mpsc::channel();
        sender.send(frame).expect("test input receiver is open");
        drop(sender);
        receiver
    }

    fn run_fake(
        port: &mut FakePort,
        command: Command,
        options: RunOptions,
        input: Receiver<InputFrame>,
    ) -> (Execution, Vec<u8>) {
        let fence = 7_u64;
        let cancel = AtomicBool::new(false);
        let mut writer = Vec::new();
        let execution =
            execute_claimed(port, &fence, command, options, input, &cancel, &mut writer);
        (execution, writer)
    }

    fn finalized(execution: Execution) -> RunOutcome {
        match execution {
            Execution::Finalized(outcome) => outcome,
            _ => panic!("expected finalized execution"),
        }
    }

    fn recovery_parts(
        execution: Execution,
    ) -> (RecoveryReason, Option<PreDispatchError>, Option<RunOutcome>) {
        match execution {
            Execution::Recovery {
                reason,
                pre_dispatch,
                outcome,
            } => (reason, pre_dispatch, outcome),
            _ => panic!("expected recovery execution"),
        }
    }

    #[test]
    fn preflight_denial_does_not_spawn_or_call_persistence() {
        for gate in [Gate::Cancelled, Gate::Lost, Gate::Uncertain] {
            let mut port = FakePort::new();
            port.gate = gate;

            let (execution, writer) = run_fake(
                &mut port,
                shell("printf 'must-not-run'"),
                options(),
                closed_input(),
            );

            match execution {
                Execution::NotStarted(actual) => assert_eq!(actual, gate),
                _ => panic!("expected not-started execution"),
            }

            assert!(writer.is_empty());
            assert_eq!(port.verify_calls, 1);
            assert_eq!(port.observe_calls, 0);
            assert!(port.ack_seqs.is_empty());
            assert_eq!(port.finish_calls, 0);
        }
    }

    #[test]
    fn invalid_options_are_finished_once_before_dispatch() {
        let mut port = FakePort::new();

        let (execution, _) = run_fake(
            &mut port,
            shell("exit 0"),
            invalid_options(),
            closed_input(),
        );

        match execution {
            Execution::FinalizedBeforeDispatch(error) => {
                assert!(matches!(error, PreDispatchError::InvalidOptions));
            }
            _ => panic!("expected finalized pre-dispatch error"),
        }

        assert_eq!(port.verify_calls, 1);
        assert_eq!(port.observe_calls, 0);
        assert!(port.ack_seqs.is_empty());
        assert_eq!(port.finish_calls, 1);
        assert_eq!(port.before_dispatch_finishes, 1);
        assert_eq!(port.observed_finishes, 0);
    }

    #[test]
    fn completed_outcome_is_finalized_with_original_evidence() {
        let mut port = FakePort::new();

        let (execution, writer) = run_fake(
            &mut port,
            shell("printf 'durable'"),
            options(),
            closed_input(),
        );
        let outcome = finalized(execution);

        assert!(matches!(outcome.kind, OutcomeKind::Completed));
        assert!(outcome.unresolved_child.is_none());
        assert!(!outcome.control_failed);
        assert_eq!(outcome.capture.observed_bytes, 7);
        assert_eq!(
            outcome
                .exit_status
                .as_ref()
                .and_then(|status| status.code()),
            Some(0)
        );
        assert_eq!(writer.as_slice(), b"durable");

        assert_eq!(port.verify_calls, 1);
        assert!(port.observe_calls > 0);
        assert_eq!(port.finish_calls, 1);
        assert_eq!(port.before_dispatch_finishes, 0);
        assert_eq!(port.observed_finishes, 1);

        let summary = port
            .observed_summary
            .as_ref()
            .expect("observed finish evidence");
        assert!(matches!(summary.kind, OutcomeKind::Completed));
        assert_eq!(summary.observed_bytes, 7);
        assert_eq!(summary.retained_bytes, 7);
        assert_eq!(summary.exit_code, Some(0));
        assert!(!summary.control_failed);
        assert!(!summary.unresolved_child);
    }

    #[test]
    fn nonzero_exit_is_not_converted_to_success() {
        let mut port = FakePort::new();

        let (execution, writer) = run_fake(
            &mut port,
            shell("printf 'bad'; exit 7"),
            options(),
            closed_input(),
        );
        let outcome = finalized(execution);

        assert!(matches!(outcome.kind, OutcomeKind::NonzeroExit));
        assert_eq!(
            outcome
                .exit_status
                .as_ref()
                .and_then(|status| status.code()),
            Some(7)
        );
        assert_eq!(writer.as_slice(), b"bad");
        assert_eq!(port.finish_calls, 1);

        let summary = port
            .observed_summary
            .as_ref()
            .expect("observed finish evidence");
        assert!(matches!(summary.kind, OutcomeKind::NonzeroExit));
        assert_eq!(summary.exit_code, Some(7));
        assert_eq!(summary.observed_bytes, 3);
    }

    #[test]
    fn initial_cancel_is_passed_to_lifecycle_and_finished_truthfully() {
        let mut port = FakePort::new();
        port.observation = Observation::Cancel;

        let (input_tx, input_rx) = mpsc::channel();
        let (execution, _) = run_fake(&mut port, shell("read line"), options(), input_rx);
        drop(input_tx);

        let outcome = finalized(execution);
        assert!(matches!(outcome.kind, OutcomeKind::Cancelled));
        assert_eq!(port.observe_calls, 1);
        assert!(port.ack_seqs.is_empty());
        assert_eq!(port.finish_calls, 1);

        let summary = port
            .observed_summary
            .as_ref()
            .expect("observed finish evidence");
        assert!(matches!(summary.kind, OutcomeKind::Cancelled));
    }

    #[test]
    fn lost_or_uncertain_observation_latches_and_stops_persistence_calls() {
        for (observation, expected_reason) in [
            (Observation::Lost, RecoveryReason::FenceLost),
            (Observation::Uncertain, RecoveryReason::PersistenceUncertain),
        ] {
            let mut port = FakePort::new();
            port.observation = observation;

            let (input_tx, input_rx) = mpsc::channel();
            let (execution, _) = run_fake(&mut port, shell("read line"), options(), input_rx);
            drop(input_tx);

            let (reason, pre_dispatch, outcome) = recovery_parts(execution);
            assert_eq!(reason, expected_reason);
            assert!(pre_dispatch.is_none());
            assert!(outcome.is_some());

            assert_eq!(port.verify_calls, 1);
            assert_eq!(port.observe_calls, 1);
            assert!(port.ack_seqs.is_empty());
            assert_eq!(port.finish_calls, 0);
        }
    }

    #[test]
    fn applied_ack_returns_true_once_and_allows_finalization() {
        let mut port = FakePort::new();
        port.ack_receipt = Receipt::Applied;

        let input = input_with_frame(InputFrame {
            seq: 5,
            bytes: b"payload\n".to_vec(),
            close: true,
        });
        let (execution, writer) = run_fake(
            &mut port,
            shell("read line; printf '%s' \"$line\""),
            options(),
            input,
        );

        let outcome = finalized(execution);
        assert!(matches!(outcome.kind, OutcomeKind::Completed));
        assert_eq!(writer.as_slice(), b"payload");
        assert_eq!(port.ack_seqs.as_slice(), &[5]);
        assert_eq!(port.finish_calls, 1);

        let summary = port
            .observed_summary
            .as_ref()
            .expect("observed finish evidence");
        assert!(matches!(summary.kind, OutcomeKind::Completed));
        assert_eq!(summary.acknowledged_frames, 1);
        assert_eq!(summary.last_ack, Some(5));
    }

    #[test]
    fn lost_or_uncertain_ack_is_not_replayed_and_never_finishes() {
        for (receipt, expected_reason) in [
            (Receipt::Lost, RecoveryReason::FenceLost),
            (Receipt::Uncertain, RecoveryReason::PersistenceUncertain),
        ] {
            let mut port = FakePort::new();
            port.ack_receipt = receipt;

            let input = input_with_frame(InputFrame {
                seq: 23,
                bytes: b"payload\n".to_vec(),
                close: true,
            });
            let (execution, _) = run_fake(
                &mut port,
                shell("read line; printf '%s' \"$line\""),
                options(),
                input,
            );

            let (reason, pre_dispatch, outcome) = recovery_parts(execution);
            assert_eq!(reason, expected_reason);
            assert!(pre_dispatch.is_none());
            assert!(outcome.is_some());

            assert_eq!(port.verify_calls, 1);
            assert_eq!(port.ack_seqs.as_slice(), &[23]);
            assert_eq!(port.finish_calls, 0);
        }
    }

    #[test]
    fn finish_loss_or_uncertainty_preserves_completed_outcome() {
        for (receipt, expected_reason) in [
            (Receipt::Lost, RecoveryReason::FenceLost),
            (Receipt::Uncertain, RecoveryReason::FinishNotConfirmed),
        ] {
            let mut port = FakePort::new();
            port.finish_receipt = receipt;

            let (execution, writer) = run_fake(
                &mut port,
                shell("printf 'evidence'; exit 0"),
                options(),
                closed_input(),
            );

            let (reason, pre_dispatch, outcome) = recovery_parts(execution);
            assert_eq!(reason, expected_reason);
            assert!(pre_dispatch.is_none());

            let outcome = outcome.expect("original lifecycle outcome");
            assert!(matches!(outcome.kind, OutcomeKind::Completed));
            assert_eq!(outcome.capture.observed_bytes, 8);
            assert_eq!(writer.as_slice(), b"evidence");

            assert_eq!(port.verify_calls, 1);
            assert_eq!(port.finish_calls, 1);
            assert_eq!(port.observed_finishes, 1);

            let summary = port
                .observed_summary
                .as_ref()
                .expect("observed finish evidence");
            assert!(matches!(summary.kind, OutcomeKind::Completed));
            assert_eq!(summary.observed_bytes, 8);
        }
    }

    #[test]
    fn pre_dispatch_finish_loss_or_uncertainty_preserves_error() {
        for (receipt, expected_reason) in [
            (Receipt::Lost, RecoveryReason::FenceLost),
            (Receipt::Uncertain, RecoveryReason::FinishNotConfirmed),
        ] {
            let mut port = FakePort::new();
            port.finish_receipt = receipt;

            let (execution, _) = run_fake(
                &mut port,
                shell("exit 0"),
                invalid_options(),
                closed_input(),
            );

            let (reason, pre_dispatch, outcome) = recovery_parts(execution);
            assert_eq!(reason, expected_reason);
            assert!(matches!(
                pre_dispatch,
                Some(PreDispatchError::InvalidOptions)
            ));
            assert!(outcome.is_none());
            assert_eq!(port.finish_calls, 1);
            assert_eq!(port.before_dispatch_finishes, 1);
            assert_eq!(port.observed_finishes, 0);
        }
    }
}
