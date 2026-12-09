//! Caller-side progress accounting and control observation scheduling.
//!
//! All timestamps and child identifiers are supplied by the caller. This
//! module performs no process management, sleeping, background work, or
//! durable state updates.

use std::cell::Cell;
use std::io::{self, Write};
use std::time::Duration;

pub const CONTROL_INTERVAL: Duration = Duration::from_millis(40);

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ControlDecision {
    Continue,
    Cancel,
    Interrupt,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct StreamProgress {
    pub observed_bytes: u64,
    pub retained_bytes: u64,
    pub truncated: bool,
    pub counter_overflow: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ControlSnapshot {
    pub child_id: u32,
    pub elapsed: Duration,
    pub stream: StreamProgress,
    pub acknowledged_frames: u64,
    pub last_ack: Option<u64>,
}

/// Single-threaded, caller-side byte counters.
///
/// Reads and writes are accumulated independently with saturation. A write
/// total greater than the read total is treated as a caller invariant
/// violation: it sets `counter_overflow` without inventing observed bytes.
#[derive(Default)]
pub struct StreamCounters {
    observed_bytes: Cell<u64>,
    retained_bytes: Cell<u64>,
    counter_overflow: Cell<bool>,
}

impl StreamCounters {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_read(&self, n: usize) {
        if n == 0 {
            return;
        }

        if add_positive(&self.observed_bytes, n) {
            self.counter_overflow.set(true);
        }
    }

    pub fn record_write(&self, n: usize) {
        if n == 0 {
            return;
        }

        let overflowed = add_positive(&self.retained_bytes, n);
        if overflowed || self.retained_bytes.get() > self.observed_bytes.get() {
            self.counter_overflow.set(true);
        }
    }

    pub fn snapshot(&self) -> StreamProgress {
        let observed_bytes = self.observed_bytes.get();
        let retained_bytes = self.retained_bytes.get();

        StreamProgress {
            observed_bytes,
            retained_bytes,
            truncated: observed_bytes > retained_bytes,
            counter_overflow: self.counter_overflow.get(),
        }
    }
}

fn add_positive(cell: &Cell<u64>, n: usize) -> bool {
    let (amount, conversion_overflowed) = match u64::try_from(n) {
        Ok(amount) => (amount, false),
        Err(_) => (u64::MAX, true),
    };

    match cell.get().checked_add(amount) {
        Some(total) => {
            cell.set(total);
            conversion_overflowed
        }
        None => {
            cell.set(u64::MAX);
            true
        }
    }
}

/// A `Write` adapter that records successful bytes written by the caller.
///
/// Each `write` is delegated exactly once and its original result is
/// returned. A successful result is counted only when it is positive and no
/// greater than the supplied buffer length. Errors and invalid lengths are
/// not counted; the existing capture core remains responsible for detecting
/// invalid writes.
///
/// The adapter adds no buffering, never replays a write, and never forces a
/// flush. `flush` delegates exactly once and does not affect the counters.
pub struct ProgressWriter<'a, W: Write> {
    writer: &'a mut W,
    counters: &'a StreamCounters,
}

impl<'a, W: Write> ProgressWriter<'a, W> {
    pub fn new(writer: &'a mut W, counters: &'a StreamCounters) -> Self {
        Self { writer, counters }
    }
}

impl<'a, W: Write> Write for ProgressWriter<'a, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let result = self.writer.write(buf);

        if let Ok(written) = &result {
            if *written > 0 && *written <= buf.len() {
                self.counters.record_write(*written);
            }
        }

        result
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

/// Schedules caller-side control observations without clocks or sleeping.
///
/// The first observation is immediate. Later observations are due only when
/// the caller-supplied elapsed time is at least `CONTROL_INTERVAL` beyond the
/// elapsed value at the last actual observation. Skipped intervals do not
/// produce catch-up callbacks, and backwards elapsed values are ignored.
///
/// `observer` must be bounded and non-panicking. Returning `Cancel` or
/// `Interrupt` permanently stops future callbacks. The decision is only
/// returned to the caller; this type does not execute it or persist status.
pub struct ControlPulse<O>
where
    O: FnMut(ControlSnapshot) -> ControlDecision,
{
    observer: O,
    last_observation: Option<Duration>,
    stopped: bool,
}

impl<O> ControlPulse<O>
where
    O: FnMut(ControlSnapshot) -> ControlDecision,
{
    pub fn new(observer: O) -> Self {
        Self {
            observer,
            last_observation: None,
            stopped: false,
        }
    }

    pub fn observe_if_due(&mut self, snapshot: ControlSnapshot) -> Option<ControlDecision> {
        if self.stopped {
            return None;
        }

        let due = match self.last_observation {
            None => true,
            Some(last) => snapshot
                .elapsed
                .checked_sub(last)
                .is_some_and(|delta| delta >= CONTROL_INTERVAL),
        };

        if !due {
            return None;
        }

        self.last_observation = Some(snapshot.elapsed);
        let decision = (self.observer)(snapshot);

        if matches!(
            decision,
            ControlDecision::Cancel | ControlDecision::Interrupt
        ) {
            self.stopped = true;
        }

        Some(decision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot_at(elapsed: Duration) -> ControlSnapshot {
        ControlSnapshot {
            child_id: 7,
            elapsed,
            stream: StreamProgress::default(),
            acknowledged_frames: 0,
            last_ack: None,
        }
    }

    #[test]
    fn first_observation_is_immediate_and_receives_the_snapshot() {
        let expected = ControlSnapshot {
            child_id: 42,
            elapsed: Duration::from_millis(7),
            stream: StreamProgress {
                observed_bytes: 9,
                retained_bytes: 4,
                truncated: true,
                counter_overflow: false,
            },
            acknowledged_frames: 2,
            last_ack: Some(2),
        };
        let mut seen = None;

        {
            let mut pulse = ControlPulse::new(|snapshot| {
                seen = Some(snapshot);
                ControlDecision::Continue
            });

            assert_eq!(
                pulse.observe_if_due(expected),
                Some(ControlDecision::Continue)
            );
        }

        assert_eq!(seen, Some(expected));
    }

    #[test]
    fn observations_are_rate_limited() {
        let mut pulse = ControlPulse::new(|_| ControlDecision::Continue);

        assert_eq!(
            pulse.observe_if_due(snapshot_at(Duration::from_millis(10))),
            Some(ControlDecision::Continue)
        );
        assert_eq!(
            pulse.observe_if_due(snapshot_at(Duration::from_millis(49))),
            None
        );
        assert_eq!(
            pulse.observe_if_due(snapshot_at(Duration::from_millis(50))),
            Some(ControlDecision::Continue)
        );
    }

    #[test]
    fn skipped_intervals_do_not_cause_catch_up_callbacks() {
        let mut calls = 0;

        {
            let mut pulse = ControlPulse::new(|_| {
                calls += 1;
                ControlDecision::Continue
            });

            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::ZERO)),
                Some(ControlDecision::Continue)
            );
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::from_millis(1_000))),
                Some(ControlDecision::Continue)
            );
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::from_millis(1_039))),
                None
            );
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::from_millis(1_040))),
                Some(ControlDecision::Continue)
            );
        }

        assert_eq!(calls, 3);
    }

    #[test]
    fn backwards_elapsed_does_not_trigger_callbacks() {
        let mut calls = 0;

        {
            let mut pulse = ControlPulse::new(|_| {
                calls += 1;
                ControlDecision::Continue
            });

            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::from_secs(1))),
                Some(ControlDecision::Continue)
            );
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::from_secs(2))),
                Some(ControlDecision::Continue)
            );
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::from_millis(1_500))),
                None
            );
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::from_millis(2_039))),
                None
            );
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::from_millis(2_040))),
                Some(ControlDecision::Continue)
            );
        }

        assert_eq!(calls, 3);
    }

    #[test]
    fn duration_max_is_handled_without_extra_callbacks() {
        let mut calls = 0;

        {
            let mut pulse = ControlPulse::new(|_| {
                calls += 1;
                ControlDecision::Continue
            });

            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::ZERO)),
                Some(ControlDecision::Continue)
            );
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::MAX)),
                Some(ControlDecision::Continue)
            );
            assert_eq!(pulse.observe_if_due(snapshot_at(Duration::MAX)), None);
            assert_eq!(
                pulse.observe_if_due(snapshot_at(Duration::MAX - Duration::from_nanos(1))),
                None
            );
        }

        assert_eq!(calls, 2);
    }

    #[test]
    fn terminal_decisions_latch() {
        for terminal in [ControlDecision::Cancel, ControlDecision::Interrupt] {
            let mut calls = 0;

            {
                let mut pulse = ControlPulse::new(|_| {
                    calls += 1;
                    terminal
                });

                assert_eq!(
                    pulse.observe_if_due(snapshot_at(Duration::ZERO)),
                    Some(terminal)
                );

                for elapsed in [
                    Duration::from_millis(40),
                    Duration::from_secs(1),
                    Duration::MAX,
                ] {
                    assert_eq!(pulse.observe_if_due(snapshot_at(elapsed)), None);
                }
            }

            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn counters_track_exact_positive_byte_counts() {
        let counters = StreamCounters::new();

        counters.record_read(0);
        counters.record_write(0);
        assert_eq!(counters.snapshot(), StreamProgress::default());

        counters.record_read(10);
        counters.record_write(4);
        counters.record_write(6);
        counters.record_write(0);

        assert_eq!(
            counters.snapshot(),
            StreamProgress {
                observed_bytes: 10,
                retained_bytes: 10,
                truncated: false,
                counter_overflow: false,
            }
        );
    }

    #[test]
    fn counters_report_truncation_from_stable_totals() {
        let counters = StreamCounters::new();
        counters.record_read(4_096);
        counters.record_write(1_024);

        assert_eq!(
            counters.snapshot(),
            StreamProgress {
                observed_bytes: 4_096,
                retained_bytes: 1_024,
                truncated: true,
                counter_overflow: false,
            }
        );
    }

    #[test]
    fn counters_flag_writes_beyond_observed_without_inventing_reads() {
        let counters = StreamCounters::new();
        counters.record_read(4);
        counters.record_write(5);

        assert_eq!(
            counters.snapshot(),
            StreamProgress {
                observed_bytes: 4,
                retained_bytes: 5,
                truncated: false,
                counter_overflow: true,
            }
        );
    }

    #[test]
    fn counters_saturate_and_latch_overflow() {
        let exact = StreamCounters::new();
        exact.observed_bytes.set(u64::MAX - 5);
        exact.record_read(5);
        assert_eq!(exact.observed_bytes.get(), u64::MAX);
        assert!(!exact.counter_overflow.get());

        let read_overflow = StreamCounters::new();
        read_overflow.observed_bytes.set(u64::MAX - 1);
        read_overflow.record_read(5);
        assert_eq!(read_overflow.observed_bytes.get(), u64::MAX);
        assert!(read_overflow.snapshot().counter_overflow);

        let write_overflow = StreamCounters::new();
        write_overflow.observed_bytes.set(u64::MAX);
        write_overflow.retained_bytes.set(u64::MAX - 1);
        write_overflow.record_write(5);
        assert_eq!(write_overflow.retained_bytes.get(), u64::MAX);
        assert!(write_overflow.snapshot().counter_overflow);
    }

    struct TestWriter {
        bytes: Vec<u8>,
        max_write: usize,
        write_calls: usize,
        flush_calls: usize,
        fail_writes: bool,
        fail_flushes: bool,
        invalid_length: bool,
    }

    impl Default for TestWriter {
        fn default() -> Self {
            Self {
                bytes: Vec::new(),
                max_write: usize::MAX,
                write_calls: 0,
                flush_calls: 0,
                fail_writes: false,
                fail_flushes: false,
                invalid_length: false,
            }
        }
    }

    impl Write for TestWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.write_calls += 1;

            if self.fail_writes {
                return Err(io::Error::other("write failed"));
            }

            if self.invalid_length {
                return Ok(buf.len().saturating_add(1));
            }

            let count = self.max_write.min(buf.len());
            self.bytes.extend_from_slice(&buf[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;

            if self.fail_flushes {
                Err(io::Error::other("flush failed"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn progress_writer_counts_partial_success_and_delegates_flush() {
        let counters = StreamCounters::new();
        counters.record_read(8);
        let mut writer = TestWriter {
            max_write: 3,
            ..TestWriter::default()
        };

        {
            let mut progress = ProgressWriter::new(&mut writer, &counters);
            assert_eq!(progress.write(&[1, 2, 3, 4, 5]).unwrap(), 3);
            progress.flush().unwrap();
        }

        assert_eq!(writer.write_calls, 1);
        assert_eq!(writer.flush_calls, 1);
        assert_eq!(writer.bytes.as_slice(), &[1, 2, 3]);
        assert_eq!(
            counters.snapshot(),
            StreamProgress {
                observed_bytes: 8,
                retained_bytes: 3,
                truncated: true,
                counter_overflow: false,
            }
        );
    }

    #[test]
    fn progress_writer_returns_invalid_lengths_without_counting() {
        let counters = StreamCounters::new();
        counters.record_read(3);
        let mut writer = TestWriter {
            invalid_length: true,
            ..TestWriter::default()
        };

        {
            let mut progress = ProgressWriter::new(&mut writer, &counters);
            assert_eq!(progress.write(&[1, 2, 3]).unwrap(), 4);
        }

        assert_eq!(writer.write_calls, 1);
        assert_eq!(writer.flush_calls, 0);
        assert_eq!(
            counters.snapshot(),
            StreamProgress {
                observed_bytes: 3,
                retained_bytes: 0,
                truncated: true,
                counter_overflow: false,
            }
        );
    }

    #[test]
    fn progress_writer_does_not_count_zero_length_success() {
        let counters = StreamCounters::new();
        counters.record_read(1);
        let mut writer = TestWriter {
            max_write: 0,
            ..TestWriter::default()
        };

        {
            let mut progress = ProgressWriter::new(&mut writer, &counters);
            assert_eq!(progress.write(&[7]).unwrap(), 0);
        }

        assert_eq!(writer.write_calls, 1);
        assert_eq!(writer.flush_calls, 0);
        assert_eq!(counters.snapshot().retained_bytes, 0);
    }

    #[test]
    fn progress_writer_returns_errors_without_counting() {
        let counters = StreamCounters::new();
        counters.record_read(2);
        let mut writer = TestWriter {
            fail_writes: true,
            fail_flushes: true,
            ..TestWriter::default()
        };

        {
            let mut progress = ProgressWriter::new(&mut writer, &counters);

            let write_error = progress.write(&[1, 2]).unwrap_err();
            assert_eq!(write_error.kind(), io::ErrorKind::Other);
            assert_eq!(write_error.to_string(), "write failed");

            let flush_error = progress.flush().unwrap_err();
            assert_eq!(flush_error.kind(), io::ErrorKind::Other);
            assert_eq!(flush_error.to_string(), "flush failed");
        }

        assert_eq!(writer.write_calls, 1);
        assert_eq!(writer.flush_calls, 1);
        assert_eq!(
            counters.snapshot(),
            StreamProgress {
                observed_bytes: 2,
                retained_bytes: 0,
                truncated: true,
                counter_overflow: false,
            }
        );
    }
}
