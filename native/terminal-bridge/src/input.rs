use crate::db::Db;
use rdc_terminal_capture::lifecycle::InputFrame;
use rusqlite::{params, OptionalExtension};
use std::error::Error;

#[derive(Default)]
pub(crate) struct Pending {
    row: Option<i64>,
    bytes: Vec<u8>,
    offset: usize,
    close: bool,
    closed: bool,
    seq: u64,
}

fn send_chunk(
    p: &mut Pending,
    tx: &std::sync::mpsc::Sender<InputFrame>,
) -> Result<(), Box<dyn Error>> {
    let end = p.offset.saturating_add(262_144).min(p.bytes.len());
    let bytes = p
        .bytes
        .get(p.offset..end)
        .ok_or("invalid input chunk")?
        .to_vec();
    p.seq = p
        .seq
        .checked_add(1)
        .ok_or("input frame sequence exhausted")?;
    p.offset = end;
    let close = p.close && end == p.bytes.len();
    tx.send(InputFrame {
        seq: p.seq,
        bytes,
        close,
    })?;
    Ok(())
}

fn running(
    conn: &rusqlite::Connection,
    id: &str,
    pid: i64,
    f: f64,
) -> Result<bool, Box<dyn Error>> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE id=?1 AND worker_pid=?2 \
         AND started_at=?3 AND status='running' AND cancel_requested=0)",
        params![id, pid, f],
        |row| row.get::<_, bool>(0),
    )?)
}

impl Db {
    pub(crate) fn feed(&mut self, f: f64) -> Result<(), Box<dyn Error>> {
        if self.input.closed || self.input.row.is_some() {
            return Ok(());
        }
        let row = self
            .conn
            .query_row(
                "SELECT seq,text,close_input FROM job_input \
                 WHERE job_id=?1 AND delivered=0 \
                 AND EXISTS(SELECT 1 FROM jobs WHERE id=?1 AND worker_pid=?2 \
                 AND started_at=?3 AND status='running' AND cancel_requested=0) \
                 ORDER BY seq LIMIT 1",
                params![self.id, self.pid, f],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()?;
        if let Some((row, text, close)) = row {
            self.input.row = Some(row);
            self.input.bytes = text.into_bytes();
            self.input.offset = 0;
            self.input.close = close;
            send_chunk(&mut self.input, &self.tx)?;
        }
        Ok(())
    }

    pub(crate) fn ack(&mut self, f: f64, seq: u64) -> Result<(), Box<dyn Error>> {
        let row = match self.input.row {
            Some(row) if self.input.seq == seq => row,
            _ => return Err("unexpected input acknowledgement".into()),
        };
        if self.input.offset < self.input.bytes.len() {
            if running(&self.conn, &self.id, self.pid, f)? {
                send_chunk(&mut self.input, &self.tx)?;
            }
            return Ok(());
        }
        let changed = self.conn.execute(
            "UPDATE job_input SET delivered=1 \
             WHERE seq=?1 AND job_id=?2 AND delivered=0 \
             AND EXISTS(SELECT 1 FROM jobs WHERE id=?2 AND worker_pid=?3 \
             AND started_at=?4 AND status IN ('running','cancelling'))",
            params![row, self.id, self.pid, f],
        )?;
        if changed != 1 {
            return Err("input row acknowledgement failed".into());
        }
        let close = self.input.close;
        self.input.row = None;
        self.input.bytes.clear();
        self.input.offset = 0;
        self.input.close = false;
        if close {
            self.input.closed = true;
        } else {
            self.feed(f)?;
        }
        Ok(())
    }
}
