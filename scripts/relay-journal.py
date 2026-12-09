"""Inspect an owner relay journal. Changes require an explicit action."""
import argparse
import json
import os
from pathlib import Path
import sqlite3
import stat
from rdc.relay_journal import enable_timings, ensure_indexes, timing_summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('journal',type=Path)
    parser.add_argument('action',choices=['status','index','measure','stop-measuring','remove-indexes'])
    parser.add_argument('--limit',type=int,default=30,choices=range(1,513),metavar='1..512')
    args = parser.parse_args()
    info = args.journal.lstat()
    if not stat.S_ISREG(info.st_mode) or (os.name != 'nt' and
            (info.st_uid != os.getuid() or info.st_mode & 0o077)):
        parser.error('Expected a private regular relay journal owned by this user.')
    mode = 'ro' if args.action == 'status' else 'rw'
    db = sqlite3.connect(args.journal.resolve().as_uri()+'?mode='+mode,uri=True,timeout=1)
    try:
        columns = {r[1] for r in db.execute('PRAGMA table_info(operations)')}
        required = {'operation_id','claim_id','request_sha256','request_json','expires_at_ms',
                    'state','result_json','created','updated'}
        if columns != required or not db.execute(
                "SELECT 1 FROM metadata WHERE key='binding'").fetchone():
            parser.error('Unexpected journal format.')
        if mode == 'rw':
            with db:
                db.execute('BEGIN IMMEDIATE')
                if args.action == 'index':
                    ensure_indexes(db)
                elif args.action == 'measure':
                    enable_timings(db)
                elif args.action == 'stop-measuring':
                    db.execute('DROP TRIGGER IF EXISTS relay_record_delivery')
                elif args.action == 'remove-indexes':
                    # Use only after reverting any reader that requires the index.
                    db.execute('DROP INDEX IF EXISTS relay_terminal_bytes')
                    db.execute('DROP INDEX IF EXISTS relay_ready_created')
        names = {r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE name LIKE 'relay_%'")}
        print(json.dumps(dict(indexed={'relay_ready_created','relay_terminal_bytes'} <= names,
            measuring='relay_record_delivery' in names,
            recent=timing_summary(db,args.limit) if 'relay_delivery_times' in names else None)))
    finally:
        db.close()


if __name__ == '__main__':
    main()
