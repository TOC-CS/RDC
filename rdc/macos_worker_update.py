"""One-shot macOS worker update. Run from an independent owner installer."""
import argparse
import asyncio
import json
import os
from pathlib import Path
import plistlib
import re
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import uuid

from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client

from .update_admission import admission
from .update_transaction import transition


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def atomic(path, data, mode=0o600):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        temp = Path(stream.name)
        try:
            os.fchmod(stream.fileno(), mode)
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
            os.replace(temp, path)
            directory = os.open(path.parent, os.O_RDONLY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        finally:
            temp.unlink(missing_ok=True)


async def observe(command, args, gateway=False):
    params = StdioServerParameters(command=str(command), args=args)
    async with stdio_client(params) as streams, ClientSession(*streams) as session:
        await session.initialize()

        async def read(name, args):
            if gateway:
                args["_rdc_request_id"] = str(uuid.uuid4())
            reply = await session.call_tool(name, args)
            require(not reply.is_error, "Status unavailable")
            obj = reply.structured_content or json.loads(reply.content[0].text)
            require(obj.get("ok") is True and not obj.get("pending"), "Incomplete status")
            return obj

        status = await read("rdc_system_status", {})
        require(status.get("update_admission") == 1, "Worker needs initial admission upgrade")
        jobs = (await read("rdc_job_list", {"limit": 16}))["jobs"]
        require(status["device_id"] and type(status["paused"]) is bool, "Missing worker identity")
        busy = bool(status["pending_approvals"]) or any(
            a.get("busy") or a.get("sessions") or a.get("status_stale")
            for a in status["adapters"].values() if isinstance(a, dict))
        return dict(device=status["device_id"], version=status["version"], paused=status["paused"],
                    receipts=[job["id"] for job in jobs], busy=busy)


def probe(command, args, gateway=False):
    return asyncio.run(asyncio.wait_for(observe(command, args, gateway), timeout=8))


class MacWorker:
    def __init__(self, agent, old, new, verifier, gateway, directory):
        self.agent, self.old, self.new = agent, old, new
        self.verifier, self.gateway, self.directory = verifier, gateway, directory
        require(not agent.is_symlink() and agent.stat().st_uid == os.getuid(), "Invalid service file")
        self.mode = stat.S_IMODE(agent.stat().st_mode)
        self.original = agent.read_bytes()
        config = plistlib.loads(self.original)
        require(agent.name == config["Label"] + ".plist", "Service label mismatch")
        self.domain = f"gui/{os.getuid()}"
        self.unit = self.domain + "/" + config["Label"]
        args = config["ProgramArguments"]
        require(args[1] == "serve" and args[args.index("--host")+1] == "127.0.0.1",
                "Expected the existing loopback worker")
        require("Program" not in config, "Ambiguous executable")
        self.state = Path(args[args.index("--state-dir")+1])
        self.port = int(args[args.index("--port")+1])
        self.previous = Path(args[0])
        releases = Path.home() / ".local/share/rdc/releases"
        for version in (old, new):
            require(re.fullmatch(r"[0-9][0-9A-Za-z.]{0,48}", version), "Invalid version")
        self.target = releases / new / "bin/rdc"
        self.previous_release = releases / old
        require(old != new and self.previous.resolve() == (self.previous_release / "bin/rdc").resolve(),
                "Current release differs")
        args[0] = str(self.target)
        self.updated = plistlib.dumps(config)
        self.lock = admission(self.state, exclusive=True)

    def ctl(self, *args):
        return subprocess.run(["/bin/launchctl", *args], capture_output=True, timeout=15)

    def loaded(self):
        result = self.ctl("print", self.unit)
        if result.returncode == 0:
            return True
        require(result.returncode == 113 or b"Could not find service" in result.stderr,
                "Cannot determine service state")
        return False

    def verify_installed(self, root, version):
        # The owner's independent verifier must check the signed release inventory
        # against the complete installed tree. No verifier or nonzero exit always blocks.
        subprocess.run([self.verifier, root, version], check=True,
                       timeout=30, capture_output=True)

    def verify_release(self):
        self.verify_installed(self.target.parents[1], self.new)

    def preflight(self):
        require(self.loaded() and self.target.is_file(), "Worker or candidate missing")
        self.verify_release()
        current = self.snapshot()
        require(current["version"] == self.old and self.gateway_ok(current), "Gateway preflight failed")
        atomic(self.directory / "previous.plist", self.original)

    def acquire(self):
        self.lock.__enter__()

    def release(self):
        self.lock.__exit__(None, None, None)

    def verify_previous_release(self):
        self.verify_installed(self.previous_release, self.old)
        try:
            previous = self.previous.resolve(strict=True)
            installed = (self.previous_release / "bin/rdc").resolve(strict=True)
        except (OSError, RuntimeError):
            raise RuntimeError("Current release differs") from None
        require(previous == installed, "Current release differs")

    def snapshot(self):
        self.verify_previous_release()
        result = probe(self.previous, ["connect", "--state-dir", str(self.state), "--url",
                                     f"http://127.0.0.1:{self.port}/mcp"])
        db = sqlite3.connect((self.state / "rdc.sqlite3").as_uri()+"?mode=ro", uri=True, timeout=1)
        try:
            active = db.execute("SELECT EXISTS(SELECT 1 FROM jobs WHERE status IN "
                                "('queued','starting','running','cancelling'))").fetchone()[0]
            approvals = db.execute("SELECT EXISTS(SELECT 1 FROM approvals WHERE status IN "
                                   "('pending','executing'))").fetchone()[0]
            result["busy"] |= bool(active or approvals)
        finally:
            db.close()
        return result

    def gateway_ok(self, local):
        remote = probe(self.gateway, [], True)
        return (all(remote[k] == local[k] for k in ("device", "version", "paused"))
                and set(local["receipts"]).issubset(remote["receipts"]))

    def replace(self, desired):
        require(self.agent.read_bytes() in (self.original, self.updated), "External service change")
        if self.loaded():
            self.ctl("bootout", self.unit).check_returncode()
        for _ in range(20):
            if not self.loaded():
                break
            time.sleep(.25)
        else:
            raise RuntimeError("Service still unloading")
        require(self.agent.read_bytes() in (self.original, self.updated), "External service change")
        atomic(self.agent, desired, self.mode)
        for _ in range(8):
            if self.ctl("bootstrap", self.domain, str(self.agent)).returncode == 0 or self.loaded():
                return
            time.sleep(.5)
        raise RuntimeError("Service did not load")

    def switch(self):
        self.verify_release()
        self.verify_previous_release()
        require(self.agent.read_bytes() == self.original, "Service changed before update")
        self.replace(self.updated)

    def restore(self):
        self.verify_previous_release()
        self.replace(self.original)


def update_request_identity(request, old, new, apply, verify_release, gateway_client):
    require(type(request) is str and type(old) is str and type(new) is str and
            type(apply) is bool, "Invalid update request")
    verify_release = str(verify_release)
    gateway_client = str(gateway_client)
    require(Path(verify_release).is_absolute() and
            Path(gateway_client).is_absolute(),
            "Use owner-configured absolute paths")
    return {
        "schema": 1,
        "request": request,
        "old": old,
        "new": new,
        "apply": apply,
        "verify_release": verify_release,
        "gateway_client": gateway_client,
    }


def require_update_request_identity(previous, identity):
    message = "Request already used for another update"
    require(isinstance(previous, dict), message)
    for field, expected in identity.items():
        require(field in previous, message)
        stored = previous[field]
        require(type(stored) is type(expected) and stored == expected, message)
    try:
        canonical = str(uuid.UUID(previous["request"]))
    except (AttributeError, TypeError, ValueError):
        canonical = None
    require(previous["request"] == canonical == identity["request"], message)
    for field in ("verify_release", "gateway_client"):
        require(Path(previous[field]).is_absolute(), message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("old", "new", "request"):
        parser.add_argument("--"+name, required=True)
    for name in ("verify-release", "gateway-client"):
        parser.add_argument("--"+name, required=True, type=Path)
    parser.add_argument("--apply", action="store_true")
    parser.add_argument("--handoff", action="store_true",
                        help="queue a single independent macOS installer invocation")
    parser.add_argument("--consume", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    require(not (args.handoff and args.consume), "macOS handoff only")
    request = str(uuid.UUID(args.request))
    identity = update_request_identity(request, args.old, args.new, args.apply,
                                        args.verify_release, args.gateway_client)
    root = Path.home() / ".local/share/rdc/update-receipts"
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    directory = root / request
    receipt = directory / "status.json"
    try:
        directory.mkdir(mode=0o700)
    except FileExistsError:
        require(receipt.is_file(), "Original handoff uncertain. Inspect it before proceeding.")
        previous = json.loads(receipt.read_text())
        require_update_request_identity(previous, identity)
        if not args.consume or previous["phase"] != "submitted":
            print(json.dumps(previous))
            return 0 if previous["phase"] in ("committed", "preflight_only") else 2
        # Exclusive consumption also protects against two delayed scheduler starts.
        (directory / "consumed").touch(exist_ok=False)
    else:
        require(not args.consume, "No prior installer handoff")

    def record(phase):
        entry = dict(identity)
        entry.update(phase=phase, timestamp=time.time())
        atomic(receipt, json.dumps(entry).encode())
        if not args.consume:
            print(json.dumps(entry), flush=True)

    if args.handoff:
        require(not args.consume and sys.platform == "darwin", "macOS handoff only")
        # Persist before dispatch. Uncertain scheduler acknowledgements never resubmit.
        record("submitted")
        command = [sys.executable, "-I", "-B", "-m", "rdc.macos_worker_update",
                   "--old", identity["old"], "--new", identity["new"],
                   "--request", identity["request"],
                   "--verify-release", identity["verify_release"],
                   "--gateway-client", identity["gateway_client"], "--consume"]
        if identity["apply"]:
            command.append("--apply")
        subprocess.run(["/bin/launchctl", "submit", "-l", "org.tocministries.rdc.update." + request,
                        "--", *command], check=True, timeout=10, capture_output=True)
        return 0
    record("received")
    agent = Path.home() / "Library/LaunchAgents/com.tocministries.rdc.vps-worker.plist"
    try:
        # A second installer must never preflight during an in-progress change.
        import fcntl
        lock = os.open(root / "installer.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BaseException:
            os.close(lock)
            raise
        try:
            adapter = MacWorker(agent, args.old, args.new, args.verify_release, args.gateway_client, directory)
            if not args.apply:
                adapter.preflight()
                record("preflight_only")
                return 0
            return 0 if transition(adapter, record) else 2
        finally:
            os.close(lock)
    except Exception:
        if json.loads(receipt.read_text())["phase"] == "received":
            record("preflight_failed")
        return 2

if __name__ == "__main__":
    raise SystemExit(main())
