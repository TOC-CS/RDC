"""Genuine local macOS owner authentication; no unattended grant path."""
from pathlib import Path
import os
import platform
import subprocess
import sys
import tempfile


def authenticate_owner(duration_minutes, *, chrome=False):
    """Return true only after the OS authenticates the local owner."""
    if (sys.platform != 'darwin' or type(duration_minutes) is not int
            or not 15 <= duration_minutes <= 480):
        return False
    source = Path(__file__).with_name('native') / 'OwnerAuthorization.swift'
    arch = platform.machine()
    if not source.is_file() or arch not in ('arm64', 'x86_64'):
        return False
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(('DYLD_', 'LD_', 'AWS_'))
           and k not in ('CPATH', 'C_INCLUDE_PATH', 'CPLUS_INCLUDE_PATH',
                         'OBJC_INCLUDE_PATH', 'LIBRARY_PATH')}
    try:
        with tempfile.TemporaryDirectory(prefix='rdc-owner-auth-') as directory:
            executable = Path(directory) / 'owner-auth'
            compiled = subprocess.run(
                ['/usr/bin/xcrun', 'swiftc', '-parse-as-library', '-O',
                 '-target', arch + '-apple-macosx14.0', str(source), '-o', str(executable)],
                env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, timeout=90, check=False)
            if compiled.returncode != 0:
                return False
            result = subprocess.run(
                [str(executable), str(duration_minutes)] + (["chrome"] if chrome else []), env=env,
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, timeout=125, check=False)
            return result.returncode == 0
    except (OSError, subprocess.SubprocessError):
        return False
