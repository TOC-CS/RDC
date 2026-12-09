"""Disposable SQLite lifecycle registry around the existing Rust transition.

Only fixture metadata is written. No installation, runtime execution, owner
grants or release trust are established. Use an owner-controlled static local
directory; this is not protection against hostile filesystem replacement.
"""
from contextlib import contextmanager
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import subprocess

from review_signed_catalog import _check_directory_path, _require_pin, _selector_digest

_LIMIT = 524288
_APPLICATION_ID = 0x52444346
_STATE_FIELDS = {"schema", "scope", "instance_id", "generation", "owners",
                 "active", "previous", "pending"}
_RESULT_FIELDS = {"schema", "scope", "effect", "install_authorized",
                  "pairing_authorized", "operation_authorized"}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def canonical(value):
    try:
        data = json.dumps(value, sort_keys=True, separators=(",", ":"),
                          ensure_ascii=True, allow_nan=False).encode("ascii")
    except (TypeError, ValueError, RecursionError):
        raise ValueError("invalid fixture document") from None
    require(len(data) <= _LIMIT, "fixture document too large")
    return data


def strict_object(pairs):
    result = {}
    for k, v in pairs:
        require(k not in result, "duplicate fixture field")
        result[k] = v
    return result


def reject_constant(_):
    raise ValueError("nonfinite fixture value")


def decode(data):
    require(isinstance(data, bytes) and len(data) <= _LIMIT,
            "invalid fixture document size")
    try:
        return json.loads(data, object_pairs_hook=strict_object,
                          parse_constant=reject_constant)
    except (UnicodeError, ValueError, RecursionError):
        raise ValueError("invalid fixture document") from None


def identifier(value, prefix):
    return (type(value) is str and value.startswith(prefix)
            and len(prefix) < len(value) <= 80
            and re.fullmatch(r"[a-z0-9][a-z0-9-]*[a-z0-9]", value) is not None)


def valid_root_name(path):
    return isinstance(path, Path) and path.is_absolute() and ".." not in path.parts \
        and identifier(path.name, "rdc-lifecycle-fixture-")


def owned_private(path, directory=False):
    info = path.lstat()
    expected = stat.S_ISDIR if directory else stat.S_ISREG
    require(expected(info.st_mode) and info.st_uid == os.getuid()
            and not (info.st_mode & 0o077), "fixture path must be private and owned")


def validate_state(state):
    require(type(state) is dict and set(state) == _STATE_FIELDS,
            "invalid fixture state")
    require(type(state["schema"]) is int and state["schema"] == 1
            and state["scope"] == "development_fixture"
            and identifier(state["instance_id"], "fixture-")
            and type(state["generation"]) is int
            and 0 <= state["generation"] < 2**64,
            "invalid fixture state scope")


def validate_result(result):
    require(type(result) is dict and set(result) == _RESULT_FIELDS,
            "invalid fixture result")
    require(type(result["schema"]) is int and result["schema"] == 1
            and result["scope"] == "development_fixture"
            and isinstance(result["effect"], str)
            and all(result[k] is False for k in (
                "install_authorized", "pairing_authorized", "operation_authorized")),
            "invalid fixture result authority")


class FixtureRegistry:
    def __init__(self, root, selector, selector_sha256):
        require(valid_root_name(root), "fixture-only directory required")
        _require_pin(selector_sha256)
        self.root = root
        self.selector = selector
        self.selector_sha256 = selector_sha256
        self.db_path = root / "development-fixture.sqlite3"
        try:
            with self._connection() as db:
                self._state(db)
        except (OSError, sqlite3.Error):
            raise ValueError("fixture registry unavailable") from None

    @classmethod
    def create(cls, root, selector, selector_sha256, instance_id):
        require(valid_root_name(root) and identifier(instance_id, "fixture-"),
                "fixture-only identity required")
        _require_pin(selector_sha256)
        require(hmac.compare_digest(_selector_digest(selector), selector_sha256),
                "fixture selector digest mismatch")
        try:
            _check_directory_path(root.parent)
            root.mkdir(mode=0o700, exist_ok=False)
            owned_private(root, directory=True)
            path = root / "development-fixture.sqlite3"
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            os.close(fd)
            db = sqlite3.connect(path.as_uri() + "?mode=rw", uri=True,
                                 isolation_level=None, timeout=5)
            try:
                db.execute("PRAGMA journal_mode=DELETE")
                db.execute("PRAGMA synchronous=FULL")
                db.execute("BEGIN IMMEDIATE")
                db.execute(f"PRAGMA application_id={_APPLICATION_ID}")
                db.execute("PRAGMA user_version=1")
                db.execute("CREATE TABLE fixture_identity (id INTEGER PRIMARY KEY CHECK(id=1), instance_id TEXT NOT NULL, selector_sha256 TEXT NOT NULL)")
                db.execute("INSERT INTO fixture_identity VALUES (1, ?, ?)", (instance_id, selector_sha256))
                db.execute("CREATE TABLE fixture_state (id INTEGER PRIMARY KEY CHECK(id=1), document BLOB NOT NULL)")
                db.execute("CREATE TABLE fixture_operations (operation_id TEXT PRIMARY KEY, request BLOB NOT NULL, receipt BLOB NOT NULL)")
                initial = {"schema": 1, "scope": "development_fixture",
                           "instance_id": instance_id, "generation": 0,
                           "owners": [], "active": None, "previous": None, "pending": None}
                db.execute("INSERT INTO fixture_state VALUES (1, ?)", (canonical(initial),))
                db.commit()
            finally:
                db.close()
        except (OSError, sqlite3.Error):
            # Preserve any incomplete new fixture for diagnosis. Never delete
            # an existing directory or adopt an unknown database.
            raise ValueError("fixture registry creation failed") from None
        return cls(root, selector, selector_sha256)

    @contextmanager
    def _connection(self):
        _check_directory_path(self.root)
        owned_private(self.root, directory=True)
        owned_private(self.db_path)
        # SQLite may create a rollback journal. Existing sidecars cannot
        # redirect the private fixture writes through a symlink.
        for suffix in ("-journal", "-wal", "-shm"):
            sidecar = self.db_path.with_name(self.db_path.name + suffix)
            if os.path.lexists(sidecar):
                owned_private(sidecar)
        db = sqlite3.connect(self.db_path.as_uri() + "?mode=rw", uri=True,
                             isolation_level=None, timeout=5)
        try:
            require(db.execute("PRAGMA application_id").fetchone()[0] == _APPLICATION_ID
                    and db.execute("PRAGMA user_version").fetchone()[0] == 1
                    and db.execute("PRAGMA journal_mode").fetchone()[0] == "delete",
                    "unrecognized fixture database")
            db.execute("PRAGMA trusted_schema=OFF")
            db.execute("PRAGMA synchronous=FULL")
            identities = db.execute("SELECT id, instance_id, selector_sha256 FROM fixture_identity").fetchall()
            require(len(identities) == 1 and identities[0][0] == 1
                    and hmac.compare_digest(identities[0][2], self.selector_sha256)
                    and identities[0][1] == self._state(db)["instance_id"],
                    "fixture registry identity or selector pin mismatch")
            yield db
        finally:
            db.close()

    @staticmethod
    def _state(db):
        rows = db.execute("SELECT id, document FROM fixture_state").fetchall()
        require(len(rows) == 1 and rows[0][0] == 1, "invalid fixture state rows")
        state = decode(rows[0][1])
        validate_state(state)
        return state

    @staticmethod
    def _original(db, operation_id):
        row = db.execute("SELECT request, receipt FROM fixture_operations WHERE operation_id=?",
                         (operation_id,)).fetchone()
        if row is None:
            return None
        request_bytes, receipt_bytes = row
        original = decode(receipt_bytes)
        require(type(original) is dict and set(original) ==
                {"operation_id", "request_sha256", "state", "result"},
                "invalid original fixture receipt")
        require(original["operation_id"] == operation_id
                and original["request_sha256"] == hashlib.sha256(request_bytes).hexdigest(),
                "original fixture receipt mismatch")
        validate_state(original["state"])
        validate_result(original["result"])
        current = FixtureRegistry._state(db)
        require(original["state"]["instance_id"] == current["instance_id"]
                and original["state"]["generation"] <= current["generation"],
                "original receipt does not belong to current fixture")
        return request_bytes, original

    def state(self):
        with self._connection() as db:
            return self._state(db)

    def operation_count(self):
        with self._connection() as db:
            return db.execute("SELECT COUNT(*) FROM fixture_operations").fetchone()[0]

    def recover(self, operation_id):
        require(identifier(operation_id, "op-"), "invalid fixture operation identity")
        with self._connection() as db:
            row = self._original(db, operation_id)
            return None if row is None else row[1]

    def _transition(self, state, request):
        require(hmac.compare_digest(_selector_digest(self.selector), self.selector_sha256),
                "fixture selector digest mismatch")
        data = canonical({"state": state, "request": request})
        try:
            result = subprocess.run(
                [str(self.selector), "--fixture-lifecycle-transition"],
                input=data, capture_output=True, timeout=20, check=False,
                env={"LC_ALL": "C", "LANG": "C"})
        except (OSError, subprocess.SubprocessError):
            raise ValueError("fixture transition unavailable") from None
        require(result.returncode == 0 and not result.stderr, "fixture transition rejected")
        output = decode(result.stdout)
        require(type(output) is dict and set(output) == {"state", "result"},
                "invalid fixture transition envelope")
        validate_state(output["state"])
        validate_result(output["result"])
        new = output["state"]
        require(new["instance_id"] == state["instance_id"], "fixture identity changed")
        require(new["generation"] == state["generation"] +
                int(canonical(new) != canonical(state)), "invalid fixture generation")
        return output

    def apply(self, operation_id, request, *, _fault=None):
        """Commit fixture state and original receipt together. Fault hook is
        exclusively for process-interruption tests; no runtime side effects."""
        require(identifier(operation_id, "op-"), "invalid fixture operation identity")
        require(type(request) is dict, "invalid fixture request")
        request_bytes = canonical(request)
        # The exact canonical bytes are both evaluated and journaled, even
        # if the caller mutates its original object after this point.
        request = decode(request_bytes)
        try:
            with self._connection() as db:
                db.execute("BEGIN IMMEDIATE")
                original = self._original(db, operation_id)
                if original is not None:
                    require(hmac.compare_digest(original[0], request_bytes),
                            "conflicting fixture operation identity")
                    db.commit()
                    return original[1]
                require(db.execute("SELECT COUNT(*) FROM fixture_operations").fetchone()[0] < 512,
                        "fixture journal limit; retain existing receipts")
                old = self._state(db)
                output = self._transition(old, request)
                receipt = {"operation_id": operation_id,
                           "request_sha256": hashlib.sha256(request_bytes).hexdigest(),
                           "state": output["state"], "result": output["result"]}
                db.execute("UPDATE fixture_state SET document=? WHERE id=1",
                           (canonical(output["state"]),))
                db.execute("INSERT INTO fixture_operations VALUES (?, ?, ?)",
                           (operation_id, request_bytes, canonical(receipt)))
                if _fault is not None:
                    _fault("before_commit")
                db.commit()
                if _fault is not None:
                    _fault("after_commit")
                return receipt
        except (OSError, sqlite3.Error):
            raise ValueError("fixture transaction unavailable; recover original") from None
