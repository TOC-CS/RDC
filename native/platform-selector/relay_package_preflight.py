"""Read-only installer coherence check, never release authority."""
import hashlib
import io
import re
import stat
import zipfile

REQUIRED = frozenset(('rdc/relay.py','rdc/relay_v2.py','rdc/relay_journal.py'))


def verify_relay_members(wheel_bytes, expected):
    """Check the exact canonical relay trio without extraction or execution."""
    if type(wheel_bytes) is not bytes or not 0 < len(wheel_bytes) <= 128*1024*1024:
        raise ValueError('invalid wheel size or type')
    if type(expected) is not dict or set(expected) != REQUIRED or any(
        type(h) is not str or re.fullmatch(r'[0-9a-f]{64}', h) is None
        for h in expected.values()
    ):
        raise ValueError('invalid complete relay contract')
    try:
        with zipfile.ZipFile(io.BytesIO(wheel_bytes)) as archive:
            rows = archive.infolist()
            if not 0 < len(rows) <= 8192:
                raise ValueError('invalid wheel member count')
            seen = set()
            found = {}
            for info in rows:
                name = info.orig_filename
                parts = name.split('/')
                if (not name or not name.isascii() or '\\' in name or ':' in name
                    or any(not p or p in ('.', '..') or p.endswith(('.', ' ')) for p in parts)
                    or any(ord(c) < 32 or ord(c) == 127 for c in name)):
                    raise ValueError('ambiguous wheel member path')
                folded = name.casefold()
                if folded in seen:
                    raise ValueError('duplicate or case-aliased wheel member')
                seen.add(folded)
                if folded in REQUIRED:
                    if name not in REQUIRED or info.is_dir() or info.flag_bits & 1 or stat.S_IFMT(info.external_attr >> 16) not in (0, stat.S_IFREG) or info.external_attr & 0x10:
                        raise ValueError('invalid canonical relay member')
                    if not 0 < info.file_size <= 4*1024*1024:
                        raise ValueError('relay member outside size bound')
                    with archive.open(info) as stream:
                        data = stream.read(4*1024*1024+1)
                    if len(data) != info.file_size or hashlib.sha256(data).hexdigest() != expected[name]:
                        raise ValueError('canonical relay digest mismatch: '+name)
                    found[name] = hashlib.sha256(data).hexdigest()
            if set(found) != REQUIRED:
                raise ValueError('incomplete canonical relay trio')
            return found
    except (zipfile.BadZipFile, RuntimeError, NotImplementedError, OSError) as exc:
        raise ValueError('invalid wheel ZIP') from exc


def review_relay_package(wheel_bytes, wheel_pin, receipt_bytes, receipt_pin):
    import json
    for data, pin, limit in ((wheel_bytes,wheel_pin,128*1024*1024),(receipt_bytes,receipt_pin,65536)):
        if (type(data) is not bytes or not 0 < len(data) <= limit or type(pin) is not str
            or re.fullmatch(r'[0-9a-f]{64}',pin) is None or hashlib.sha256(data).hexdigest()!=pin):
            raise ValueError('independently pinned input digest mismatch')
    def pairs(items):
        result={}
        for key,value in items:
            if key in result:
                raise ValueError('duplicate receipt key')
            result[key]=value
        return result
    def constant(_):
        raise ValueError('invalid receipt constant')
    try:
        receipt=json.loads(receipt_bytes.decode('utf-8'),object_pairs_hook=pairs,parse_constant=constant)
    except (UnicodeError,RecursionError) as exc:
        raise ValueError('invalid relay receipt') from exc
    if (type(receipt) is not dict or set(receipt)!={'exit_code','tests','source_files','unchanged','scope','log_sha256'}
        or type(receipt['exit_code']) is not int or receipt['exit_code']!=0
        or type(receipt['tests']) is not int or receipt['tests']<1 or receipt['unchanged'] is not True
        or type(receipt['scope']) is not str or not receipt['scope'].strip()
        or type(receipt['log_sha256']) is not str or re.fullmatch(r'[0-9a-f]{64}',receipt['log_sha256']) is None):
        raise ValueError('receipt does not establish reviewed source contract')
    observed=verify_relay_members(wheel_bytes,receipt['source_files'])
    return {'scope':'focused_relay_package_coherence_preflight','wheel_sha256':wheel_pin,
            'contract_receipt_sha256':receipt_pin,'source_files':observed,
            'complete_runtime_qualified':False,'install_authorized':False,'production_release_qualified':False}


def read_pinned_input(path, limit):
    import os
    before=path.lstat()
    if not stat.S_ISREG(before.st_mode) or not 0 < before.st_size <= limit:
        raise ValueError('invalid preflight input file')
    with path.open('rb') as stream:
        opened=os.fstat(stream.fileno())
        if not os.path.samestat(before,opened):
            raise ValueError('input changed')
        data=stream.read(limit+1)
        after=os.fstat(stream.fileno())
    if (len(data)!=before.st_size or len(data)>limit or not os.path.samestat(before,path.lstat())
        or (before.st_size,before.st_mtime_ns)!=(after.st_size,after.st_mtime_ns)):
        raise ValueError('input changed during preflight')
    return data


def main():
    import argparse
    import json
    import sys
    from pathlib import Path
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--wheel',required=True,type=Path)
    parser.add_argument('--wheel-sha256',required=True)
    parser.add_argument('--contract-receipt',required=True,type=Path)
    parser.add_argument('--contract-sha256',required=True)
    args=parser.parse_args()
    try:
        result=review_relay_package(read_pinned_input(args.wheel,128*1024*1024),args.wheel_sha256,
                                    read_pinned_input(args.contract_receipt,65536),args.contract_sha256)
    except (OSError,ValueError) as exc:
        print('Relay package preflight rejected: '+str(exc),file=sys.stderr)
        return 2
    print(json.dumps(result,indent=2,sort_keys=True))
    return 0


if __name__=='__main__':
    raise SystemExit(main())
