"""Bounded, session-scoped reuse of a worker's local SQLite connection."""

import sqlite3
import threading
from collections.abc import Callable, Iterator
from contextlib import contextmanager


class WorkerConnections:
    """Provide fresh checkouts plus one owner-thread reusable session handle."""

    def __init__(self, connect: Callable[[], sqlite3.Connection]) -> None:
        self._connect = connect
        self._lock = threading.Lock()
        self._session_active = False
        self._owner_ident: int | None = None
        self._cached: sqlite3.Connection | None = None
        self._checked_out = False

    @contextmanager
    def session(self) -> Iterator[None]:
        """Open an exclusive connection-reuse scope for the calling thread."""
        ident = threading.get_ident()
        with self._lock:
            if self._session_active:
                raise RuntimeError("a worker connection session is already active")
            self._session_active = True
            self._owner_ident = ident
            self._cached = None
            self._checked_out = False

        try:
            yield None
        except BaseException:
            self._finish_session(suppress_close_error=True)
            raise
        else:
            self._finish_session(suppress_close_error=False)

    @contextmanager
    def connection(self) -> Iterator[sqlite3.Connection]:
        """Run one transaction, reusing only an idle handle owned by this thread."""
        ident = threading.get_ident()
        with self._lock:
            reuse = (
                self._session_active
                and self._owner_ident == ident
                and not self._checked_out
            )
            if reuse:
                self._checked_out = True

        if reuse:
            with self._cached_checkout() as db:
                yield db
        else:
            with self._fresh_checkout() as db:
                yield db

    @contextmanager
    def _fresh_checkout(self) -> Iterator[sqlite3.Connection]:
        db = self._connect()
        try:
            with db:
                yield db
        except BaseException:
            try:
                db.close()
            except BaseException:
                pass
            raise
        else:
            db.close()

    @contextmanager
    def _cached_checkout(self) -> Iterator[sqlite3.Connection]:
        db: sqlite3.Connection | None = None
        try:
            with self._lock:
                db = self._cached

            if db is None:
                db = self._connect()
                with self._lock:
                    self._cached = db

            try:
                with db:
                    yield db
            except BaseException:
                self._discard(db)
                raise
            else:
                with self._lock:
                    self._checked_out = False
        except BaseException:
            if db is None:
                with self._lock:
                    self._checked_out = False
            raise

    def _discard(self, db: sqlite3.Connection) -> None:
        with self._lock:
            if self._cached is db:
                self._cached = None
            self._checked_out = False
        try:
            db.close()
        except BaseException:
            pass

    def _finish_session(self, suppress_close_error: bool) -> None:
        with self._lock:
            db = self._cached
            self._cached = None

        try:
            if db is not None:
                db.close()
        except BaseException:
            if not suppress_close_error:
                raise
        finally:
            with self._lock:
                self._session_active = False
                self._owner_ident = None
                self._checked_out = False
