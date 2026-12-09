#![cfg(unix)]

use rdc_terminal_capture::{
    control::ControlSnapshot,
    durable::{
        execute_claimed, Completion, DurablePort, Execution, Gate, Observation, Receipt,
        RecoveryReason,
    },
    lifecycle::{InputFrame, OutcomeKind, PreDispatchError, RunOptions},
};
use std::{
    io::{self, Write},
    process::Command,
    sync::{atomic::AtomicBool, mpsc},
};

struct Port {
    gate: Gate,
    observation: Observation,
    finish_receipt: Receipt,
    calls: Vec<&'static str>,
    result: Option<(OutcomeKind, bool, u64)>,
    before: Option<PreDispatchError>,
}
impl Default for Port {
    fn default() -> Self {
        Self {
            gate: Gate::Owned,
            observation: Observation::Continue,
            finish_receipt: Receipt::Applied,
            calls: Vec::new(),
            result: None,
            before: None,
        }
    }
}
impl DurablePort for Port {
    type Fence = u64;
    fn verify_claim(&mut self, fence: &u64) -> Gate {
        assert_eq!(*fence, 190);
        self.calls.push("verify");
        self.gate
    }
    fn observe(&mut self, fence: &u64, _snapshot: ControlSnapshot) -> Observation {
        assert_eq!(*fence, 190);
        self.calls.push("observe");
        self.observation
    }
    fn acknowledge(&mut self, fence: &u64, _seq: u64) -> Receipt {
        assert_eq!(*fence, 190);
        self.calls.push("ack");
        Receipt::Applied
    }
    fn finish(&mut self, fence: &u64, evidence: Completion<'_>) -> Receipt {
        assert_eq!(*fence, 190);
        self.calls.push("finish");
        match evidence {
            Completion::BeforeDispatch(err) => self.before = Some(err),
            Completion::Observed(outcome) => {
                assert!(outcome.unresolved_child.is_none());
                self.result = Some((
                    outcome.kind,
                    outcome.capture.write_failed,
                    outcome.capture.retained_bytes,
                ));
            }
        }
        self.finish_receipt
    }
}
fn fixture(mode: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_lifecycle_fixture"));
    cmd.arg(mode);
    cmd
}
fn run<W: Write>(port: &mut Port, cancel: bool, writer: &mut W) -> Execution {
    let (tx, rx) = mpsc::sync_channel::<InputFrame>(1);
    drop(tx);
    execute_claimed(
        port,
        &190,
        fixture("merged"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(cancel),
        writer,
    )
}
struct BrokenWriter;
impl Write for BrokenWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("synthetic sink failure"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn failed_capture_is_finalized_as_incomplete_evidence() {
    let mut port = Port::default();
    let execution = run(&mut port, false, &mut BrokenWriter);
    match execution {
        Execution::Finalized(outcome) => {
            assert_eq!(outcome.kind, OutcomeKind::Interrupted);
            assert!(outcome.capture.write_failed);
            assert_eq!(outcome.capture.retained_bytes, 0);
        }
        _ => panic!("expected finalized incomplete evidence"),
    }
    assert_eq!(port.result, Some((OutcomeKind::Interrupted, true, 0)));
    assert_eq!(port.calls.iter().filter(|&&s| s == "finish").count(), 1);
}
#[test]
fn already_cancelled_input_never_dispatches() {
    let mut port = Port::default();
    let mut output = Vec::new();
    assert!(matches!(
        run(&mut port, true, &mut output),
        Execution::FinalizedBeforeDispatch(PreDispatchError::CancelledBeforeStart)
    ));
    assert_eq!(port.calls, ["verify", "finish"]);
    assert_eq!(port.before, Some(PreDispatchError::CancelledBeforeStart));
    assert!(output.is_empty());
}
#[test]
fn fence_lost_at_initial_observation_never_finishes() {
    let mut port = Port {
        observation: Observation::Lost,
        ..Port::default()
    };
    let (tx, rx) = mpsc::sync_channel(1);
    tx.send(InputFrame {
        seq: 1,
        bytes: b"fixture".to_vec(),
        close: true,
    })
    .unwrap();
    drop(tx);
    let execution = execute_claimed(
        &mut port,
        &190,
        fixture("echo-input"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(false),
        &mut Vec::new(),
    );
    match execution {
        Execution::Recovery {
            reason: RecoveryReason::FenceLost,
            pre_dispatch: None,
            outcome: Some(outcome),
        } => {
            assert_eq!(outcome.kind, OutcomeKind::Interrupted);
            assert_eq!(outcome.acknowledged_frames, 0);
        }
        _ => panic!("expected recovery without input acknowledgement"),
    }
    assert_eq!(port.calls, ["verify", "observe"]);
}
#[test]
fn uncertain_terminal_commit_retains_exact_original_evidence() {
    let mut port = Port {
        finish_receipt: Receipt::Uncertain,
        ..Port::default()
    };
    let mut output = Vec::new();
    match run(&mut port, false, &mut output) {
        Execution::Recovery {
            reason: RecoveryReason::FinishNotConfirmed,
            pre_dispatch: None,
            outcome: Some(outcome),
        } => {
            assert_eq!(outcome.kind, OutcomeKind::Completed);
            assert_eq!(outcome.capture.retained_bytes, 14);
            assert_eq!(output, b"STDOUT\nSTDERR\n");
        }
        _ => panic!("expected original completion evidence without confirmed commit"),
    }
    assert_eq!(port.calls.iter().filter(|&&s| s == "finish").count(), 1);
}
