from __future__ import annotations

import contextlib
import json
import time
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Protocol

from provide.uterm.json_nesting import loads

from . import _row_utils
from ._kept_output import kept_of

if TYPE_CHECKING:
    from collections.abc import Iterator

# How many events are read together by who may stop at any of them.
_EVENTS_AT_ONCE = 50


def _stored(raw: object, unreadable: Any = None) -> Any:
    """The value of a column with JSON, ``None`` for an empty one, and *unreadable* for one that cannot be read."""
    if not raw:
        return None
    try:
        return loads(str(raw))
    except ValueError:
        return unreadable


class SqlExecutor(Protocol):
    def __call__(self, sql: str, *params: object) -> Any: ...


@dataclass(slots=True)
class LeaseRecord:
    worker_id: str
    hijack_id: str
    owner: str
    lease_expires_at: float
    acquired_by: str | None = None


class SqliteStateStore:
    """Durable Object SQLite-backed store for session state."""

    def __init__(self, exec_sql: SqlExecutor, max_events_per_worker: int = 2000):
        self._exec = exec_sql
        self._max_events = max(1, max_events_per_worker)
        self._erased = False

    def _run(self, sql: str, *params: object) -> Any:
        if self._erased and not sql.lstrip().startswith("SELECT"):
            return []
        if not params:
            return self._exec(sql)
        try:
            # CF Workers sql.exec API: exec(sql, *params) — variadic positional args.
            return self._exec(sql, *params)
        except Exception as first_exc:
            # Fallback for DB-API executors (e.g. sqlite3 in tests) that expect a
            # params tuple rather than variadic args.  If the fallback also fails,
            # re-raise the *original* error so that real SQL errors are not masked.
            try:
                return self._exec(sql, params)
            except Exception:
                raise first_exc from None

    def migrate(self) -> None:
        for ddl in (
            """CREATE TABLE IF NOT EXISTS session_state (
                worker_id TEXT PRIMARY KEY, hijack_id TEXT, owner TEXT,
                lease_expires_at REAL, last_snapshot_json TEXT, deleted_at REAL,
                event_seq INTEGER NOT NULL DEFAULT 0, updated_at REAL NOT NULL,
                acquired_by TEXT, worker_generation TEXT)""",
            """CREATE TABLE IF NOT EXISTS session_events (
                worker_id TEXT NOT NULL, seq INTEGER NOT NULL, ts REAL NOT NULL,
                event_type TEXT NOT NULL, payload_json TEXT NOT NULL,
                PRIMARY KEY (worker_id, seq))""",
            """CREATE TABLE IF NOT EXISTS runtime_activations (
                worker_id TEXT PRIMARY KEY, incarnation TEXT NOT NULL,
                activation_seq INTEGER NOT NULL, activated_at REAL NOT NULL)""",
            """CREATE TABLE IF NOT EXISTS resume_tokens (
                token TEXT PRIMARY KEY, worker_id TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT 'viewer', was_hijack_owner INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL, expires_at REAL NOT NULL)""",
            """CREATE TABLE IF NOT EXISTS webhooks (
                webhook_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, url TEXT NOT NULL,
                event_types_json TEXT, pattern TEXT, secret TEXT)""",
            """CREATE TABLE IF NOT EXISTS session_meta (
                worker_id TEXT PRIMARY KEY, display_name TEXT NOT NULL DEFAULT '',
                connector_type TEXT NOT NULL DEFAULT 'unknown', created_at REAL NOT NULL DEFAULT 0,
                tags_json TEXT NOT NULL DEFAULT '[]', visibility TEXT NOT NULL DEFAULT 'private',
                owner TEXT, tenant_id TEXT)""",
            """CREATE TABLE IF NOT EXISTS tunnel_invite_state (
                worker_id TEXT PRIMARY KEY, entry_json TEXT NOT NULL, updated_at REAL NOT NULL)""",
        ):
            self._run(ddl)
        with contextlib.suppress(Exception):
            self._run("ALTER TABLE session_state ADD COLUMN input_mode TEXT NOT NULL DEFAULT 'hijack'")
        with contextlib.suppress(Exception):
            self._run("ALTER TABLE session_state ADD COLUMN deleted_at REAL")
        with contextlib.suppress(Exception):
            self._run("ALTER TABLE session_state ADD COLUMN acquired_by TEXT")
        with contextlib.suppress(Exception):
            self._run("ALTER TABLE session_state ADD COLUMN worker_generation TEXT")
        with contextlib.suppress(Exception):
            self._run("ALTER TABLE session_meta ADD COLUMN tenant_id TEXT")

    # ------------------------------------------------------------------
    # Session metadata (display_name, connector_type, created_at, etc.)
    # ------------------------------------------------------------------

    def save_session_meta(self, worker_id: str, meta: dict[str, Any]) -> None:
        """Persist session metadata to SQLite (UPSERT)."""
        self._run(
            "INSERT INTO session_meta"
            "(worker_id,display_name,connector_type,created_at,tags_json,visibility,owner,tenant_id) "
            "VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(worker_id) DO UPDATE SET display_name=excluded.display_name,"
            "connector_type=excluded.connector_type,created_at=excluded.created_at,"
            "tags_json=excluded.tags_json,visibility=excluded.visibility,owner=excluded.owner,"
            "tenant_id=excluded.tenant_id",
            worker_id,
            str(meta.get("display_name") or worker_id),
            str(meta.get("connector_type") or "unknown"),
            float(meta.get("created_at") or time.time()),
            json.dumps(meta.get("tags") or [], ensure_ascii=True),
            str(meta.get("visibility") or "private"),
            meta.get("owner"),
            meta.get("tenant_id"),
        )

    def load_session_meta(self, worker_id: str) -> dict[str, Any] | None:
        """Load persisted session metadata, or ``None`` if never saved."""
        rows = self._rows(
            self._run(
                "SELECT display_name,connector_type,created_at,tags_json,visibility,owner,tenant_id "
                "FROM session_meta WHERE worker_id=?",
                worker_id,
            )
        )
        if not rows:
            return None
        r, rv = rows[0], self._row_value
        return {
            "display_name": str(rv(r, "display_name", 0) or worker_id),
            "connector_type": str(rv(r, "connector_type", 1) or "unknown"),
            "created_at": float(rv(r, "created_at", 2) or 0),
            "tags": _stored(rv(r, "tags_json", 3)) or [],
            "visibility": str(rv(r, "visibility", 4) or "private"),
            "owner": rv(r, "owner", 5),
            "tenant_id": rv(r, "tenant_id", 6),
        }

    # ------------------------------------------------------------------
    # Consumed tunnel invite digests (one-time capability redemption)
    # ------------------------------------------------------------------

    def load_tunnel_invite_state(self, worker_id: str) -> dict[str, Any] | None:
        """Return persisted consumed-invite digest metadata for this DO."""
        rows = self._rows(self._run("SELECT entry_json FROM tunnel_invite_state WHERE worker_id=?", worker_id))
        if not rows:
            return None
        value = _stored(self._row_value(rows[0], "entry_json", 0))
        return value if isinstance(value, dict) else None

    def save_tunnel_invite_state(self, worker_id: str, entry: dict[str, Any]) -> None:
        """Persist consumed-invite digest metadata without session credentials."""
        self._run(
            "INSERT INTO tunnel_invite_state(worker_id,entry_json,updated_at) VALUES(?,?,?) "
            "ON CONFLICT(worker_id) DO UPDATE SET entry_json=excluded.entry_json,updated_at=excluded.updated_at",
            worker_id,
            json.dumps(entry, ensure_ascii=True),
            time.time(),
        )

    # ---- Session state (hijack lease, snapshot, events) ----

    def load_session(self, worker_id: str) -> dict[str, Any] | None:
        rows = self._rows(
            self._run(
                """
                SELECT worker_id, hijack_id, owner, lease_expires_at, last_snapshot_json, event_seq, input_mode,
                       deleted_at, acquired_by, worker_generation
                FROM session_state
                WHERE worker_id = ?
                """,
                worker_id,
            )
        )
        if not rows:
            return None
        row = rows[0]
        return {
            "worker_id": self._row_value(row, "worker_id", 0),
            "hijack_id": self._row_value(row, "hijack_id", 1),
            "owner": self._row_value(row, "owner", 2),
            "lease_expires_at": self._row_value(row, "lease_expires_at", 3),
            "last_snapshot": _stored(self._row_value(row, "last_snapshot_json", 4)),
            "event_seq": int(self._row_value(row, "event_seq", 5) or 0),
            "input_mode": str(self._row_value(row, "input_mode", 6) or "hijack"),
            "deleted_at": self._row_value(row, "deleted_at", 7),
            "acquired_by": self._row_value(row, "acquired_by", 8),
            "worker_generation": self._row_value(row, "worker_generation", 9),
        }

    def save_lease(self, record: LeaseRecord) -> None:
        now = time.time()
        self._run(
            """
            INSERT INTO session_state(worker_id, hijack_id, owner, lease_expires_at, acquired_by, updated_at)
            VALUES(?, ?, ?, ?, ?, ?)
            ON CONFLICT(worker_id) DO UPDATE SET
                hijack_id = excluded.hijack_id,
                owner = excluded.owner,
                lease_expires_at = excluded.lease_expires_at,
                acquired_by = excluded.acquired_by,
                updated_at = excluded.updated_at
            """,
            record.worker_id,
            record.hijack_id,
            record.owner,
            float(record.lease_expires_at),
            record.acquired_by,
            now,
        )

    def clear_lease(self, worker_id: str) -> None:
        self._run(
            """
            UPDATE session_state
            SET hijack_id = NULL, owner = NULL, lease_expires_at = NULL, acquired_by = NULL, updated_at = ?
            WHERE worker_id = ?
            """,
            time.time(),
            worker_id,
        )

    def erase(self, worker_id: str, deleted_at: float) -> None:
        """Forget the session, but for when it was deleted, and write nothing any more.

        The object lives on for good, and so does what stays in here. That
        goes for the events too, which are the recording: the hosted server
        keeps its events in memory only, and a recording that is a file it
        moves aside, for the operator. There is no such place here.
        """
        self.forget()
        self._run(
            "INSERT INTO session_state(worker_id, deleted_at, updated_at) VALUES(?, ?, ?)",
            worker_id,
            deleted_at,
            deleted_at,
        )
        # What was under way when the session was deleted must not put it back.
        self._erased = True

    def forget(self) -> None:
        """Empty every table, for a session that begins."""
        self._erased = False
        for table in (
            "DELETE FROM session_state",
            "DELETE FROM session_events",
            "DELETE FROM session_meta",
            "DELETE FROM resume_tokens",
            "DELETE FROM webhooks",
            "DELETE FROM tunnel_invite_state",
        ):
            self._run(table)

    def save_worker_generation(self, worker_id: str, generation: str | None) -> None:
        """Persist the only worker generation allowed to publish or disconnect."""
        now = time.time()
        self._run(
            "INSERT INTO session_state(worker_id, worker_generation, updated_at) VALUES(?, ?, ?) "
            "ON CONFLICT(worker_id) DO UPDATE SET "
            "worker_generation=excluded.worker_generation, updated_at=excluded.updated_at",
            worker_id,
            generation,
            now,
        )

    def record_runtime_activation(self, worker_id: str, incarnation: str) -> dict[str, Any]:
        """Persist an observable monotonic witness for each cold runtime."""
        self._run(
            """
            INSERT INTO runtime_activations(worker_id, incarnation, activation_seq, activated_at)
            VALUES(?, ?, 1, ?)
            ON CONFLICT(worker_id) DO UPDATE SET
                incarnation = excluded.incarnation,
                activation_seq = runtime_activations.activation_seq + 1,
                activated_at = excluded.activated_at
            """,
            worker_id,
            incarnation,
            time.time(),
        )
        witness = self.load_runtime_activation(worker_id)
        if witness is None:  # pragma: no cover - a successful upsert must be readable
            raise RuntimeError("runtime activation witness was not persisted")
        return witness

    def stored_worker_id(self) -> str | None:
        """Whose session this database is, once somebody was let in."""
        rows = self._rows(self._run("SELECT worker_id FROM runtime_activations LIMIT 1"))
        return str(self._row_value(rows[0], "worker_id", 0)) if rows else None

    def load_runtime_activation(self, worker_id: str) -> dict[str, Any] | None:
        rows = self._rows(
            self._run(
                "SELECT incarnation, activation_seq FROM runtime_activations WHERE worker_id = ?",
                worker_id,
            )
        )
        if not rows:
            return None
        return {
            "incarnation": str(self._row_value(rows[0], "incarnation", 0)),
            "activation_seq": int(self._row_value(rows[0], "activation_seq", 1) or 0),
        }

    def save_input_mode(self, worker_id: str, mode: str) -> None:
        now = time.time()
        self._run(
            """
            INSERT INTO session_state(worker_id, input_mode, updated_at)
            VALUES(?, ?, ?)
            ON CONFLICT(worker_id) DO UPDATE SET
                input_mode = excluded.input_mode,
                updated_at = excluded.updated_at
            """,
            worker_id,
            mode,
            now,
        )

    def min_event_seq(self, worker_id: str) -> int:
        rows = self._rows(
            self._run("SELECT COALESCE(MIN(seq), 0) AS seq FROM session_events WHERE worker_id = ?", worker_id)
        )
        if not rows:
            return 0
        return int(self._row_value(rows[0], "seq", 0) or 0)

    def save_snapshot(self, worker_id: str, snapshot: dict[str, Any] | None) -> None:
        payload = None if snapshot is None else json.dumps(snapshot, ensure_ascii=True)
        now = time.time()
        self._run(
            """
            INSERT INTO session_state(worker_id, last_snapshot_json, updated_at)
            VALUES(?, ?, ?)
            ON CONFLICT(worker_id) DO UPDATE SET
                last_snapshot_json = excluded.last_snapshot_json,
                updated_at = excluded.updated_at
            """,
            worker_id,
            payload,
            now,
        )

    def append_event(self, worker_id: str, event_type: str, payload: dict[str, Any]) -> dict[str, Any]:
        """Keep what happened. @returns it as it is kept, without secrets."""
        payload = kept_of(event_type, payload)
        # CF DO SQLite auto-coalesces writes atomically (no SAVEPOINT/ROLLBACK).
        current_seq = self.current_event_seq(worker_id)
        seq = current_seq + 1
        ts = time.time()
        serialized_payload = json.dumps(payload, ensure_ascii=True)
        self._run(
            """
            INSERT INTO session_events(worker_id, seq, ts, event_type, payload_json)
            VALUES(?, ?, ?, ?, ?)
            """,
            worker_id,
            seq,
            ts,
            event_type,
            serialized_payload,
        )
        self._run(
            """
            INSERT INTO session_state(worker_id, event_seq, updated_at)
            VALUES(?, ?, ?)
            ON CONFLICT(worker_id) DO UPDATE SET
                event_seq = excluded.event_seq,
                updated_at = excluded.updated_at
            """,
            worker_id,
            seq,
            ts,
        )
        # Prune oldest rows so the table never exceeds max_events_per_worker.
        self._run(
            """
            DELETE FROM session_events
            WHERE worker_id = ? AND seq <= ? - ?
            """,
            worker_id,
            seq,
            self._max_events,
        )
        return {"seq": seq, "ts": ts, "type": event_type, "data": payload}

    def current_event_seq(self, worker_id: str) -> int:
        rows = self._rows(
            self._run("SELECT COALESCE(MAX(seq), 0) AS seq FROM session_events WHERE worker_id = ?", worker_id)
        )
        if not rows:
            return 0
        return int(self._row_value(rows[0], "seq", 0) or 0)

    def newest_events(self, worker_id: str) -> Iterator[dict[str, Any]]:
        """All events, the newest first, read as far as somebody asks for them."""
        before = self.current_event_seq(worker_id) + 1
        while page := self._events(
            """
            SELECT seq, ts, event_type, payload_json
            FROM session_events
            WHERE worker_id = ? AND seq < ?
            ORDER BY seq DESC
            LIMIT ?
            """,
            worker_id,
            before,
            _EVENTS_AT_ONCE,
        ):
            yield from page
            before = page[-1]["seq"]

    def list_events_since(self, worker_id: str, seq: int, limit: int = 100) -> list[dict[str, Any]]:
        return self._events(
            """
            SELECT seq, ts, event_type, payload_json
            FROM session_events
            WHERE worker_id = ? AND seq > ?
            ORDER BY seq ASC
            LIMIT ?
            """,
            worker_id,
            int(seq),
            int(limit),
        )

    def _events(self, query: str, *params: object) -> list[dict[str, Any]]:
        return [
            {
                "seq": int(self._row_value(row, "seq", 0) or 0),
                "ts": float(self._row_value(row, "ts", 1) or 0.0),
                "type": str(self._row_value(row, "event_type", 2) or ""),
                "data": _stored(self._row_value(row, "payload_json", 3)) or {},
            }
            for row in self._rows(self._run(query, *params))
        ]

    # ------------------------------------------------------------------
    # Recording
    # ------------------------------------------------------------------

    def count_events(self, worker_id: str) -> int:
        """Return the total number of events stored for *worker_id*."""
        rows = self._rows(self._run("SELECT COUNT(*) AS cnt FROM session_events WHERE worker_id = ?", worker_id))
        # COUNT(*) always returns exactly one row.
        return int(self._row_value(rows[0], "cnt", 0) or 0)

    def list_recording_entries(
        self,
        worker_id: str,
        *,
        limit: int = 200,
        offset: int | None = None,
        event: str | None = None,
    ) -> list[dict[str, Any]]:
        """Query session events as ``{ts, event, data}``.  *offset=None* → tail."""
        limit = max(1, min(limit, 500))
        tail = offset is None

        where = "WHERE worker_id = ?"
        params: list[object] = [worker_id]
        if event is not None:
            where += " AND event_type = ?"
            params.append(event)

        order = "ORDER BY seq DESC" if tail else "ORDER BY seq ASC"
        params.append(limit)
        suffix = f"{order} LIMIT ?"
        if not tail:
            suffix += " OFFSET ?"
            # ``tail`` is True iff ``offset is None``; narrow for mypy here.
            assert offset is not None
            params.append(max(0, offset))

        # nosec B608  # `where` is built from string-literal fragments above
        # (no user data) and every user value (session_id, event, limit,
        # offset) goes through `?` placeholders in `params`. The f-string
        # only stitches static SQL together.
        sql = f"SELECT ts, event_type, payload_json FROM session_events {where} {suffix}"  # noqa: S608  # nosec B608
        rows = self._rows(self._run(sql, *params))
        if tail:
            rows = list(reversed(rows))

        return [
            {
                "ts": float(self._row_value(row, "ts", 0) or 0.0),
                "event": str(self._row_value(row, "event_type", 1) or ""),
                "data": _stored(self._row_value(row, "payload_json", 2)) or {},
            }
            for row in rows
        ]

    # ------------------------------------------------------------------
    # Webhooks
    # ------------------------------------------------------------------

    def save_webhook(
        self,
        webhook_id: str,
        session_id: str,
        url: str,
        *,
        event_types: list[str] | None = None,
        pattern: str | None = None,
        secret: str | None = None,
    ) -> None:
        event_types_json = json.dumps(event_types) if event_types is not None else None
        self._run(
            """
            INSERT INTO webhooks(webhook_id, session_id, url, event_types_json, pattern, secret)
            VALUES(?, ?, ?, ?, ?, ?)
            ON CONFLICT(webhook_id) DO UPDATE SET
                url = excluded.url,
                event_types_json = excluded.event_types_json,
                pattern = excluded.pattern,
                secret = excluded.secret
            """,
            webhook_id,
            session_id,
            url,
            event_types_json,
            pattern,
            secret,
        )

    def load_webhooks(self, session_id: str) -> list[dict[str, Any]]:
        rows = self._rows(
            self._run(
                """
                SELECT webhook_id, session_id, url, event_types_json, pattern, secret
                FROM webhooks
                WHERE session_id = ?
                """,
                session_id,
            )
        )
        return [
            {
                "webhook_id": str(self._row_value(row, "webhook_id", 0) or ""),
                "session_id": str(self._row_value(row, "session_id", 1) or ""),
                "url": str(self._row_value(row, "url", 2) or ""),
                # None are all, so one whose types cannot be read is for no event.
                "event_types": _stored(self._row_value(row, "event_types_json", 3), unreadable=[]),
                "pattern": self._row_value(row, "pattern", 4),
                "secret": self._row_value(row, "secret", 5),
            }
            for row in rows
        ]

    def delete_webhook(self, webhook_id: str) -> bool:
        rows_before = self._rows(self._run("SELECT webhook_id FROM webhooks WHERE webhook_id = ?", webhook_id))
        if not rows_before:
            return False
        self._run("DELETE FROM webhooks WHERE webhook_id = ?", webhook_id)
        return True

    # ------------------------------------------------------------------
    # Resume tokens
    # ------------------------------------------------------------------

    def create_resume_token(self, token: str, worker_id: str, role: str, ttl_s: float) -> None:
        """Keep a new token, and none that ran out: nobody asks for those any more."""
        self.cleanup_expired_tokens()
        now = time.time()
        self._run(
            """
            INSERT INTO resume_tokens(token, worker_id, role, was_hijack_owner, created_at, expires_at)
            VALUES(?, ?, ?, 0, ?, ?)
            """,
            token,
            worker_id,
            role,
            now,
            now + ttl_s,
        )

    def get_resume_token(self, token: str) -> dict[str, Any] | None:
        rows = self._rows(
            self._run(
                "SELECT token, worker_id, role, was_hijack_owner, created_at, expires_at FROM resume_tokens WHERE token = ?",
                token,
            )
        )
        if not rows:
            return None
        row = rows[0]
        expires_at = float(self._row_value(row, "expires_at", 5) or 0)
        if time.time() > expires_at:
            self.revoke_resume_token(token)
            return None
        return {
            "token": self._row_value(row, "token", 0),
            "worker_id": self._row_value(row, "worker_id", 1),
            "role": str(self._row_value(row, "role", 2) or "viewer"),
            "was_hijack_owner": bool(int(self._row_value(row, "was_hijack_owner", 3) or 0)),
            "created_at": float(self._row_value(row, "created_at", 4) or 0),
            "expires_at": expires_at,
        }

    def mark_resume_hijack_owner(self, token: str, is_owner: bool) -> None:
        self._run(
            "UPDATE resume_tokens SET was_hijack_owner = ? WHERE token = ?",
            1 if is_owner else 0,
            token,
        )

    def revoke_resume_token(self, token: str) -> None:
        self._run("DELETE FROM resume_tokens WHERE token = ?", token)

    def cleanup_expired_tokens(self) -> int:
        self._run("DELETE FROM resume_tokens WHERE expires_at <= ?", time.time())
        return 0  # row count not available through all executors

    # Row-shape adapters live in ``_row_utils`` so this module stays focused
    # on SQL/state behaviour. Exposed as staticmethods on the class for
    # backwards compatibility with callers using ``SqliteStateStore._rows`` etc.
    _row_value = staticmethod(_row_utils.row_value)
    _rows = staticmethod(_row_utils.rows)
    _get = staticmethod(_row_utils.get_by_index)
