#!/bin/sh
# Run from the repository root with the target virtual environment's Python.
set -eu
[ "$#" -eq 1 ] || { echo "usage: $0 VENV_PYTHON" >&2; exit 2; }
PYTHON="$1"
PYLIBDIR=$("$PYTHON" -I -c '
import sys
if sys.prefix == sys.base_prefix:
    raise SystemExit("Expected a virtual environment")
print(sys.prefix + "/lib/rdc-native/v1")')
export CARGO_TARGET_DIR="$PWD/native/wave/target" CARGO_NET_OFFLINE=true
cargo fmt --manifest-path native/wave/Cargo.toml -- --check
cargo clippy --manifest-path native/wave/Cargo.toml --locked --all-targets -- -D warnings
cargo test --manifest-path native/wave/Cargo.toml --locked
cargo build --manifest-path native/wave/Cargo.toml --release --locked
mkdir -p "$PYLIBDIR"
TMPBIN=$(mktemp "$PYLIBDIR/.rdc-wave-peaks.XXXXXX")
trap 'rm -f "$TMPBIN"' EXIT
trap 'exit 1' HUP INT TERM
install -m 755 "$CARGO_TARGET_DIR/release/rdc-wave-peaks" "$TMPBIN"
mv -f "$TMPBIN" "$PYLIBDIR/rdc-wave-peaks"
echo "Installed rdc-wave-peaks to $PYLIBDIR/rdc-wave-peaks"
