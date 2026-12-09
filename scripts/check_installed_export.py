"""Exercise only the installed CLI, using disposable peers and bounded exports."""
import hashlib
import json
import os
from pathlib import Path
import secrets
import selectors
import subprocess
import sys
import tempfile
import time

from qualify_connect_sessions import BIN, generate, require, stop_owned

def event(proc, timeout=15):
    deadline = time.monotonic() + timeout
    line = bytearray()
    with selectors.DefaultSelector() as sel:
        sel.register(proc.stdout, selectors.EVENT_READ)
        while len(line) < 1024:
            left = deadline - time.monotonic()
            require(left > 0 and sel.select(left), "timed out waiting for listener")
            byte = os.read(proc.stdout.fileno(), 1)
            require(byte, "listener closed before readiness")
            if byte == b"\n":
                return json.loads(line)
            line.extend(byte)
    raise AssertionError("oversized listener event")

def exercise(host, lost, automatic=False):
    with tempfile.TemporaryDirectory(prefix="rdc-export-") as tmp:
        root = Path(tmp).resolve()
        a, b = root / "a", root / "b"
        first, ca = generate(a)
        second, cb = generate(b)
        (a / "peer-ca.der").write_bytes(cb)
        (b / "peer-ca.der").write_bytes(ca)
        addr = f"[{host}]:0" if ":" in host else host + ":0"
        operation = secrets.token_hex(16)
        data = secrets.token_bytes(4170 if not lost else 65536)
        digest = hashlib.sha256(data).hexdigest()
        init = [BIN, "export-init", b, second]
        def run(args):
            return subprocess.run(args, capture_output=True, timeout=22)
        result = run(init)
        require(result.returncode == 0 and result.stdout.strip() == b'{"event":"initialized"}',
                "installed CLI lacks working export initialization")
        require(run(init).returncode != 0, "existing journal must never reset")
        source = b / "export" / "shared.bin"
        retained = b / "export" / (operation + ".bin")
        source.write_bytes(data)
        sessions = set()
        def pair(mode, *, drop=False, reject=False, other=None, expected=None):
            listen = [BIN, "export", "listen", mode, b, addr, addr, second, first,
                      "rdc-fixture.invalid", "loopback", operation, digest]
            auto = automatic and mode == "read" and not reject
            if auto:
                listen.append("--auto-recover")
            started = time.monotonic_ns()
            proc = subprocess.Popen(listen, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                ready = event(proc)
                require(ready["event"] == "ready", "listener ready")
                dial = [BIN, "export", "dial", mode, a, addr, ready["local_addr"],
                        first, second, "rdc-fixture.invalid", "loopback",
                        other or operation, expected or digest]
                if auto:
                    dial.append("--resume-after-receipt" if lost else "--auto-recover")
                answer = run(dial + (["--receipt-only"] if drop and not auto else []))
                out, err = proc.communicate(timeout=18)
                elapsed = (time.monotonic_ns() - started) / 1e6
                if reject:
                    require(proc.returncode != 0 and answer.returncode != 0 and
                            not answer.stdout, "no successful response for refused operation")
                    return
                require(answer.returncode == 0, "client failed " + answer.stderr.decode()[:120])
                events = [json.loads(row) for row in out.splitlines()]
                resumed = auto and lost
                require(len(events) == (2 if resumed else 1), "bounded connection count")
                server = events[-1]
                if resumed:
                    first_event = events[0]
                    require(first_event["event"] == "committed" and first_event["mode"] == "read"
                            and first_event["operation"] == operation and first_event["sha256"] == digest,
                            "first commit before automatic recovery")
                    require(first_event["session_id"] != server["session_id"], "fresh automatic session")
                    require(len(first_event["session_id"]) == 64 and int(first_event["session_id"],16)>0,
                            "valid initial session")
                    sessions.add(first_event["session_id"])
                    mode = "recover"
                    drop = False
                client = json.loads(answer.stdout)
                for item in (client, server):
                    require(item["operation"] == operation and item["sha256"] == digest
                            and item["mode"] == mode and item["size"] == len(data), "correlation")
                sid = client["session_id"]
                require(len(sid)==64 and int(sid,16)>0 and sid == server["session_id"] and sid not in sessions, "fresh matched session")
                sessions.add(sid)
                require(server["event"] == "committed", "commit precedes delivery")
                if drop:
                    require(proc.returncode == 2 and err.strip() == b"delivery" and
                            client["event"] == "receipt" and "data_hex" not in client,
                            "interrupt before payload delivery")
                else:
                    require(proc.returncode == 0 and client["event"] == "complete"
                            and bytes.fromhex(client["data_hex"]) == data, "exact returned bytes")
                print(json.dumps(dict(host=host, mode=mode, automatic=auto, resumed=resumed, initial_session=events[0]["session_id"], interrupted=drop, operation=operation,
                                      sha256=digest, size=len(data), session=sid,
                                      process_pair_ms=round(elapsed, 2))), flush=True)
            finally:
                stop_owned(proc)
                proc.stdout.close()
                proc.stderr.close()
        pair("recover", reject=True)
        require(not retained.exists(), "unknown recovery made no result")
        pair("read", other=secrets.token_hex(16), reject=True)
        pair("read", expected="ab"*32, reject=True)
        require(not retained.exists(), "mismatched requests made no result")
        pair("read", drop=lost)
        require(retained.read_bytes() == data, "committed bytes")
        journal = b / "export" / "history" / "fixture-receipts"
        snapshot = journal.read_bytes()
        require(len(snapshot) == 76 + 2 * 89, "single reservation and confirmation")
        source.unlink()
        pair("recover")
        pair("recover")
        require(journal.read_bytes() == snapshot, "recovery changed journal")
        source.write_bytes(secrets.token_bytes(64))
        pair("read", reject=True)
        pair("recover", other=secrets.token_hex(16), reject=True)
        retained.write_bytes(bytes([data[0] ^ 1]) + data[1:])
        pair("recover", reject=True)
        retained.unlink()
        pair("recover", reject=True)
        require(not retained.exists(), "missing result never triggers dispatch")
        print("PASS", host, "automatic" if automatic else "explicit", "interruption" if lost else "normal", flush=True)

if __name__ == "__main__":
    for host in ("127.0.0.1", "::1"):
        for lost in (False, True):
            exercise(host, lost, automatic=True)
            exercise(host, lost)
    print("Installed export and same-operation recovery passed")
