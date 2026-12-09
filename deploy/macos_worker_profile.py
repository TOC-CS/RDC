"""Print a one-shot macOS user service profile for an existing RDC worker."""
import argparse
import hashlib
from pathlib import Path
import plistlib
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--state-dir', required=True, type=Path)
    parser.add_argument('--port', required=True, type=int)
    args = parser.parse_args()
    state = args.state_dir.expanduser().absolute()
    if state.is_symlink() or not (state / 'config.json').is_file():
        parser.error('Choose an initialized worker state directory.')
    if not 1 <= args.port <= 65535:
        parser.error('Port must be between 1 and 65535.')
    state = state.resolve()
    source = Path(__file__).resolve().parents[1]
    # Preserve the virtual environment interpreter path, including its symlink.
    # Stable per-state labels prevent loading two copies of this profile.
    suffix = hashlib.sha256(str(state).encode()).hexdigest()[:24]
    profile = {
        'Label': 'org.toc.rdc.worker.' + suffix,
        'WorkingDirectory': str(source),
        'ProgramArguments': [sys.executable, '-B', '-m', 'rdc', 'serve',
                             '--state-dir', str(state), '--host', '127.0.0.1',
                             '--port', str(args.port)],
        'EnvironmentVariables': {
            'PYTHONPATH': str(source),
            'PATH': '/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin',
        },
        'RunAtLoad': False,
        'KeepAlive': False,
    }
    sys.stdout.buffer.write(plistlib.dumps(profile))


if __name__ == '__main__':
    main()
