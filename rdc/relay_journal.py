"""Additive indexes for the existing durable relay inbox and outbox."""
PAYLOAD_BYTES = ('COALESCE(LENGTH(CAST(result_json AS BLOB)),0)+'
                 'COALESCE(LENGTH(CAST(request_json AS BLOB)),0)')
TERMINAL = "state IN ('delivered','undeliverable')"


def ensure_indexes(db):
    # Index exactly the old predicates. Older readers and writers can still
    # open this database. The index stores lengths, never a second media copy.
    db.execute("CREATE INDEX IF NOT EXISTS relay_ready_created "
               "ON operations(created) WHERE state='ready'")
    db.execute(f"CREATE INDEX IF NOT EXISTS relay_terminal_bytes "
               f"ON operations(updated,({PAYLOAD_BYTES}),operation_id) WHERE {TERMINAL}")


def prune(db, max_bytes):
    total = db.execute(
        f"SELECT COALESCE(SUM({PAYLOAD_BYTES}),0) FROM operations "
        f"INDEXED BY relay_terminal_bytes WHERE {TERMINAL}"
    ).fetchone()[0]
    if total <= max_bytes:
        return
    # Skip zero-byte tombstones using the indexed expression. One ordered
    # cursor would be invalidated by clearing the very entries it is walking.
    # Resume after the last timestamp and rowid, including equal timestamps.
    cursor = None
    while total > max_bytes:
        after = '' if cursor is None else 'AND (updated, rowid) > (?, ?)'
        rows = db.execute(
            f"SELECT operation_id,({PAYLOAD_BYTES}),updated,rowid FROM operations "
            f"INDEXED BY relay_terminal_bytes WHERE {TERMINAL} "
            f"AND ({PAYLOAD_BYTES})>0 {after} ORDER BY updated,rowid LIMIT 64",
            cursor or (),
        ).fetchall()
        if not rows:
            return
        for key, size, updated, rowid in rows:
            db.execute('UPDATE operations SET result_json=NULL,request_json=NULL WHERE operation_id=?',
                       (key,))
            total -= size
            if total <= max_bytes:
                return
            cursor = (updated, rowid)

def enable_timings(db):
    """Opt in on an owner journal. No identities, arguments or payloads."""
    db.execute("""CREATE TABLE IF NOT EXISTS relay_delivery_times(
        outcome TEXT NOT NULL, received REAL NOT NULL, ready REAL NOT NULL,
        settled REAL NOT NULL, expires_ms INTEGER NOT NULL)""")
    db.execute("""CREATE TRIGGER IF NOT EXISTS relay_record_delivery
        AFTER UPDATE OF state ON operations
        WHEN OLD.state='ready' AND NEW.state IN ('delivered','undeliverable')
        BEGIN
          INSERT INTO relay_delivery_times VALUES
            (NEW.state,OLD.created,OLD.updated,NEW.updated,OLD.expires_at_ms);
          DELETE FROM relay_delivery_times WHERE rowid <=
            (SELECT rowid FROM relay_delivery_times ORDER BY rowid DESC LIMIT 1 OFFSET 512);
        END""")


def timing_summary(db, limit=30):
    import math
    import statistics
    if type(limit) is not int or not 1 <= limit <= 512:
        raise ValueError('Choose 1 to 512 recent deliveries.')
    rows = db.execute("""SELECT outcome,received,ready,settled,expires_ms
        FROM relay_delivery_times ORDER BY rowid DESC LIMIT ?""", (limit,)).fetchall()
    valid = [(a,b,c,d) for state,a,b,c,d in rows if state == 'delivered'
             and all(math.isfinite(x) for x in (a,b,c,d)) and 0 <= a <= b <= c]
    delivered = sum(row[0] == 'delivered' for row in rows)

    def describe(values):
        values = sorted(values)
        if not values:
            return dict(count=0, median=None, p95=None, maximum=None)
        return dict(count=len(values), median=round(statistics.median(values),3),
                    p95=round(values[math.ceil(.95*len(values))-1],3),
                    maximum=round(values[-1],3))

    return dict(delivered=delivered, undeliverable=len(rows)-delivered,
                invalid_clock=delivered-len(valid),
                receipt_to_ready_ms=describe((b-a)*1000 for a,b,c,d in valid),
                ready_to_ack_ms=describe((c-b)*1000 for a,b,c,d in valid),
                remaining_at_receipt_ms=describe(d-a*1000 for a,b,c,d in valid))
