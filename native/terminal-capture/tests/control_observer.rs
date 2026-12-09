#![cfg(unix)]

use rdc_terminal_capture::{
    control::{ControlDecision, ControlPulse, ControlSnapshot, CONTROL_INTERVAL},
    lifecycle::{run_owned_observed, InputFrame, OutcomeKind, RunOptions},
};
use std::{
    process::Command,
    sync::{atomic::AtomicBool, mpsc},
    time::Duration,
};

fn fixture(mode: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lifecycle_fixture"));
    command.arg(mode);
    command
}

#[test]
fn observed_short_job_publishes_initial_owned_child_and_exact_result() {
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let mut output = Vec::new();
    let mut snapshots = Vec::new();
    let result = run_owned_observed(
        fixture("merged"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(false),
        &mut output,
        |_| true,
        ControlPulse::new(|snapshot: ControlSnapshot| {
            snapshots.push(snapshot);
            ControlDecision::Continue
        }),
    )
    .unwrap();
    assert_eq!(result.kind, OutcomeKind::Completed);
    assert_eq!(output, b"STDOUT\nSTDERR\n");
    assert!(result.capture.eof);
    assert_eq!(result.capture.retained_bytes, output.len() as u64);
    assert!(result.unresolved_child.is_none());
    let initial = snapshots.first().expect("initial pulse");
    assert!(initial.child_id > 0);
    assert_eq!(initial.stream.observed_bytes, 0);
    assert_eq!(initial.stream.retained_bytes, 0);
    assert_eq!(initial.acknowledged_frames, 0);
    assert_eq!(initial.last_ack, None);
}

#[test]
fn durable_control_observes_retained_output_and_cancels_original_child() {
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let mut output = Vec::new();
    let mut snapshots = Vec::new();
    let result = run_owned_observed(
        fixture("long"),
        RunOptions {
            max_retained: 3,
            ..RunOptions::default()
        },
        rx,
        &AtomicBool::new(false),
        &mut output,
        |_| true,
        ControlPulse::new(|snapshot: ControlSnapshot| {
            snapshots.push(snapshot);
            if snapshot.stream.observed_bytes >= b"STARTED\n".len() as u64 {
                ControlDecision::Cancel
            } else {
                ControlDecision::Continue
            }
        }),
    )
    .unwrap();
    assert_eq!(result.kind, OutcomeKind::Cancelled, "{result:?}");
    assert!(result.exit_status.is_some());
    assert!(result.unresolved_child.is_none());
    assert_eq!(output, b"STA");
    assert!(result.capture.truncated);
    let final_pulse = snapshots.last().unwrap();
    assert_eq!(final_pulse.stream.observed_bytes, 8);
    assert_eq!(final_pulse.stream.retained_bytes, 3);
    assert!(final_pulse.stream.truncated);
    assert!(snapshots.len() >= 2);
    for pair in snapshots.windows(2) {
        assert!(pair[1].elapsed - pair[0].elapsed >= CONTROL_INTERVAL);
        assert_eq!(pair[0].child_id, pair[1].child_id);
    }
}

#[test]
fn interrupted_initial_control_never_delivers_pending_input() {
    let (tx, rx) = mpsc::sync_channel(1);
    tx.send(InputFrame {
        seq: 1,
        bytes: b"MUST-NOT-DELIVER".to_vec(),
        close: true,
    })
    .unwrap();
    drop(tx);
    let mut output = Vec::new();
    let mut acks = Vec::new();
    let mut pulses = 0;
    let result = run_owned_observed(
        fixture("echo-input"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(false),
        &mut output,
        |seq| {
            acks.push(seq);
            true
        },
        ControlPulse::new(|_: ControlSnapshot| {
            pulses += 1;
            ControlDecision::Interrupt
        }),
    )
    .unwrap();
    assert_eq!(result.kind, OutcomeKind::Interrupted, "{result:?}");
    assert!(result.unresolved_child.is_none());
    assert!(acks.is_empty());
    assert!(output.is_empty());
    assert_eq!(pulses, 1);
}

#[test]
fn predispatch_cancel_does_not_publish_a_child_observation() {
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let mut output = Vec::new();
    let mut pulses = 0;
    let result = run_owned_observed(
        fixture("merged"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(true),
        &mut output,
        |_| true,
        ControlPulse::new(|_: ControlSnapshot| {
            pulses += 1;
            ControlDecision::Continue
        }),
    );
    assert!(matches!(
        result,
        Err(rdc_terminal_capture::lifecycle::PreDispatchError::CancelledBeforeStart)
    ));
    assert_eq!(pulses, 0);
    assert!(output.is_empty());
}

#[test]
fn silent_child_remains_observable_until_control_interrupt() {
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let mut output = Vec::new();
    let mut snapshots = Vec::new();
    let result = run_owned_observed(
        fixture("blocked-input"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(false),
        &mut output,
        |_| true,
        ControlPulse::new(|snapshot: ControlSnapshot| {
            snapshots.push(snapshot);
            if snapshot.elapsed >= Duration::from_millis(80) {
                ControlDecision::Interrupt
            } else {
                ControlDecision::Continue
            }
        }),
    )
    .unwrap();
    assert_eq!(result.kind, OutcomeKind::Interrupted);
    assert!(result.unresolved_child.is_none());
    assert!(output.is_empty());
    assert!(snapshots.len() >= 2);
    assert!(snapshots
        .iter()
        .all(|snapshot| snapshot.stream.retained_bytes == 0));
}
