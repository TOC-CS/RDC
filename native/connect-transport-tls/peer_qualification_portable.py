#!/usr/bin/env python3
"""Independent two-process TLS fixture qualification, loopback only.

Uses fresh disposable identities and private stores. No physical peer, system
trust, service, gateway, or credential changes. Never exports private keys.
"""
import hashlib
import ipaddress
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time

# Use a caller-selected installed certificate generator, without changing system trust.
if len(sys.argv) != 3:
    raise SystemExit("usage: peer_qualification_portable.py EXACT_BUILT_FIXTURE OPENSSL")
OPENSSL = sys.argv[2]
if not os.path.isabs(OPENSSL) or not os.path.isfile(OPENSSL):
    raise SystemExit("absolute installed test certificate generator required")
BIN = pathlib.Path(sys.argv[1]).resolve(strict=True)
assert BIN.is_file()
os.umask(0o077)

def require(ok, label):
    if not ok:
        raise AssertionError(label)

def openssl(cwd, *args):
    subprocess.run([OPENSSL, *map(str, args)], cwd=cwd, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                   timeout=20)

def generate(root):
    root.mkdir(mode=0o700)
    (root / "store").mkdir(mode=0o700)
    gen = root / "cert-generation"
    gen.mkdir(mode=0o700)
    openssl(gen, "ecparam", "-name", "prime256v1", "-genkey", "-noout",
            "-out", "ca.key.pem")
    (gen / "ca.cnf").write_text(
        "[req]\ndistinguished_name=dn\nprompt=no\n"
        "[dn]\nCN=RDC Disposable Peer CA\n"
        "[v3_ca]\nbasicConstraints=critical,CA:TRUE\n"
        "keyUsage=critical,keyCertSign,cRLSign\n", encoding="ascii")
    openssl(gen, "req", "-x509", "-new", "-key", "ca.key.pem", "-sha256",
            "-days", "2", "-config", "ca.cnf", "-extensions", "v3_ca",
            "-out", "ca.pem")
    openssl(gen, "x509", "-in", "ca.pem", "-outform", "DER", "-out", "ca.der")
    (gen / "leaf.ext").write_text(
        "basicConstraints=critical,CA:FALSE\n"
        "keyUsage=critical,digitalSignature\n"
        "extendedKeyUsage=serverAuth,clientAuth\n"
        "subjectAltName=DNS:rdc-fixture.invalid\n", encoding="ascii")
    openssl(gen, "ecparam", "-name", "prime256v1", "-genkey", "-noout",
            "-out", "leaf.key.pem")
    (gen / "leaf.cnf").write_text(
        "[req]\ndistinguished_name=dn\nprompt=no\n"
        "[dn]\nCN=rdc-fixture.invalid\n", encoding="ascii")
    openssl(gen, "req", "-new", "-key", "leaf.key.pem", "-config",
            "leaf.cnf", "-out", "leaf.csr")
    openssl(gen, "x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem",
            "-CAkey", "ca.key.pem", "-set_serial", "1", "-days", "1",
            "-sha256", "-extfile", "leaf.ext", "-out", "leaf.pem")
    openssl(gen, "x509", "-in", "leaf.pem", "-outform", "DER", "-out", root/"local.der")
    openssl(gen, "pkcs8", "-topk8", "-nocrypt", "-in", "leaf.key.pem",
            "-outform", "DER", "-out", root/"local.key.der")
    for purpose in ("sslserver", "sslclient"):
        openssl(gen, "verify", "-CAfile", "ca.pem", "-purpose", purpose, "leaf.pem")
    ca = (gen/"ca.der").read_bytes()
    shutil.rmtree(gen)
    for n in ("local.der", "local.key.der"):
        (root/n).chmod(0o600)
    return hashlib.sha256((root/"local.der").read_bytes()).hexdigest(), ca

def argv(role, phase, root, local, peer, own, other, policy="loopback"):
    return [str(BIN), role, phase, str(root), local, peer, own, other,
            "rdc-fixture.invalid", policy]

def bounded_text(path):
    require(path.stat().st_size <= 16384, "fixture output exceeds bound")
    return path.read_text(encoding="utf-8")

def stop_owned(proc):
    if proc is not None and proc.poll() is None:
        proc.kill()
        proc.wait(timeout=3)

def phase_run(work, phase, roots, pins, host):
    dialroot, listenroot = roots
    a, b = pins
    local = f"[{host}]:0" if ":" in host else f"{host}:0"
    lout, lerr = work/f"{phase}-listen.out", work/f"{phase}-listen.err"
    dout, derr = work/f"{phase}-dial.out", work/f"{phase}-dial.err"
    lp = dp = None
    deadline = time.monotonic() + 16
    try:
        with lout.open("wb") as out, lerr.open("wb") as err:
            lp = subprocess.Popen(argv("listen", phase, listenroot, local, local, b, a),
                                  stdout=out, stderr=err)
        ready = None
        while time.monotonic() < deadline:
            raw = bounded_text(lout)
            if "\n" in raw:
                ready = json.loads(raw.splitlines()[0])
                break
            require(lp.poll() is None, "listener failed before readiness")
            time.sleep(0.02)
        require(ready is not None, "listener readiness deadline")
        require(set(ready) == {"event","phase","local_addr"}, "unexpected readiness schema")
        require(ready["event"] == "ready" and ready["phase"] == phase, "readiness identity")
        address = ready["local_addr"]
        bound_host, _, port = address.rpartition(":")
        require(bound_host.strip("[]") == host and port.isdecimal() and
                0 < int(port) <= 65535, "readiness address")
        with dout.open("wb") as out, derr.open("wb") as err:
            dp = subprocess.Popen(argv("dial",phase,dialroot,local,address,a,b),
                                  stdout=out,stderr=err)
        for proc in (dp, lp):
            remaining = deadline - time.monotonic()
            require(remaining > 0, "phase deadline expired")
            require(proc.wait(timeout=remaining) == 0, "fixture process exited unsuccessfully")
        require(not bounded_text(lerr) and not bounded_text(derr), "unexpected successful stderr")
        listen_records = [json.loads(line) for line in bounded_text(lout).splitlines()]
        dial_records = [json.loads(line) for line in bounded_text(dout).splitlines()]
        require(len(listen_records)==2 and len(dial_records)==1, "completion record count")
        require(listen_records[0] == ready, "readiness changed")
        listen, dial = listen_records[1], dial_records[0]
        for row, role, own, peer, value in (
            (listen,"listen",b,a,42 if phase=="first" else 55),
            (dial,"dial",a,b,29 if phase=="first" else 31)):
            require(set(row)=={"event","role","phase","session_id","local_id","peer_id","final_value"},
                    "completion record schema")
            require((row["event"],row["role"],row["phase"],row["local_id"],
                     row["peer_id"],row["final_value"]) ==
                    ("complete",role,phase,own,peer,value), "completion identity/value")
            require(len(row["session_id"])==64 and all(c in "0123456789abcdef" for c in row["session_id"])
                    and row["session_id"] != "0"*64, "session id")
        require(listen["session_id"] == dial["session_id"], "negotiated session mismatch")
        return {"phase":phase,"session_id":listen["session_id"],
                "listen_value":listen["final_value"],"dial_value":dial["final_value"],
                "exit_codes":[lp.returncode,dp.returncode]}
    finally:
        stop_owned(dp)
        stop_owned(lp)

def negative_preflight(root, own, other):
    cases = [
        ("wildcard", "0.0.0.0:0", "127.0.0.1:0", own, other, "loopback"),
        ("family_mismatch","127.0.0.1:0","[::1]:0",own,other,"loopback"),
        ("unapproved_link_local","[fe80::1%1]:0","[fe80::2%1]:0",own,other,"loopback"),
        ("missing_scope","[fe80::1]:0","[fe80::2]:0",own,other,"reviewed-link-local"),
        ("own_pin_mismatch","127.0.0.1:0","127.0.0.1:0","ab"*32,other,"loopback"),
        ("same_pin","127.0.0.1:0","127.0.0.1:0",own,own,"loopback"),
    ]
    for label, local, peer, a, b, policy in cases:
        before = tuple((root/"store").iterdir())
        result = subprocess.run(argv("listen","first",root,local,peer,a,b,policy),
                                capture_output=True,timeout=3)
        require(result.returncode != 0, label + " must be refused")
        require(not result.stdout, label + " must not emit readiness")
        require(tuple((root/"store").iterdir()) == before, label + " changed store")
    return len(cases)

results = []
with tempfile.TemporaryDirectory(prefix="rdc-peer-process-") as tmp:
    root = pathlib.Path(tmp).resolve()
    for host in ("127.0.0.1", "::1"):
        work = root/("ipv4" if ":" not in host else "ipv6")
        work.mkdir(mode=0o700)
        dial, listen = work/"dial", work/"listen"
        a, a_ca = generate(dial)
        b, b_ca = generate(listen)
        require(a != b, "distinct peer leaves")
        (dial/"peer-ca.der").write_bytes(b_ca)
        (listen/"peer-ca.der").write_bytes(a_ca)
        neg = negative_preflight(listen,b,a)
        first = phase_run(work,"first",(dial,listen),(a,b),host)
        reopened = phase_run(work,"reopen",(dial,listen),(a,b),host)
        require(first["session_id"] != reopened["session_id"], "fresh TLS session required")
        results.append({"address_family":ipaddress.ip_address(host).version,
                        "negative_preflight_passed":neg,"first":first,"reopen":reopened})
print(json.dumps({"status":"passed","scope":"two separate local child processes per phase, disposable mutually trusted peers; no physical network qualification","families":results},indent=2))
