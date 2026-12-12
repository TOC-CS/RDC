"""Opt-in, fixed-path native terminal helper validation and spec checks."""

import math
import os
import stat
import sys
from pathlib import Path


ENV_NAME = 'RDC_NATIVE_TERMINAL'
MAX_TIMEOUT_SECONDS = 604800
_HELPER_PARTS = (
    'native', 'terminal-capture', 'target', 'release',
    'rdc-terminal-bridge',
)


def package_root():
    return Path(__file__).resolve().parent.parent


def helper_path():
    root = package_root()
    checkout = root.joinpath(*_HELPER_PARTS)
    try:
        checkout.lstat()
    except FileNotFoundError:
        return root / 'rdc' / 'native' / 'rdc-terminal-bridge'
    return checkout


def requested():
    return (sys.platform == 'darwin'
            and os.environ.get(ENV_NAME) == '1')


def _within(path, directory):
    try:
        path.relative_to(directory)
        return True
    except ValueError:
        return False


def _safe_checkout_directory(path, euid):
    info = os.lstat(path)
    if not stat.S_ISDIR(info.st_mode) or stat.S_ISLNK(info.st_mode):
        return False
    if info.st_uid != euid:
        return False
    return not (info.st_mode & 0o022)


def _checkout_directories_safe(root, helper, euid):
    try:
        relative = helper.parent.relative_to(root)
    except ValueError:
        return False
    paths = [root]
    current = root
    for part in relative.parts:
        current = current / part
        paths.append(current)
    return all(_safe_checkout_directory(path, euid) for path in paths)


def _safe_ancestors(root, euid):
    home = Path.home().resolve()
    # A canonical home may be reached through a symlinked /tmp, /var, or
    # user-managed path. Compare resolved paths, and still inspect every
    # ancestor so an unsafe directory cannot replace the checkout.
    home_is_anchor = home != Path(home.anchor)
    under_home = home_is_anchor and _within(root, home)
    for parent in root.parents:
        info = os.lstat(parent)
        if not stat.S_ISDIR(info.st_mode) or stat.S_ISLNK(info.st_mode):
            return False
        in_home = under_home and (
            parent == home or _within(parent, home))
        if in_home:
            if info.st_uid != euid or info.st_mode & 0o022:
                return False
        else:
            if info.st_uid not in (0, euid):
                return False
            if info.st_mode & 0o022:
                if not (info.st_mode & stat.S_ISVTX
                        and info.st_uid in (0, euid)):
                    return False
    return True


def _validated_helper():
    euid = os.geteuid()
    root = package_root()
    candidate = helper_path()
    info = os.lstat(candidate)
    if not stat.S_ISREG(info.st_mode) or stat.S_ISLNK(info.st_mode):
        return None
    if info.st_uid != euid:
        return None
    if info.st_mode & 0o022:
        return None
    if not info.st_mode & 0o111:
        return None
    if not _checkout_directories_safe(root, candidate, euid):
        return None
    if not _safe_ancestors(root, euid):
        return None
    if not os.access(candidate, os.X_OK):
        return None
    return candidate


def validated_helper():
    if not requested():
        return None
    try:
        return _validated_helper()
    except Exception:
        return None


def supported_spec(payload):
    if not isinstance(payload, dict):
        return False
    argv = payload.get('argv')
    if not isinstance(argv, list) or not argv:
        return False
    if any(not isinstance(argument, str) for argument in argv):
        return False
    cwd = payload.get('cwd')
    if not isinstance(cwd, str) or not cwd:
        return False
    timeout = payload.get('timeout')
    if isinstance(timeout, bool):
        return False
    if isinstance(timeout, int):
        if not 0 < timeout <= MAX_TIMEOUT_SECONDS:
            return False
    elif isinstance(timeout, float):
        if not math.isfinite(timeout) or not 0 < timeout <= MAX_TIMEOUT_SECONDS:
            return False
    else:
        return False
    limit = payload.get('max_output_bytes')
    if isinstance(limit, bool) or not isinstance(limit, int) or limit < 0:
        return False
    return True
