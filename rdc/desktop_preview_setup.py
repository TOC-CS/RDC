"""Local owner configuration for the macOS desktop preview."""
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

from .desktop_preview_platform import native_preview_supported, NATIVE_PREVIEW_PLATFORM_MESSAGE


def _checked_fd(path, flags):
    descriptor = os.open(path, flags | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    try:
        info = os.fstat(descriptor)
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or info.st_mode & 0o077 or info.st_nlink != 1):
            raise ValueError("Desktop preview configuration files must be private regular files.")
    except BaseException:
        os.close(descriptor)
        raise
    return descriptor


def _read(path):
    with os.fdopen(_checked_fd(path, os.O_RDONLY), "rb") as stream:
        raw = stream.read(4 * 1024 * 1024 + 1)
        if len(raw) > 4 * 1024 * 1024:
            raise ValueError("Configuration is too large.")
        return raw


def _hash(raw):
    return hashlib.sha256(raw).hexdigest()


def _parse(raw, state):
    from .config import Settings
    try:
        data = json.loads(raw)
        settings = Settings(**data)
    except Exception:
        raise ValueError("The existing RDC configuration is invalid.") from None
    if settings.state_dir != state:
        raise ValueError("Configuration belongs to a different state directory.")
    return data


def _reported(raw, state):
    return {"sha256": _hash(raw), "enabled": _parse(raw, state).get("desktop_preview_enabled", False)}


def _enabled_bytes(raw):
    data = json.loads(raw)
    data["desktop_preview_enabled"] = True
    return (json.dumps(data, indent=2, ensure_ascii=False) + "\n").encode()


def _replace(path, raw, expected):
    fd, name = tempfile.mkstemp(prefix=".desktop-preview-config-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(raw)
            stream.flush()
            os.fsync(stream.fileno())
        if _hash(_read(path)) != expected:
            raise ValueError("Configuration changed before the update.")
        os.replace(name, path)
        directory = os.open(path.parent, os.O_RDONLY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        Path(name).unlink(missing_ok=True)


def desktop_preview_config(state, action, expected=None, backup=None):
    if sys.platform != "darwin":
        raise ValueError("The local desktop preview requires macOS.")
    import fcntl

    state = Path(state).expanduser().absolute()
    info = state.lstat()
    if (not stat.S_ISDIR(info.st_mode) or state.resolve() != state or
            info.st_uid != os.getuid() or info.st_mode & 0o077):
        raise ValueError("Select the owner's private RDC state directory.")
    path = state / "config.json"
    if action == "status":
        return _reported(_read(path), state)
    if action not in {"plan-enable", "enable", "restore"} or not re.fullmatch(r"[0-9a-f]{64}", expected or ""):
        raise ValueError("A matching configuration SHA-256 is required.")
    # On an older macOS version retain status and byte-exact rollback.
    # Refuse a new opt-in before creating a lock, backup, or helper.
    if action in {"plan-enable", "enable"} and not native_preview_supported():
        raise ValueError(NATIVE_PREVIEW_PLATFORM_MESSAGE)
    if action == "plan-enable":
        raw = _read(path)
        current = _reported(raw, state)
        if current["enabled"] or current["sha256"] != expected:
            raise ValueError("The current configuration does not match the planned opt-in.")
        return _reported(_enabled_bytes(raw), state)
    if action == "restore" and not re.fullmatch(r"[0-9a-f]{64}", backup or ""):
        raise ValueError("A matching original configuration SHA-256 is required.")
    lock_fd = _checked_fd(state / ".desktop-preview-config.lock", os.O_RDWR | os.O_CREAT)
    with os.fdopen(lock_fd, "r+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        raw = _read(path)
        current = _reported(raw, state)
        if current["sha256"] != expected:
            raise ValueError("Configuration changed. No update was applied.")
        original_hash = expected if action == "enable" else backup
        original_path = state / (".desktop-preview-original-" + original_hash + ".json")
        if action == "enable":
            if current["enabled"]:
                raise ValueError("Desktop preview is already enabled.")
            try:
                fd = _checked_fd(original_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL)
            except FileExistsError:
                pass
            else:
                with os.fdopen(fd, "wb") as stream:
                    stream.write(raw)
                    stream.flush()
                    os.fsync(stream.fileno())
            if _read(original_path) != raw:
                raise ValueError("Private configuration backup did not verify.")
            result = _enabled_bytes(raw)
        else:
            result = _read(original_path)
            if _hash(result) != original_hash:
                raise ValueError("Private configuration backup did not verify.")
            original = _parse(result, state)
            enabled = dict(original, desktop_preview_enabled=True)
            if not current["enabled"] or original.get("desktop_preview_enabled", False) or json.loads(raw) != enabled:
                raise ValueError("Rollback does not match the preview-only configuration change.")
        _replace(path, result, expected)
        verified = _read(path)
        if verified != result:
            raise ValueError("Configuration changed during verification.")
        return _reported(verified, state)
