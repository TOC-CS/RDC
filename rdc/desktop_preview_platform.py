"""Deployment floor for the optional native display-only preview.

This is a platform eligibility check, not a promise that the native helper
has been installed, compiled, or granted capture permission.
"""
import platform
import re
import sys

NATIVE_PREVIEW_MINIMUM_MAJOR = 14
NATIVE_PREVIEW_PLATFORM_MESSAGE = (
    "Native desktop preview requires macOS 14 or later on arm64 or x86_64. "
    "Use the embedded preview for an exact supported source instead."
)


def native_preview_supported():
    if sys.platform != "darwin":
        return False
    try:
        version = platform.mac_ver()[0]
        if not isinstance(version, str) or not re.fullmatch(r"[0-9]+(?:\.[0-9]+){0,2}", version):
            return False
        return (int(version.split(".")[0]) >= NATIVE_PREVIEW_MINIMUM_MAJOR
                and platform.machine() in ("arm64", "x86_64"))
    except (OSError, ValueError, TypeError, IndexError):
        return False
