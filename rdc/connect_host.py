"""Explicit local metadata validation. No device selection or transport effects."""
from importlib import import_module
import platform
import subprocess
import threading

from .errors import RDCError

_active = threading.Lock()


def local_profile():
    if not _active.acquire(blocking=False):
        raise RDCError('connect_profile_busy', 'Local profile validation is already running.')
    try:
        try:
            native = import_module('.connect_native', __package__)
            value = native.profile(platform.system(), platform.release(), platform.machine(), 'desktop')
        except (ImportError, OSError, RuntimeError, ValueError, KeyError, TypeError,
                AttributeError, subprocess.SubprocessError) as exc:
            raise RDCError('connect_profile_unavailable',
                           'The native Connect package could not validate this host.') from exc
        expected = {'protocol': 1, 'profile_schema': 1, 'metadata_valid': True}
        if (type(value) is not dict or value != expected or
                any(type(value[k]) is not type(v) for k, v in expected.items())):
            raise RDCError('connect_profile_invalid', 'Unsupported native Connect profile response.')
        return dict(expected, scope='local_metadata_only')
    finally:
        _active.release()
