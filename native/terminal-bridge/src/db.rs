use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rdc_terminal_capture::lifecycle::InputFrame;

pub type Fence = f64;

pub struct Claim {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub timeout: Duration,
    pub limit: u64,
}

pub struct Db {
    pub(crate) conn: rusqlite::Connection,
    pub(crate) id: String,
    pub(crate) pid: i64,
    pub(crate) tx: Sender<InputFrame>,
    pub(crate) input: crate::input::Pending,
    pub(crate) last: Option<Instant>,
}

pub(crate) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn parse_spec(spec: &str) -> Option<Claim> {
    let value: Value = serde_json::from_str(spec).ok()?;
    let argv = value.get("argv")?.as_array()?;
    if argv.is_empty() {
        return None;
    }
    let argv = argv
        .iter()
        .map(|arg| arg.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    if argv.first()?.is_empty() {
        return None;
    }

    let cwd = PathBuf::from(value.get("cwd")?.as_str()?);
    let timeout = Duration::try_from_secs_f64(value.get("timeout")?.as_f64()?).ok()?;
    if timeout.is_zero() || timeout > Duration::from_secs(604_800) {
        return None;
    }
    let limit = value.get("max_output_bytes")?.as_u64()?;

    Some(Claim {
        argv,
        cwd,
        timeout,
        limit,
    })
}

type ClaimedJob = (Db, Fence, Claim);

pub fn open(state: &Path) -> Result<rusqlite::Connection, Box<dyn Error>> {
    let conn = rusqlite::Connection::open_with_flags(
        state.join("rdc.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    conn.busy_timeout(Duration::from_millis(500))?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
    Ok(conn)
}

pub fn claim(
    mut conn: rusqlite::Connection,
    id: &str,
    tx: Sender<InputFrame>,
) -> Result<Option<ClaimedJob>, Box<dyn Error>> {
    let db_tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row = db_tx
        .query_row(
            "SELECT cancel_requested,spec FROM jobs WHERE id=? AND status='queued'",
            params![id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;

    let Some((cancel_requested, spec)) = row else {
        db_tx.commit()?;
        return Ok(None);
    };

    if cancel_requested != 0 {
        db_tx.execute(
            "UPDATE jobs SET status='cancelled',finished_at=? WHERE id=?",
            params![now(), id],
        )?;
        db_tx.commit()?;
        return Ok(None);
    }

    let Some(claim) = parse_spec(&spec) else {
        db_tx.execute(
            "UPDATE jobs SET status='failed',finished_at=?,error=? WHERE id=?",
            params![now(), "invalid spec", id],
        )?;
        db_tx.commit()?;
        return Ok(None);
    };

    let fence = now();
    let pid = i64::from(std::process::id());
    db_tx.execute(
        "UPDATE jobs SET status='running',worker_pid=?,started_at=?,heartbeat=? WHERE id=?",
        params![pid, fence, fence, id],
    )?;
    db_tx.commit()?;

    let db = Db {
        conn,
        id: id.to_owned(),
        pid,
        tx,
        input: Default::default(),
        last: None,
    };
    Ok(Some((db, fence, claim)))
}

impl Db {
    pub fn interrupt(&mut self, fence: &Fence, reason: &str) {
        let now = now();
        let _ = self.conn.execute(
            "UPDATE jobs SET status='interrupted',finished_at=?,heartbeat=?,error=? \
             WHERE id=? AND worker_pid=? AND started_at=? \
             AND status IN ('running','cancelling')",
            params![now, now, reason, self.id.as_str(), self.pid, *fence],
        );
    }
}
