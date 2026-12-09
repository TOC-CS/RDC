"""Development-only, read-only candidate review. Filesystem checks are point-in-time
for owner-controlled static paths, not protection against concurrent mutation."""

import argparse
import hashlib
import hmac
import json
import os
import pathlib
import stat
import subprocess
import sys

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

_CATALOG_LIMIT = 524288
_SELECTOR_LIMIT = 64 * 1024 * 1024
_PREFIX = b"RDC-CANDIDATE-CATALOG-V1\x00"
_HEX = frozenset("0123456789abcdef")
_ERROR = "candidate review failed"


def _fail() -> None:
    raise ValueError(_ERROR)


def _require_pin(pin: str) -> None:
    if type(pin) is not str or len(pin) != 64 or any(c not in _HEX for c in pin):
        _fail()


def verify_catalog_signature(
    catalog: bytes, signature: bytes, public_key: bytes, trusted_key_sha256: str
) -> str:
    """Verify the pinned raw Ed25519 key and detached catalog signature."""
    if type(catalog) is not bytes or not (0 < len(catalog) <= _CATALOG_LIMIT):
        _fail()
    if type(signature) is not bytes or len(signature) != 64:
        _fail()
    if type(public_key) is not bytes or len(public_key) != 32:
        _fail()
    _require_pin(trusted_key_sha256)
    key_digest = hashlib.sha256(public_key).hexdigest()
    if not hmac.compare_digest(key_digest, trusted_key_sha256):
        _fail()
    try:
        key = Ed25519PublicKey.from_public_bytes(public_key)
        key.verify(signature, _PREFIX + catalog)
    except (InvalidSignature, ValueError):
        raise ValueError(_ERROR) from None
    return hashlib.sha256(catalog).hexdigest()


def _check_path(path: pathlib.Path) -> None:
    if (
        not isinstance(path, pathlib.Path)
        or not path.is_absolute()
        or ".." in path.parts
    ):
        _fail()
    try:
        for parent in reversed(path.parents):
            if not stat.S_ISDIR(parent.lstat().st_mode):
                _fail()
    except (OSError, ValueError):
        raise ValueError(_ERROR) from None


def _open_regular(path: pathlib.Path):
    _check_path(path)
    fd = -1
    try:
        before = path.lstat()
        if not stat.S_ISREG(before.st_mode):
            _fail()
        fd = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0))
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or _identity(before) != _identity(info):
            _fail()
        stream = os.fdopen(fd, "rb")
        fd = -1
        return stream, info
    except (OSError, ValueError):
        if fd >= 0:
            os.close(fd)
        raise ValueError(_ERROR) from None


def _identity(info):
    return (info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def _read_bounded(path: pathlib.Path, limit: int) -> bytes:
    stream, info = _open_regular(path)
    with stream:
        if info.st_size > limit:
            _fail()
        data = stream.read(limit + 1)
        if _identity(info) != _identity(os.fstat(stream.fileno())):
            _fail()
    if len(data) > limit or len(data) != info.st_size:
        _fail()
    return data


def _check_directory_path(path: pathlib.Path) -> None:
    _check_path(path)
    try:
        mode = path.lstat().st_mode
    except (OSError, ValueError):
        _fail()
    if not stat.S_ISDIR(mode):
        _fail()


def _selector_digest(path: pathlib.Path) -> str:
    stream, info = _open_regular(path)
    with stream:
        if not (0 < info.st_size <= _SELECTOR_LIMIT) or not (info.st_mode & 0o111):
            _fail()
        if not os.access(path, os.X_OK):
            _fail()
        digest = hashlib.sha256()
        total = 0
        while True:
            chunk = stream.read(1024 * 1024)
            if not chunk:
                break
            total += len(chunk)
            if total > _SELECTOR_LIMIT:
                _fail()
            digest.update(chunk)
        if total != info.st_size or _identity(info) != _identity(os.fstat(stream.fileno())):
            _fail()
    return digest.hexdigest()


def _unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            _fail()
        result[key] = value
    return result


def _reject_constant(_):
    _fail()


def _parse_review(data: bytes, catalog_sha256: str) -> tuple[dict, dict]:
    try:
        root = json.loads(data.decode("utf-8"), object_pairs_hook=_unique_object, parse_constant=_reject_constant)
    except (UnicodeDecodeError, ValueError):
        _fail()
    if type(root) is not dict or set(root) != {"host", "review"}:
        _fail()
    host, review = root.get("host"), root.get("review")
    if type(host) is not dict or type(review) is not dict:
        _fail()
    if (
        type(review.get("schema")) is not int
        or review.get("schema") != 1
        or review.get("mode") != "catalog_review_only"
        or review.get("install_authorized") is not False
        or review.get("catalog_sha256") != catalog_sha256
        or "entry" not in review
    ):
        _fail()
    entry = review["entry"]
    if entry is None:
        if review.get("reason") != "no_compatible_candidate":
            _fail()
        for name in (
            "receipt_binding_verified",
            "release_signature_verified",
            "qualification_verified",
        ):
            if name in review and review[name] is not False:
                _fail()
        if "verified_file_count" in review and (
            type(review["verified_file_count"]) is not int
            or review["verified_file_count"] != 0
        ):
            _fail()
    else:
        if type(entry) is not dict:
            _fail()
        files = entry.get("files")
        count = review.get("verified_file_count")
        if (
            review.get("reason")
            != "candidate_files_and_receipt_binding_verified"
            or review.get("receipt_binding_verified") is not True
            or review.get("release_signature_verified") is not False
            or review.get("qualification_verified") is not False
            or type(count) is not int
            or count <= 0
            or type(files) is not list
            or not 1 <= len(files) <= 32
            or count != len(files) + 1
        ):
            _fail()
    return host, review


def review_signed_catalog(
    selector: pathlib.Path,
    selector_sha256: str,
    catalog_path: pathlib.Path,
    signature_path: pathlib.Path,
    public_key_path: pathlib.Path,
    trusted_key_sha256: str,
    packages_root: pathlib.Path,
    destination: pathlib.Path,
) -> dict:
    """Run the pinned native review CLI without installing or writing files."""
    try:
        _require_pin(selector_sha256)
        _require_pin(trusted_key_sha256)
        _check_directory_path(packages_root)
        _check_directory_path(destination)
        catalog = _read_bounded(catalog_path, _CATALOG_LIMIT)
        signature = _read_bounded(signature_path, 64)
        public_key = _read_bounded(public_key_path, 32)
        if len(signature) != 64 or len(public_key) != 32:
            _fail()
        catalog_sha256 = verify_catalog_signature(
            catalog, signature, public_key, trusted_key_sha256
        )
        actual_selector_sha256 = _selector_digest(selector)
        if not hmac.compare_digest(actual_selector_sha256, selector_sha256):
            _fail()
        completed = subprocess.run(
            [
                str(selector),
                "--review-macos",
                str(catalog_path),
                catalog_sha256,
                str(packages_root),
                str(destination),
            ],
            capture_output=True,
            timeout=30,
            check=False,
            env={"LC_ALL": "C", "LANG": "C"},
        )
        if (
            completed.returncode != 0
            or len(completed.stdout) > _CATALOG_LIMIT
            or completed.stderr
        ):
            _fail()
        host, review = _parse_review(completed.stdout, catalog_sha256)
        return {
            "host": host,
            "review": review,
            "signature": {
                "scheme": "ed25519",
                "catalog_signature_verified": True,
                "trusted_key_sha256": trusted_key_sha256,
                "publisher_identity_verified": False,
            },
            "install_authorized": False,
        }
    except Exception:
        raise ValueError(_ERROR) from None


class _Parser(argparse.ArgumentParser):
    def error(self, message: str) -> None:
        raise ValueError(_ERROR)


def main(argv: list[str] | None = None) -> int:
    parser = _Parser(description="Review a signed candidate catalog.", allow_abbrev=False)
    parser.add_argument("--selector", required=True, type=pathlib.Path)
    parser.add_argument("--selector-sha256", required=True)
    parser.add_argument("--catalog", required=True, type=pathlib.Path)
    parser.add_argument("--signature", required=True, type=pathlib.Path)
    parser.add_argument("--public-key", required=True, type=pathlib.Path)
    parser.add_argument("--trusted-key-sha256", required=True)
    parser.add_argument("--packages-root", required=True, type=pathlib.Path)
    parser.add_argument("--destination", required=True, type=pathlib.Path)
    try:
        args = parser.parse_args(argv)
        result = review_signed_catalog(
            args.selector,
            args.selector_sha256,
            args.catalog,
            args.signature,
            args.public_key,
            args.trusted_key_sha256,
            args.packages_root,
            args.destination,
        )
        print(
            json.dumps(
                result, sort_keys=True, separators=(",", ":"), allow_nan=False
            )
        )
    except Exception:
        print(_ERROR, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
