"""Check an actual worker install and its same-version generic rollback."""
import json
from pathlib import Path
import subprocess
import sys

import rdc
from rdc.config import Settings
from rdc.engine import Engine


def check(kind):
    if not __debug__ or kind not in ("native", "generic"):
        raise SystemExit("Require assertions and native or generic")
    env = Path(sys.prefix).resolve()
    package = Path(rdc.__file__).resolve().parent
    assert sys.prefix != sys.base_prefix and package.is_relative_to(env)
    cli = env / "bin/rdc-connect"
    files = [cli, package / "native/rdc-connect-native", package / "native/connect-build.json"]
    root = Path.cwd()
    engine = Engine(Settings(root / "state", [root], browser_backend="disabled"))
    try:
        ordinary = engine.call("rdc_system_status", {})
        assert ordinary["ok"] and "connect_profile" not in ordinary
        result = engine.call("rdc_system_status", {"include_connect_profile": True})
        if kind == "native":
            assert all(p.is_file() for p in files)
            profile = json.loads(subprocess.check_output([cli], timeout=15))
            assert profile == dict(protocol=1, profile_schema=1, metadata_valid=True)
            assert result["ok"] and result["connect_profile"] == dict(
                profile, scope="local_metadata_only"
            )
        else:
            assert all(not p.exists() and not p.is_symlink() for p in files)
            assert result["error"]["code"] == "connect_profile_unavailable"
    finally:
        engine.close()
    print(kind, "installed worker and payload checks passed")


if __name__ == "__main__":
    check(sys.argv[1])
