"""Exercise the installed worker and relay using only disposable local files."""

import base64
import hashlib
import json
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace


def digest(data):
    return hashlib.sha256(data).hexdigest()


async def exercise(restart):
    import anyio
    import mcp
    from mcp.shared.memory import create_client_server_memory_streams
    from rdc.config import Settings
    from rdc.engine import Engine
    from rdc.relay import Journal, Operation, RelayPump
    from rdc.server import create_mcp_server

    root = Path.cwd()
    inputs = root / "inputs"
    engine = Engine(Settings(root / "state", [inputs], browser_backend="disabled"))
    journal = Journal(root / "journal.sqlite3", "installed-recovery")
    reads = []
    original = engine.files.read

    def counted(*args, **kwargs):
        reads.append(1)
        if restart:
            raise AssertionError("Recovery attempted another file read")
        return original(*args, **kwargs)

    engine.files.read = counted
    try:
        journal.recover()
        server = create_mcp_server(engine)
        async with create_client_server_memory_streams() as (client, service), anyio.create_task_group() as group:
            group.start_soon(server.run, *service, server.create_initialization_options())
            async with mcp.ClientSession(*client) as session:
                await session.initialize()
                catalog = {
                    tool.name: tool.model_dump(by_alias=True)["inputSchema"]
                    for tool in (await session.list_tools()).tools
                }
                settings = SimpleNamespace(
                    device_id="local-ci", allowed_tools={"rdc_file_read"}, tool_timeout=5
                )
                pump = RelayPump(settings, journal, None, session, catalog)
                for label in ("one", "two"):
                    path = inputs / label
                    request = root / (label + ".json")
                    proof = root / (label + ".reply")
                    now = int(time.time() * 1000)
                    if restart:
                        assert not path.exists()
                    else:
                        args = dict(file_path=str(path), mode="bytes",
                                    expected_sha256=digest(path.read_bytes()))
                        body = json.dumps(dict(name="rdc_file_read", arguments=args))
                        request.write_text(json.dumps(dict(
                            operation_id="read-" + label, claim_id="claim-" + label,
                            request_json=body, request_sha256=digest(body.encode()),
                            expires_at_ms=now + 300000,
                        )))
                    wire = json.loads(request.read_text())
                    op = Operation.from_wire(wire, now)
                    await pump.handle(op)
                    row = journal.get(op.operation_id)
                    assert row["state"] == "ready"
                    raw = row["result_json"].encode()
                    result = json.loads(raw)["structuredContent"]
                    data = base64.b64decode(result["data_base64"], validate=True)
                    expected = json.loads(wire["request_json"])["arguments"]["expected_sha256"]
                    assert digest(data) == expected == result["sha256"]
                    assert len(data) == result["size"] and not result["truncated"]
                    if not restart:
                        proof.write_bytes(raw)
                    assert proof.read_bytes() == raw
            group.cancel_scope.cancel()
        assert len(reads) == (0 if restart else 2), len(reads)
        assert all(Path(module.__file__).resolve().is_relative_to(Path(sys.prefix).resolve())
                   for name, module in sys.modules.items()
                   if name == "rdc" or name.startswith("rdc."))
        print("restart" if restart else "first", "actual file reads", len(reads), flush=True)
    finally:
        journal.close()
        engine.close()


def main():
    if not __debug__ or sys.prefix == sys.base_prefix:
        raise SystemExit("Use an isolated installed environment with assertions enabled")
    if len(sys.argv) > 1:
        import anyio
        if sys.argv[1:] not in (["first"], ["restart"]):
            raise SystemExit("Unexpected phase")
        anyio.run(exercise, sys.argv[1] == "restart")
        return
    with tempfile.TemporaryDirectory(prefix="rdc-installed-recovery-") as tmp:
        root = Path(tmp).resolve()
        inputs = root / "inputs"
        inputs.mkdir()
        for name, size in (("one", 4170), ("two", 8193)):
            (inputs / name).write_bytes(secrets.token_bytes(size))
        for phase in ("first", "restart"):
            if phase == "restart":
                for path in inputs.iterdir():
                    path.unlink()
            subprocess.run([sys.executable, "-I", "-B", str(Path(__file__).resolve()), phase],
                           cwd=root, timeout=90, check=True)
    print("Two byte-identical replies recovered after process restart")


if __name__ == "__main__":
    main()
