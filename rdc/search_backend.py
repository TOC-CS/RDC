"""Optional in-process Rust scanner for already-authorized file bytes."""
import ctypes
from functools import lru_cache
from itertools import islice
from pathlib import Path
import sys


LIBRARY_NAME = {"darwin": "libscan.dylib", "win32": "scan.dll"}.get(sys.platform, "libscan.so")


class Hit(ctypes.Structure):
    _fields_ = [("line", ctypes.c_size_t), ("start", ctypes.c_size_t), ("end", ctypes.c_size_t)]


@lru_cache(maxsize=1)
def _native_scan():
    path = Path(sys.prefix) / "lib" / "rdc-native" / "v1" / LIBRARY_NAME
    try:
        scan = ctypes.CDLL(str(path)).rdc_search_v1
    except (OSError, AttributeError):
        return None
    scan.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t,
                     ctypes.POINTER(Hit), ctypes.c_size_t]
    scan.restype = ctypes.c_ssize_t
    return scan


def matching_lines(data, query, remaining):
    """Return at most remaining matching (line number, preview) pairs."""
    scan = _native_scan()
    if scan is None:
        decoded = data.decode("utf-8")
        if query in decoded:
            lines = ((n, line[:2000]) for n, line in enumerate(decoded.splitlines(), 1) if query in line)
            yield from islice(lines, min(remaining, len(data)))
        return

    needle = query.encode("utf-8", errors="surrogatepass")
    capacity = min(remaining, len(data))
    hits = (Hit * capacity)()
    count = scan(data, len(data), needle, len(needle), hits, capacity)
    if count == -1:
        raise UnicodeDecodeError("utf-8", data, 0, min(1, len(data)), "invalid UTF-8")
    if not 0 <= count <= capacity:
        raise RuntimeError("Unexpected result from RDC native search")
    for i in range(count):
        hit = hits[i]
        yield hit.line, data[hit.start:hit.end].decode("utf-8")[:2000]
