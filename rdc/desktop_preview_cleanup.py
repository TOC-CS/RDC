"""Owner-local migration of private image files left by older macOS preview workers."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import time
from uuid import UUID


def _uuid4(text):
    try:
        value = UUID(text)
    except ValueError:
        return False
    return value.version == 4 and str(value) == text


def _private(info):
    return info.st_uid == os.getuid() and not info.st_mode & 0o077


@contextmanager
def _directory(name, *, parent=None):
    fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
    try:
        if not _private(os.fstat(fd)):
            raise ValueError("RDC preview maintenance requires private owner directories.")
        yield fd
    finally:
        os.close(fd)


def _helper_running():
    # Read executable names only. Process arguments and environment can contain secrets.
    result = subprocess.run(["/bin/ps", "-U", str(os.getuid()), "-o", "comm="],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=5, check=True)
    names = [os.path.basename(line.strip()) for line in result.stdout.splitlines() if line.strip()]
    if not names:
        raise RuntimeError("Unable to verify that the previous viewer has stopped.")
    return any(name.startswith(b"rdc-desktop-pre") for name in names)


def _ensure_stopped(retired_pid):
    if type(retired_pid) is not int or retired_pid < 2:
        raise ValueError("Supply the verified, retired worker PID before applying migration.")
    try:
        os.kill(retired_pid, 0)
    except ProcessLookupError:
        pass
    else:
        raise RuntimeError("The recorded previous worker PID is still active.")
    if _helper_running():
        raise RuntimeError("An RDC preview helper is active. The migration was deferred.")


def _identity(info):
    return (info.st_dev, info.st_ino, info.st_mode, info.st_uid, info.st_nlink,
            info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def _scan(fd, cutoff):
    before = os.fstat(fd)
    frames = {}
    recent = max(before.st_ctime_ns, before.st_mtime_ns) > cutoff
    for name in os.listdir(fd):
        frame = name == "frame.json" or (name.startswith(".") and name.endswith(".tmp")
                                         and _uuid4(name[1:-4]))
        if not frame and name not in {"status.json", ".status.tmp"}:
            return "unsafe_directories", {}
        info = os.stat(name, dir_fd=fd, follow_symlinks=False)
        limit = 12 * 1024 * 1024 if frame else 1024
        if (not stat.S_ISREG(info.st_mode) or not _private(info)
                or info.st_nlink != 1 or info.st_size > limit):
            return "unsafe_directories", {}
        recent |= max(info.st_ctime_ns, info.st_mtime_ns) > cutoff
        if frame:
            frames[name] = _identity(info)
    if not frames:
        return None, {}
    if recent:
        return "recent_directories", {}
    if _identity(before) != _identity(os.fstat(fd)):
        return "changed_directories", {}
    return None, frames


def _sweep(root, cutoff, apply, retired_pid, report):
    candidates = {}
    for name in os.listdir(root):
        if not _uuid4(name):
            continue
        try:
            with _directory(name, parent=root) as fd:
                identity = _identity(os.fstat(fd))
                reason, frames = _scan(fd, cutoff)
        except FileNotFoundError:
            report["changed_directories"] += 1
            continue
        except (NotADirectoryError, PermissionError, ValueError):
            report["unsafe_directories"] += 1
            continue
        if reason:
            report[reason] += 1
        elif frames:
            candidates[name] = identity, frames
            report["eligible_files"] += len(frames)
    if not apply or not candidates:
        return

    _ensure_stopped(retired_pid)
    for name, (directory, files) in candidates.items():
        try:
            with _directory(name, parent=root) as fd:
                if _identity(os.fstat(fd)) != directory or _scan(fd, cutoff) != (None, files):
                    report["changed_directories"] += 1
                    continue
                for entry, original in files.items():
                    linked = os.stat(name, dir_fd=root, follow_symlinks=False)
                    target = os.stat(entry, dir_fd=fd, follow_symlinks=False)
                    if ((linked.st_dev, linked.st_ino) != directory[:2] or _identity(target) != original):
                        report["changed_directories"] += 1
                        break
                    os.unlink(entry, dir_fd=fd)
                    report["removed_files"] += 1
        except (FileNotFoundError, NotADirectoryError, PermissionError, ValueError):
            report["changed_directories"] += 1


def clean_legacy_frames(state_dir, before_ns, *, apply=False, retired_pid=None):
    """Inspect names/metadata only. Apply after the guarded worker replacement."""
    if type(before_ns) is not int or not 0 < before_ns <= time.time_ns():
        raise ValueError("Use the Mac's observed cutover time in nanoseconds.")
    if apply:
        _ensure_stopped(retired_pid)
    state = Path(state_dir)
    if not state.is_absolute() or state.resolve(strict=True) != state:
        raise ValueError("Select the canonical private RDC state directory.")
    report = dict(eligible_files=0, removed_files=0, unsafe_directories=0,
                  recent_directories=0, changed_directories=0)
    with _directory(state) as parent:
        try:
            root = os.stat("desktop-preview-helper", dir_fd=parent, follow_symlinks=False)
        except FileNotFoundError:
            return report
        if not stat.S_ISDIR(root.st_mode) or not _private(root):
            raise ValueError("The preview helper root must be a private owner directory.")
        with _directory("desktop-preview-helper", parent=parent) as fd:
            if not os.path.samestat(root, os.fstat(fd)):
                raise RuntimeError("The preview helper root changed.")
            _sweep(fd, before_ns, apply, retired_pid, report)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state-dir", required=True, type=Path)
    parser.add_argument("--before-ns", required=True, type=int)
    parser.add_argument("--retired-pid", type=int)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("Native preview migration requires the Mac that owns the state directory.")
    try:
        report = clean_legacy_frames(args.state_dir, args.before_ns, apply=args.apply,
                                     retired_pid=args.retired_pid)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f"Preview migration deferred ({type(error).__name__}).", file=sys.stderr)
        return 1
    print(json.dumps(report, sort_keys=True))
    return int(bool(report["unsafe_directories"] or report["changed_directories"] or report["recent_directories"]))


if __name__ == "__main__":
    raise SystemExit(main())
