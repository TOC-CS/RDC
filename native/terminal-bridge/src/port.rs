use crate::db::{now, Db};
use rdc_terminal_capture::{
    control::ControlSnapshot,
    durable::*,
    lifecycle::{OutcomeKind, PreDispatchError},
};
use rusqlite::{params, OptionalExtension};
use std::time::{Duration, Instant};

fn active_claim(
    conn: &rusqlite::Connection,
    id: &str,
    pid: i64,
    f: f64,
) -> rusqlite::Result<Option<(i64, String)>> {
    conn.query_row(
        "SELECT cancel_requested,status FROM jobs \
         WHERE id=?1 AND worker_pid=?2 AND started_at=?3 \
         AND status IN ('running','cancelling')",
        params![id, pid, f],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

fn stored_len(n: u64) -> i64 {
    n.min(i64::MAX as u64) as i64
}

fn add_error(error: &mut Option<String>, message: String) {
    if let Some(text) = error {
        text.push_str("; ");
        text.push_str(&message);
    } else {
        *error = Some(message);
    }
}

impl DurablePort for Db {
    type Fence = f64;

    fn verify_claim(&mut self, f: &f64) -> Gate {
        match active_claim(&self.conn, &self.id, self.pid, *f) {
            Ok(Some((cancel, status))) => {
                if cancel != 0 || status == "cancelling" {
                    Gate::Cancelled
                } else {
                    Gate::Owned
                }
            }
            Ok(None) => Gate::Lost,
            Err(_) => Gate::Uncertain,
        }
    }

    fn observe(&mut self, f: &f64, s: ControlSnapshot) -> Observation {
        let (cancel, status) = match active_claim(&self.conn, &self.id, self.pid, *f) {
            Ok(Some(row)) => row,
            Ok(None) => return Observation::Lost,
            Err(_) => return Observation::Uncertain,
        };
        let cancel = cancel != 0 || status == "cancelling";
        let due = match self.last.as_ref() {
            None => true,
            Some(last) => last.elapsed() >= Duration::from_millis(200),
        };

        if due {
            match self.conn.execute(
                "UPDATE jobs SET pid=?4,heartbeat=?5,bytes_written=?6,truncated=?7 \
                 WHERE id=?1 AND worker_pid=?2 AND started_at=?3 \
                 AND status IN ('running','cancelling')",
                params![
                    &self.id,
                    self.pid,
                    *f,
                    i64::from(s.child_id),
                    now(),
                    stored_len(s.stream.retained_bytes),
                    s.stream.truncated
                ],
            ) {
                Ok(1) => self.last = Some(Instant::now()),
                Ok(0) => return Observation::Lost,
                _ => return Observation::Uncertain,
            }
        }

        if self.feed(*f).is_err() {
            return Observation::Uncertain;
        }
        if cancel {
            Observation::Cancel
        } else {
            Observation::Continue
        }
    }

    fn acknowledge(&mut self, f: &f64, seq: u64) -> Receipt {
        match self.ack(*f, seq) {
            Ok(()) => Receipt::Applied,
            Err(_) => Receipt::Uncertain,
        }
    }

    fn finish(&mut self, f: &f64, e: Completion<'_>) -> Receipt {
        let observed = matches!(&e, Completion::Observed(_));
        let tx = match self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        {
            Ok(tx) => tx,
            Err(_) => return Receipt::Uncertain,
        };

        let row = tx
            .query_row(
                "SELECT cancel_requested,status,\
                 (SELECT COUNT(*) FROM job_input WHERE job_id=?1 AND delivered=0) \
                 FROM jobs WHERE id=?1 AND worker_pid=?2 AND started_at=?3 \
                 AND status IN ('running','cancelling')",
                params![&self.id, self.pid, *f],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional();
        let (cancel, pending) = match row {
            Ok(Some((cancel, status, pending))) => (cancel != 0 || status == "cancelling", pending),
            Ok(None) => return Receipt::Lost,
            Err(_) => return Receipt::Uncertain,
        };

        let stamp = now();
        let (mut status, exit_code, bytes_written, truncated, mut error) = match e {
            Completion::BeforeDispatch(PreDispatchError::CancelledBeforeStart) => {
                ("cancelled".into(), None, 0, false, None)
            }
            Completion::BeforeDispatch(other) => (
                "failed".into(),
                None,
                0,
                false,
                Some(format!("pre-dispatch failure: {other:?}")),
            ),
            Completion::Observed(o) => {
                let mut status = match &o.kind {
                    OutcomeKind::Completed => "completed",
                    OutcomeKind::NonzeroExit => "failed",
                    OutcomeKind::Cancelled => "cancelled",
                    OutcomeKind::TimedOut => "timed_out",
                    OutcomeKind::Interrupted => "interrupted",
                }
                .to_string();
                let exit_code = o.exit_status.as_ref().and_then(|s| {
                    if let Some(code) = s.code() {
                        Some(code)
                    } else {
                        use std::os::unix::process::ExitStatusExt;
                        s.signal().map(|signal| -signal)
                    }
                });
                let interrupted = matches!(&o.kind, OutcomeKind::Interrupted);
                let incomplete = !o.capture.eof
                    || o.capture.read_failed
                    || o.capture.write_failed
                    || o.capture.counter_overflow;
                let mut problems = Vec::new();
                if !o.capture.eof {
                    problems.push("capture ended before EOF");
                }
                if o.capture.read_failed {
                    problems.push("capture read failed");
                }
                if o.capture.write_failed {
                    problems.push("capture write failed");
                }
                if o.capture.counter_overflow {
                    problems.push("capture byte counter overflow");
                }
                if o.input_failed {
                    problems.push("input delivery failed");
                }
                if interrupted {
                    problems.push("run interrupted");
                }

                let truncated = o.capture.truncated || incomplete;
                let failed = incomplete || o.input_failed || interrupted;
                if cancel && status == "completed" {
                    status = "cancelled".into();
                } else if failed && status == "completed" {
                    status = "failed".into();
                }
                let error = if problems.is_empty() {
                    None
                } else {
                    Some(problems.join("; "))
                };
                (
                    status,
                    exit_code,
                    stored_len(o.capture.retained_bytes),
                    truncated,
                    error,
                )
            }
        };

        if observed && pending > 0 {
            add_error(
                &mut error,
                format!("incomplete input delivery: {pending} undelivered row(s)"),
            );
            if status == "completed" {
                status = "failed".into();
            }
        }

        match tx.execute(
            "UPDATE jobs SET status=?4,finished_at=?5,heartbeat=?6,exit_code=?7,\
             bytes_written=?8,truncated=?9,error=?10,stdin_closed=1 \
             WHERE id=?1 AND worker_pid=?2 AND started_at=?3 \
             AND status IN ('running','cancelling')",
            params![
                &self.id,
                self.pid,
                *f,
                status,
                stamp,
                stamp,
                exit_code,
                bytes_written,
                truncated,
                error
            ],
        ) {
            Ok(1) => {}
            Ok(0) => return Receipt::Lost,
            _ => return Receipt::Uncertain,
        }

        match tx.commit() {
            Ok(()) => Receipt::Applied,
            Err(_) => Receipt::Uncertain,
        }
    }
}
