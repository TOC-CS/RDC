#!/bin/bash
# Run in a fresh checkout. The native builder preserves any earlier wheel.
set -euo pipefail
unset PYTHONPATH PYTHONHOME PYTHONOPTIMIZE
export PYTHONNOUSERSITE=1 PYTHONDONTWRITEBYTECODE=1 CARGO_BUILD_JOBS=1
cd "$(dirname "$0")/.."
repo=$PWD
test -x "$1"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
tmp=$(cd "$tmp" && pwd -P)
export CARGO_TARGET_DIR="$tmp/target"
python scripts/build_connect_wheel.py
native=("$repo"/dist-connect/*.whl)
test "${#native[@]}" -eq 1 && test -f "${native[0]}" || exit 1
python -m venv "$tmp/env"
py="$tmp/env/bin/python"
"$py" -I -m pip install "${native[0]}"
"$py" -I -m pip check
"$py" scripts/verify_connect_wheel.py "${native[0]}" "$1"
python -m pip wheel --no-build-isolation --no-deps --wheel-dir "$tmp" .
generic=("$tmp"/*-none-any.whl)
test "${#generic[@]}" -eq 1 && test -f "${generic[0]}" || exit 1
cd "$tmp"
"$py" -I "$repo/scripts/check_installed_connect.py" native
# Exercise the executable installed by pip in the disposable environment.
binary=$("$py" -IB - "${native[0]}" <<'PY'
from pathlib import Path
import sys
import sysconfig
import zipfile

member = "rdc/native/rdc-connect-native"
path = (Path(sysconfig.get_path("purelib")) / member).resolve(strict=True)
path.relative_to(Path(sys.prefix).resolve())
with zipfile.ZipFile(sys.argv[1]) as wheel:
    if path.read_bytes() != wheel.read(member):
        raise SystemExit("Installed executable differs from the reviewed wheel")
print(path)
PY
)
"$py" -IB "$repo/scripts/qualify_connect_sessions.py" "$binary" "$1"
"$py" -B "$repo/scripts/check_installed_export.py" "$tmp/env/bin/rdc-connect" "$1"
"$py" -B "$repo/scripts/check_hub.py" "$tmp/env/bin/rdc-connect" "$1"
"$py" -I -B "$repo/scripts/check_installed_recovery.py"
"$py" -I -m pip install --no-index --no-deps --force-reinstall "${generic[0]}"
"$py" -I -m pip check
"$py" -I "$repo/scripts/check_installed_connect.py" generic
