#![forbid(unsafe_code)]

//! Bounded stream capture over caller-provided readers and writers.
//!
//! The capture buffer has a fixed size and is independent of the retention
//! limit. No process, filesystem, network, environment, or permission APIs are
//! used.

pub mod control;

#[cfg(unix)]
pub mod durable;

#[cfg(unix)]
pub mod lifecycle;

use std::io::ErrorKind;

const BUFFER_SIZE: usize = 64 * 1024;
const MAX_CONSECUTIVE_INTERRUPTS: u32 = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureReport {
    pub observed_bytes: u64,
    pub retained_bytes: u64,
    pub truncated: bool,
    pub eof: bool,
    pub read_failed: bool,
    pub write_failed: bool,
    pub counter_overflow: bool,
}

/// Streams `reader` to EOF, writing at most `max_retained` bytes to `writer`.
///
/// `observed_bytes` counts bytes successfully returned by the reader.
/// `retained_bytes` counts bytes positively acknowledged by the writer.
/// Writer failure stops further writes but does not stop draining the reader.
pub fn capture<R: std::io::Read, W: std::io::Write>(
    reader: &mut R,
    writer: &mut W,
    max_retained: u64,
) -> CaptureReport {
    let mut report = CaptureReport {
        observed_bytes: 0,
        retained_bytes: 0,
        truncated: false,
        eof: false,
        read_failed: false,
        write_failed: false,
        counter_overflow: false,
    };

    let mut buffer = [0u8; BUFFER_SIZE];
    let mut writer_healthy = true;
    let mut has_unretained_bytes = false;
    let mut read_interrupt_retries = 0u32;
    let mut write_interrupt_retries = 0u32;

    loop {
        match reader.read(&mut buffer) {
            Ok(0) => {
                report.eof = true;
                break;
            }
            Ok(read_len) => {
                read_interrupt_retries = 0;

                // A Read implementation must never report more bytes than fit
                // in the supplied buffer. Do not slice or count using an
                // impossible length.
                if read_len > buffer.len() {
                    report.read_failed = true;
                    break;
                }

                add_to_counter(
                    &mut report.observed_bytes,
                    read_len as u64,
                    &mut report.counter_overflow,
                );

                if !writer_healthy {
                    has_unretained_bytes = true;
                    continue;
                }

                let remaining_retention = max_retained.saturating_sub(report.retained_bytes);
                let retain_len = if remaining_retention >= read_len as u64 {
                    read_len
                } else {
                    // The condition proves this value is smaller than
                    // read_len, which is at most BUFFER_SIZE.
                    remaining_retention as usize
                };

                if retain_len < read_len {
                    has_unretained_bytes = true;
                }

                let mut offset = 0usize;
                while offset < retain_len {
                    match writer.write(&buffer[offset..retain_len]) {
                        Ok(0) => {
                            report.write_failed = true;
                            writer_healthy = false;
                            has_unretained_bytes = true;
                            break;
                        }
                        Ok(written_len) => {
                            let supplied_len = retain_len - offset;

                            // A Write implementation must never acknowledge
                            // more bytes than were supplied. The reported
                            // length cannot be used to advance the offset or
                            // update retained_bytes.
                            if written_len > supplied_len {
                                report.write_failed = true;
                                writer_healthy = false;
                                has_unretained_bytes = true;
                                break;
                            }

                            write_interrupt_retries = 0;
                            add_to_counter(
                                &mut report.retained_bytes,
                                written_len as u64,
                                &mut report.counter_overflow,
                            );
                            offset += written_len;
                        }
                        Err(error) if error.kind() == ErrorKind::Interrupted => {
                            if retry_interrupted(&mut write_interrupt_retries) {
                                continue;
                            }
                            report.write_failed = true;
                            writer_healthy = false;
                            has_unretained_bytes = true;
                            break;
                        }
                        Err(_) => {
                            report.write_failed = true;
                            writer_healthy = false;
                            has_unretained_bytes = true;
                            break;
                        }
                    }
                }

                if offset < retain_len {
                    has_unretained_bytes = true;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {
                if retry_interrupted(&mut read_interrupt_retries) {
                    continue;
                }
                report.read_failed = true;
                break;
            }
            Err(_) => {
                report.read_failed = true;
                break;
            }
        }
    }

    if writer_healthy {
        let mut flush_interrupt_retries = 0u32;
        loop {
            match writer.flush() {
                Ok(()) => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => {
                    if retry_interrupted(&mut flush_interrupt_retries) {
                        continue;
                    }
                    report.write_failed = true;
                    break;
                }
                Err(_) => {
                    report.write_failed = true;
                    break;
                }
            }
        }
    }

    report.truncated = has_unretained_bytes || report.observed_bytes > report.retained_bytes;
    report
}

fn add_to_counter(counter: &mut u64, amount: u64, overflow: &mut bool) {
    match counter.checked_add(amount) {
        Some(updated) => *counter = updated,
        None => {
            *counter = u64::MAX;
            *overflow = true;
        }
    }
}

fn retry_interrupted(retries: &mut u32) -> bool {
    if *retries < MAX_CONSECUTIVE_INTERRUPTS {
        *retries += 1;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{add_to_counter, capture, CaptureReport, MAX_CONSECUTIVE_INTERRUPTS};
    use std::io::{self, Cursor, ErrorKind, Read, Write};

    fn expected_report(
        observed_bytes: u64,
        retained_bytes: u64,
        truncated: bool,
        eof: bool,
        read_failed: bool,
        write_failed: bool,
    ) -> CaptureReport {
        CaptureReport {
            observed_bytes,
            retained_bytes,
            truncated,
            eof,
            read_failed,
            write_failed,
            counter_overflow: false,
        }
    }

    struct ShortReader {
        inner: Cursor<Vec<u8>>,
        max_chunk: usize,
    }

    impl Read for ShortReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let limit = self.max_chunk.min(buf.len());
            self.inner.read(&mut buf[..limit])
        }
    }

    struct ShortWriter {
        data: Vec<u8>,
        max_chunk: usize,
        write_calls: usize,
        flush_calls: usize,
    }

    impl Write for ShortWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.write_calls += 1;
            let count = self.max_chunk.min(buf.len());
            self.data.extend_from_slice(&buf[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;
            Ok(())
        }
    }

    struct ZeroWriter {
        write_calls: usize,
        flush_calls: usize,
    }

    impl Write for ZeroWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            self.write_calls += 1;
            Ok(0)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;
            Ok(())
        }
    }

    struct FailAfterWriter {
        data: Vec<u8>,
        max_chunk: usize,
        fail_after: usize,
        write_calls: usize,
        flush_calls: usize,
    }

    impl Write for FailAfterWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.write_calls += 1;

            if self.data.len() >= self.fail_after {
                return Err(io::Error::other("injected write failure"));
            }

            let until_failure = self.fail_after - self.data.len();
            let count = buf.len().min(self.max_chunk).min(until_failure);
            self.data.extend_from_slice(&buf[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;
            Ok(())
        }
    }

    struct FlushFailureWriter {
        data: Vec<u8>,
        flush_calls: usize,
    }

    impl Write for FlushFailureWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.data.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;
            Err(io::Error::other("injected flush failure"))
        }
    }

    struct ReadFailureAfterData {
        data: Vec<u8>,
        position: usize,
        max_chunk: usize,
    }

    impl Read for ReadFailureAfterData {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.position == self.data.len() {
                return Err(io::Error::other("injected read failure"));
            }

            let count = (self.data.len() - self.position)
                .min(self.max_chunk)
                .min(buf.len());
            let end = self.position + count;
            buf[..count].copy_from_slice(&self.data[self.position..end]);
            self.position = end;
            Ok(count)
        }
    }

    struct InterruptThenReader {
        data: Vec<u8>,
        position: usize,
        interrupts_remaining: usize,
        max_chunk: usize,
    }

    impl Read for InterruptThenReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.interrupts_remaining > 0 {
                self.interrupts_remaining -= 1;
                return Err(io::Error::from(ErrorKind::Interrupted));
            }

            if self.position == self.data.len() {
                return Ok(0);
            }

            let count = (self.data.len() - self.position)
                .min(self.max_chunk)
                .min(buf.len());
            let end = self.position + count;
            buf[..count].copy_from_slice(&self.data[self.position..end]);
            self.position = end;
            Ok(count)
        }
    }

    struct InterruptThenWriter {
        data: Vec<u8>,
        interrupts_remaining: usize,
        max_chunk: usize,
        write_calls: usize,
        flush_calls: usize,
    }

    impl Write for InterruptThenWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.write_calls += 1;

            if self.interrupts_remaining > 0 {
                self.interrupts_remaining -= 1;
                return Err(io::Error::from(ErrorKind::Interrupted));
            }

            let count = self.max_chunk.min(buf.len());
            self.data.extend_from_slice(&buf[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;
            Ok(())
        }
    }

    struct AlwaysInterruptedReader {
        read_calls: usize,
    }

    impl Read for AlwaysInterruptedReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            self.read_calls += 1;
            Err(io::Error::from(ErrorKind::Interrupted))
        }
    }

    struct AlwaysInterruptedWriter {
        write_calls: usize,
        flush_calls: usize,
    }

    impl Write for AlwaysInterruptedWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            self.write_calls += 1;
            Err(io::Error::from(ErrorKind::Interrupted))
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;
            Ok(())
        }
    }

    struct InvalidLengthAfterDataReader {
        data: Vec<u8>,
        position: usize,
        max_chunk: usize,
        invalid_calls: usize,
    }

    impl Read for InvalidLengthAfterDataReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.position < self.data.len() {
                let count = (self.data.len() - self.position)
                    .min(self.max_chunk)
                    .min(buf.len());
                let end = self.position + count;
                buf[..count].copy_from_slice(&self.data[self.position..end]);
                self.position = end;
                Ok(count)
            } else {
                self.invalid_calls += 1;
                Ok(buf.len() + 1)
            }
        }
    }

    struct InvalidLengthAfterFirstWrite {
        data: Vec<u8>,
        write_calls: usize,
        flush_calls: usize,
    }

    impl Write for InvalidLengthAfterFirstWrite {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.write_calls += 1;

            if self.write_calls == 1 {
                let count = 3.min(buf.len());
                self.data.extend_from_slice(&buf[..count]);
                Ok(count)
            } else {
                Ok(buf.len() + 1)
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;
            Ok(())
        }
    }

    #[test]
    fn exact_output_within_limit() {
        let input = b"exact bounded output\nwith binary-safe bytes\0".to_vec();
        let len = input.len() as u64;
        let mut reader = Cursor::new(input.clone());
        let mut writer: Vec<u8> = Vec::new();

        let report = capture(&mut reader, &mut writer, len);

        assert_eq!(writer.as_slice(), input.as_slice());
        assert_eq!(report, expected_report(len, len, false, true, false, false));
    }

    #[test]
    fn empty_input_is_complete_at_zero_cap() {
        let mut reader = Cursor::new(Vec::<u8>::new());
        let mut writer: Vec<u8> = Vec::new();

        let report = capture(&mut reader, &mut writer, 0);

        assert!(writer.is_empty());
        assert_eq!(report, expected_report(0, 0, false, true, false, false));
    }

    #[test]
    fn zero_retention_limit_still_drains_to_eof() {
        let input = vec![0x5au8; 128];
        let mut reader = Cursor::new(input);
        let mut writer: Vec<u8> = Vec::new();

        let report = capture(&mut reader, &mut writer, 0);

        assert!(writer.is_empty());
        assert_eq!(reader.position(), 128);
        assert_eq!(report, expected_report(128, 0, true, true, false, false));
    }

    #[test]
    fn large_stream_is_drained_past_retention_limit() {
        let total = 8 * 1024 * 1024u64;
        let retention_limit = 4097u64;
        let mut reader = io::repeat(b'x').take(total);
        let mut writer: Vec<u8> = Vec::new();

        let report = capture(&mut reader, &mut writer, retention_limit);

        assert_eq!(writer.len(), retention_limit as usize);
        assert!(writer.iter().all(|byte| *byte == b'x'));
        assert_eq!(
            report,
            expected_report(total, retention_limit, true, true, false, false)
        );
    }

    #[test]
    fn partial_reads_and_writes_preserve_every_byte() {
        let input: Vec<u8> = (0u8..=250).collect();
        let len = input.len() as u64;
        let mut reader = ShortReader {
            inner: Cursor::new(input.clone()),
            max_chunk: 7,
        };
        let mut writer = ShortWriter {
            data: Vec::new(),
            max_chunk: 5,
            write_calls: 0,
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, len);

        assert_eq!(writer.data.as_slice(), input.as_slice());
        assert!(writer.write_calls > 1);
        assert_eq!(writer.flush_calls, 1);
        assert_eq!(report, expected_report(len, len, false, true, false, false));
    }

    #[test]
    fn write_zero_stops_writing_and_drains() {
        let input = vec![0x3cu8; 128];
        let mut reader = Cursor::new(input);
        let mut writer = ZeroWriter {
            write_calls: 0,
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, 128);

        assert_eq!(reader.position(), 128);
        assert_eq!(writer.write_calls, 1);
        assert_eq!(writer.flush_calls, 0);
        assert_eq!(report, expected_report(128, 0, true, true, false, true));
    }

    #[test]
    fn write_error_after_partial_progress_keeps_acknowledged_prefix() {
        let input: Vec<u8> = (0u8..64).collect();
        let mut reader = Cursor::new(input.clone());
        let mut writer = FailAfterWriter {
            data: Vec::new(),
            max_chunk: 3,
            fail_after: 5,
            write_calls: 0,
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, 1024);

        assert_eq!(reader.position(), input.len() as u64);
        assert_eq!(writer.data.as_slice(), &input[..5]);
        assert_eq!(writer.write_calls, 3);
        assert_eq!(writer.flush_calls, 0);
        assert_eq!(report, expected_report(64, 5, true, true, false, true));
    }

    #[test]
    fn flush_error_marks_write_failure() {
        let input: Vec<u8> = (0u8..33).collect();
        let len = input.len() as u64;
        let mut reader = Cursor::new(input.clone());
        let mut writer = FlushFailureWriter {
            data: Vec::new(),
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, len);

        assert_eq!(writer.data.as_slice(), input.as_slice());
        assert_eq!(writer.flush_calls, 1);
        assert_eq!(report, expected_report(len, len, false, true, false, true));
    }

    #[test]
    fn read_error_after_data_does_not_claim_eof() {
        let input: Vec<u8> = (0u8..23).collect();
        let len = input.len() as u64;
        let mut reader = ReadFailureAfterData {
            data: input.clone(),
            position: 0,
            max_chunk: 4,
        };
        let mut writer = ShortWriter {
            data: Vec::new(),
            max_chunk: 64,
            write_calls: 0,
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, len);

        assert_eq!(writer.data.as_slice(), input.as_slice());
        assert_eq!(writer.flush_calls, 1);
        assert_eq!(report, expected_report(len, len, false, false, true, false));
    }

    #[test]
    fn interrupted_operations_are_retried() {
        let input: Vec<u8> = (0u8..48).collect();
        let len = input.len() as u64;
        let mut reader = InterruptThenReader {
            data: input.clone(),
            position: 0,
            interrupts_remaining: 2,
            max_chunk: 6,
        };
        let mut writer = InterruptThenWriter {
            data: Vec::new(),
            interrupts_remaining: 3,
            max_chunk: 4,
            write_calls: 0,
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, len);

        assert_eq!(writer.data.as_slice(), input.as_slice());
        assert_eq!(writer.flush_calls, 1);
        assert_eq!(report, expected_report(len, len, false, true, false, false));
    }

    #[test]
    fn excessive_read_interrupts_are_bounded() {
        let mut reader = AlwaysInterruptedReader { read_calls: 0 };
        let mut writer: Vec<u8> = Vec::new();

        let report = capture(&mut reader, &mut writer, 64);

        assert_eq!(reader.read_calls, MAX_CONSECUTIVE_INTERRUPTS as usize + 1);
        assert!(writer.is_empty());
        assert_eq!(report, expected_report(0, 0, false, false, true, false));
    }

    #[test]
    fn excessive_write_interrupts_stop_writing_and_drain() {
        let input = vec![0x7bu8; 16];
        let mut reader = Cursor::new(input);
        let mut writer = AlwaysInterruptedWriter {
            write_calls: 0,
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, 16);

        assert_eq!(reader.position(), 16);
        assert_eq!(writer.write_calls, MAX_CONSECUTIVE_INTERRUPTS as usize + 1);
        assert_eq!(writer.flush_calls, 0);
        assert_eq!(report, expected_report(16, 0, true, true, false, true));
    }

    #[test]
    fn invalid_read_length_is_an_error_not_a_panic() {
        let input: Vec<u8> = (0u8..19).collect();
        let len = input.len() as u64;
        let mut reader = InvalidLengthAfterDataReader {
            data: input.clone(),
            position: 0,
            max_chunk: 4,
            invalid_calls: 0,
        };
        let mut writer = ShortWriter {
            data: Vec::new(),
            max_chunk: 64,
            write_calls: 0,
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, len);

        assert_eq!(reader.invalid_calls, 1);
        assert_eq!(writer.data.as_slice(), input.as_slice());
        assert_eq!(writer.flush_calls, 1);
        assert_eq!(report, expected_report(len, len, false, false, true, false));
    }

    #[test]
    fn invalid_write_length_preserves_only_prior_acknowledgements() {
        let input: Vec<u8> = (0u8..32).collect();
        let mut reader = Cursor::new(input.clone());
        let mut writer = InvalidLengthAfterFirstWrite {
            data: Vec::new(),
            write_calls: 0,
            flush_calls: 0,
        };

        let report = capture(&mut reader, &mut writer, 32);

        assert_eq!(reader.position(), 32);
        assert_eq!(writer.data.as_slice(), &input[..3]);
        assert_eq!(writer.write_calls, 2);
        assert_eq!(writer.flush_calls, 0);
        assert_eq!(report, expected_report(32, 3, true, true, false, true));
    }

    #[test]
    fn counter_overflow_saturates_and_is_explicit() {
        let mut counter = u64::MAX - 2;
        let mut overflow = false;

        add_to_counter(&mut counter, 2, &mut overflow);
        assert_eq!(counter, u64::MAX);
        assert!(!overflow);

        add_to_counter(&mut counter, 1, &mut overflow);
        assert_eq!(counter, u64::MAX);
        assert!(overflow);

        add_to_counter(&mut counter, u64::MAX, &mut overflow);
        assert_eq!(counter, u64::MAX);
        assert!(overflow);
    }
}
