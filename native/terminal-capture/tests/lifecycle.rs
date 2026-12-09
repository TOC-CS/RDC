#![cfg(unix)]
use rdc_terminal_capture::lifecycle::{
    run_owned, InputFrame, OutcomeKind, PreDispatchError, RunOptions, MAX_INPUT_FRAME,
};
use std::{
    io::{self, Write},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

fn fixture(mode: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_lifecycle_fixture"));
    cmd.arg(mode);
    cmd
}
fn frame(seq: u64, bytes: &[u8], close: bool) -> InputFrame {
    InputFrame {
        seq,
        bytes: bytes.to_vec(),
        close,
    }
}
fn run(
    mode: &str,
    frames: Vec<InputFrame>,
    options: RunOptions,
    ack_ok: bool,
) -> (
    rdc_terminal_capture::lifecycle::RunOutcome,
    Vec<u8>,
    Vec<u64>,
) {
    let (tx, rx) = mpsc::sync_channel(frames.len().max(1));
    for f in frames {
        tx.send(f).unwrap();
    }
    drop(tx);
    let mut bytes = Vec::new();
    let mut acks = Vec::new();
    let result = run_owned(
        fixture(mode),
        options,
        rx,
        &AtomicBool::new(false),
        &mut bytes,
        |seq| {
            if ack_ok {
                acks.push(seq);
            }
            ack_ok
        },
    )
    .unwrap();
    assert!(result.unresolved_child.is_none(), "{result:?}");
    assert!(result.exit_status.is_some());
    (result, bytes, acks)
}

#[test]
fn merged_output_and_nonzero() {
    let (r, b, a) = run("merged", vec![], RunOptions::default(), true);
    assert_eq!(r.kind, OutcomeKind::Completed);
    assert!(r.capture.eof);
    assert_eq!(b, b"STDOUT\nSTDERR\n");
    assert_eq!(r.capture.observed_bytes, b.len() as u64);
    assert!(a.is_empty());
    let (r, b, _) = run("nonzero", vec![], RunOptions::default(), true);
    assert_eq!(r.kind, OutcomeKind::NonzeroExit);
    assert_eq!(r.exit_status.unwrap().code(), Some(7));
    assert_eq!(b, b"EXIT-7\n");
}
#[test]
fn bounded_output_drains_large_stream() {
    let options = RunOptions {
        max_retained: 65537,
        ..RunOptions::default()
    };
    let (r, b, _) = run("large", vec![], options, true);
    assert_eq!(r.kind, OutcomeKind::Completed);
    assert_eq!(r.capture.observed_bytes, 129 * 8192);
    assert_eq!(r.capture.retained_bytes, 65537);
    assert!(r.capture.truncated);
    assert_eq!(b, vec![b'X'; 65537]);
    assert!(r.capture.eof);
}
#[test]
fn ordered_input_and_close() {
    let (r, b, a) = run(
        "echo-input",
        vec![frame(3, b"INPUT-A", false), frame(9, b"-B\n", true)],
        RunOptions::default(),
        true,
    );
    assert_eq!(r.kind, OutcomeKind::Completed);
    assert_eq!(b, b"INPUT-A-B\n");
    assert_eq!(a, vec![3, 9]);
    assert_eq!(r.acknowledged_frames, 2);
    assert_eq!(r.last_ack, Some(9));
}
#[test]
fn duplicate_and_oversized_input_fail_closed() {
    let (r, b, a) = run(
        "echo-input",
        vec![frame(1, b"A", false), frame(1, b"B", true)],
        RunOptions::default(),
        true,
    );
    assert_eq!(r.kind, OutcomeKind::Interrupted);
    assert!(r.input_failed);
    assert_eq!(b, b"A");
    assert_eq!(a, vec![1]);
    let (r, b, a) = run(
        "echo-input",
        vec![frame(1, &vec![b'X'; MAX_INPUT_FRAME + 1], true)],
        RunOptions::default(),
        true,
    );
    assert_eq!(r.kind, OutcomeKind::Interrupted);
    assert!(r.input_failed);
    assert!(a.is_empty());
    assert!(b.is_empty());
}
#[test]
fn failed_ack_never_replays_or_advances() {
    let (r, b, a) = run(
        "echo-input",
        vec![frame(1, b"A", false), frame(2, b"B", true)],
        RunOptions::default(),
        false,
    );
    assert_eq!(r.kind, OutcomeKind::Interrupted);
    assert!(r.input_failed);
    assert_eq!(r.acknowledged_frames, 0);
    assert!(a.is_empty());
    assert_eq!(b, b"A");
}
#[test]
fn extra_input_after_close_is_incomplete() {
    let (r, b, a) = run(
        "echo-input",
        vec![frame(1, b"A", true), frame(2, b"B", true)],
        RunOptions::default(),
        true,
    );
    assert_eq!(r.kind, OutcomeKind::Interrupted);
    assert!(r.input_failed);
    assert_eq!(b, b"A");
    assert_eq!(a, vec![1]);
}
#[test]
fn timeout_reaps_owned_child() {
    let opts = RunOptions {
        timeout: Duration::from_millis(150),
        ..RunOptions::default()
    };
    let (r, _, _) = run("long", vec![], opts, true);
    assert_eq!(r.kind, OutcomeKind::TimedOut);
}
#[test]
fn cancellation_still_works_with_blocked_input() {
    let (tx, rx) = mpsc::sync_channel(2);
    tx.send(frame(1, &vec![b'X'; MAX_INPUT_FRAME], false))
        .unwrap();
    tx.send(frame(2, &vec![b'Y'; MAX_INPUT_FRAME], false))
        .unwrap();
    drop(tx);
    let flag = AtomicBool::new(false);
    let mut bytes = Vec::new();
    let mut acks = Vec::new();
    let r = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::Release);
        });
        run_owned(
            fixture("blocked-input"),
            RunOptions::default(),
            rx,
            &flag,
            &mut bytes,
            |seq| {
                acks.push(seq);
                true
            },
        )
        .unwrap()
    });
    assert_eq!(r.kind, OutcomeKind::Cancelled);
    assert!(r.unresolved_child.is_none());
    assert!(r.exit_status.is_some());
    assert!(r.input_failed);
    assert!(
        acks.len() < 2,
        "both frames unexpectedly accepted without reader"
    );
    assert_eq!(r.acknowledged_frames, acks.len() as u64);
}
#[test]
fn delayed_input_is_delivered_while_running() {
    let (tx, rx) = mpsc::sync_channel(1);
    let mut bytes = Vec::new();
    let mut acks = Vec::new();
    let flag = AtomicBool::new(false);
    let r = thread::scope(|s| {
        s.spawn(move || {
            thread::sleep(Duration::from_millis(30));
            tx.send(frame(1, b"FIRST", false)).unwrap();
            thread::sleep(Duration::from_millis(30));
            tx.send(frame(2, b"-LAST\n", true)).unwrap();
        });
        run_owned(
            fixture("echo-input"),
            RunOptions::default(),
            rx,
            &flag,
            &mut bytes,
            |seq| {
                acks.push(seq);
                true
            },
        )
        .unwrap()
    });
    assert_eq!(r.kind, OutcomeKind::Completed);
    assert_eq!(bytes, b"FIRST-LAST\n");
    assert_eq!(acks, vec![1, 2]);
}
#[test]
fn eof_first_still_waits_for_exit() {
    let started = Instant::now();
    let (r, b, _) = run("eof-first", vec![], RunOptions::default(), true);
    assert_eq!(r.kind, OutcomeKind::Completed);
    assert!(r.capture.eof);
    assert!(b.is_empty());
    assert!(started.elapsed() >= Duration::from_millis(130));
}
#[test]
fn inherited_output_never_manufactures_eof() {
    let opts = RunOptions {
        drain_grace: Duration::from_millis(40),
        ..RunOptions::default()
    };
    let (r, _, _) = run("inherited-output", vec![], opts, true);
    assert_eq!(r.kind, OutcomeKind::Interrupted);
    assert!(!r.capture.eof);
    assert!(r.capture.read_failed);
    // The fixed descendant exits naturally. The component cannot claim its cleanup.
    thread::sleep(Duration::from_millis(450));
}
#[test]
fn sink_failure_drains_and_does_not_claim_success() {
    struct Failed;
    impl Write for Failed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::Other.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let r = run_owned(
        fixture("large"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(false),
        &mut Failed,
        |_| true,
    )
    .unwrap();
    assert_eq!(r.kind, OutcomeKind::Interrupted);
    assert!(r.capture.eof);
    assert!(r.capture.write_failed);
    assert_eq!(r.capture.observed_bytes, 129 * 8192);
    assert_eq!(r.capture.retained_bytes, 0);
    assert!(r.exit_status.unwrap().success());
}
#[test]
fn pre_dispatch_errors_are_distinct() {
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let r = run_owned(
        fixture("merged"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(true),
        &mut Vec::new(),
        |_| true,
    );
    assert_eq!(r.unwrap_err(), PreDispatchError::CancelledBeforeStart);
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let r = run_owned(
        Command::new("/nonexistent/rdc-synthetic-program"),
        RunOptions::default(),
        rx,
        &AtomicBool::new(false),
        &mut Vec::new(),
        |_| true,
    );
    assert!(matches!(r, Err(PreDispatchError::Spawn(_))));
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let opts = RunOptions {
        timeout: Duration::ZERO,
        ..RunOptions::default()
    };
    assert_eq!(
        run_owned(
            fixture("merged"),
            opts,
            rx,
            &AtomicBool::new(false),
            &mut Vec::new(),
            |_| true
        )
        .unwrap_err(),
        PreDispatchError::InvalidOptions
    );
}
