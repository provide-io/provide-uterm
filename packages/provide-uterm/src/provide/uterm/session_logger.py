#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""JSONL session logger for recording BBS sessions."""

from __future__ import annotations

import asyncio
import base64
import contextlib
import json
import time
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal

from provide.telemetry import get_logger

from provide.uterm.file_io import secure_open_append
from provide.uterm.json_nesting import loads
from provide.uterm.recording import RECORDING_INSTANCE_KEY
from provide.uterm.redaction import redact_structure, redact_text

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.recording import RecordingStore


logger = get_logger(__name__)


def _verbatim(text: str) -> str:
    """Identity redactor: the no-redactor path still deep-copies through redact_structure."""
    return text


class SessionLogger:
    """Async session recorder using a pluggable RecordingStore.

    Each log entry is a JSON object on its own line with at minimum:
    ``{"ts": ..., "event": ..., "data": {...}}``.
    """

    def __init__(
        self,
        store: RecordingStore | str | Path,
        max_bytes: int = 0,
        *,
        control_channel_mode: Literal["exclude", "wire"] = "exclude",
        redactor: Callable[[str], str] | None = None,
        flush_interval_s: float = 5.0,
        batch_size: int = 100,
        instance: str | None = None,
    ) -> None:
        """Create a logger writing to *store*.

        *instance* names the session instance this logger records for. Every
        ``start`` passes it to the store, which continues the recording on file
        only when the same instance started it (a reconnect) and otherwise
        begins afresh, so a later session reusing the id never inherits this
        one's entries. ``None`` asks for a fresh recording on every start.
        """

        self._log_path: Path | None
        if isinstance(store, (str, Path)):
            p = Path(store)
            # Legacy compatibility: tests pass a full file path like tmp/s.jsonl.
            # We must ensure that start(session_id) writes to THIS EXACT path,
            # regardless of session_id.
            from provide.uterm.recording import RecordingStore

            class LegacyFileStore(RecordingStore):
                def __init__(self, path: Path):
                    self._path = path

                async def start_session(self, session_id: str, metadata: dict[str, Any]) -> None:
                    self._path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                    event = {"ts": time.time(), "event": "log_start", "data": metadata, "session_id": session_id}
                    # Always append to support 'test_file_opens_in_append_mode'.
                    # Create owner-only (0o600) atomically — no chmod-after-open
                    # TOCTOU window where the log is briefly world/group-readable.
                    with secure_open_append(self._path) as f:
                        f.write(json.dumps(event) + "\n")

                async def append_events(self, session_id: str, events: list[dict[str, Any]]) -> None:
                    self._path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                    with secure_open_append(self._path) as f:
                        for e in events:
                            f.write(json.dumps(e) + "\n")

                async def end_session(self, session_id: str) -> None:
                    event = {"ts": time.time(), "event": "log_stop", "data": {}, "session_id": session_id}
                    with secure_open_append(self._path) as f:
                        f.write(json.dumps(event) + "\n")

                async def get_path(self, session_id: str) -> Path | None:
                    return self._path

                async def recording_meta(self, session_id: str) -> dict[str, Any]:
                    return {
                        "session_id": session_id,
                        "exists": self._path.exists(),
                        "size_bytes": self._path.stat().st_size if self._path.exists() else 0,
                    }

                async def get_entries(
                    self,
                    session_id: str,
                    limit: int = 200,
                    offset: int | None = None,
                    event: str | None = None,
                ) -> list[dict[str, Any]]:
                    if not self._path.exists():
                        return []
                    normalized_limit = max(1, min(limit, 500))
                    entries: list[dict[str, Any]] = []
                    skipped = 0
                    with self._path.open(encoding="utf-8") as f:
                        for line in f:
                            try:
                                item = loads(line)
                            except json.JSONDecodeError:
                                continue
                            if event and item.get("event") != event:
                                continue
                            if offset is not None and skipped < offset:
                                skipped += 1
                                continue
                            entries.append(item)
                    if offset is None:
                        return entries[-normalized_limit:]
                    return entries[:normalized_limit]

            self._store: RecordingStore = LegacyFileStore(p)
            self._log_path = p
        else:
            self._store = store
            self._log_path = None

        self._lock = asyncio.Lock()
        self._session_id: str | None = None
        self._instance = instance
        self._context: dict[str, str] = {}
        self._max_bytes = max_bytes  # 0 = unlimited
        self._control_channel_mode = control_channel_mode
        self._redactor = redactor
        self._bytes_written = 0
        self._quota_warned = False
        self._batch_size = batch_size
        self._flush_interval = flush_interval_s
        self._buffer: list[dict[str, Any]] = []
        self._flush_task: asyncio.Task[None] | None = None

    @property
    def _file(self) -> Any:
        # Legacy compatibility for tests checking if file is closed
        return None

    async def _write_event_unlocked(self, event: str, data: dict[str, Any]) -> None:
        # Legacy compatibility for tests mocking this
        await self._write_event(event, data)

    async def start(self, session_id: str) -> None:
        """Begin a recording session."""
        self._session_id = session_id
        metadata: dict[str, Any] = {"started_at": time.time()}
        if self._log_path:
            metadata["path"] = str(self._log_path)
        if self._instance is not None:
            metadata[RECORDING_INSTANCE_KEY] = self._instance
        await self._store.start_session(session_id, metadata)

        # Initialize bytes_written from store metadata
        meta = await self._store.recording_meta(session_id)
        try:
            self._bytes_written = int(meta.get("size_bytes", 0))
        except (TypeError, ValueError):
            self._bytes_written = 0

        self._flush_task = asyncio.create_task(self._periodic_flush())

    async def stop(self) -> None:
        """Finalize the recording session."""
        if self._flush_task:
            self._flush_task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self._flush_task

        await self._flush_buffer()
        if self._session_id:
            await self._store.end_session(self._session_id)

    async def log_send(self, keys: str) -> None:
        """Log sent keystrokes."""
        if self._quota_reached():
            return
        keys = self._redact_text(keys)
        payload = keys.encode("cp437", errors="replace")
        await self._write_event("send", {"keys": keys, "bytes_b64": base64.b64encode(payload).decode("ascii")})

    async def log_send_masked(self, byte_count: int) -> None:
        """Log a credential send without capturing the actual value."""
        await self._write_event(
            "send",
            {
                "keys": "***",
                "bytes_b64": base64.b64encode(b"***").decode("ascii"),
                "masked": True,
                "byte_count": byte_count,
            },
        )

    async def log_screen(self, snapshot: dict[str, Any], raw: bytes) -> None:
        """Log a screen snapshot with raw bytes."""
        if self._quota_reached():
            return
        redacted_snapshot = self._redact_payload(snapshot)
        raw_text = self._redact_text(raw.decode("cp437", errors="replace"))
        raw_bytes = raw_text.encode("cp437", errors="replace")
        data = {
            **redacted_snapshot,
            "raw": raw_text,
            "raw_bytes_b64": base64.b64encode(raw_bytes).decode("ascii"),
        }
        await self._write_event("read", data)

    async def log_event(self, event: str, data: dict[str, Any]) -> None:
        """Log an arbitrary named event.

        *data* goes through :meth:`_redact_payload`, exactly like screens:
        callers put terminal-derived text here — detector annotations quote the
        matched command line, operator annotations carry free-form
        descriptions, and ``runtime_error`` events carry ``str(exc)`` — so
        recording it verbatim would store the very secret the screen beside it
        had redacted.
        """
        if self._quota_reached():
            return
        await self._write_event(event, self._redact_payload(data))

    async def log_wire(self, direction: Literal["send", "recv"], text: str) -> None:
        """Log a raw wire chunk when wire-mode recording is enabled."""
        if self._control_channel_mode != "wire" or self._quota_reached():
            return
        text = self._redact_text(text)
        payload = text.encode("utf-8")
        await self._write_event(
            f"wire_{direction}",
            {
                "text": text,
                "bytes_b64": base64.b64encode(payload).decode("ascii"),
            },
        )

    async def log_control(self, direction: Literal["send", "recv"], control: dict[str, Any]) -> None:
        """Log a decoded control frame when wire-mode recording is enabled.

        The same frame is also recorded as (redacted) wire text, so the decoded
        copy must not be the one place it survives in clear. Text rules alone
        are not enough here: they need context such as ``token=`` to fire, and
        a ``resume`` / ``session_token`` frame is a bare ``{"token": "..."}``.
        :meth:`_redact_payload` is key-aware, so such values are masked by
        field name. Inbound frames are attacker-shaped, which is why the walk
        is depth-capped rather than recursive without bound.
        """
        if self._control_channel_mode != "wire" or self._quota_reached():
            return
        await self._write_event(f"control_{direction}", {"control": self._redact_payload(control)})

    def set_context(self, context: dict[str, str]) -> None:
        """Set metadata context for subsequent log entries."""
        self._context = {str(k): str(v) for k, v in context.items()}

    def clear_context(self) -> None:
        """Clear metadata context."""
        self._context = {}

    async def flush(self) -> None:
        """Manually flush buffered log entries."""
        await self._flush_buffer()

    async def _write_event(self, event: str, data: dict[str, Any]) -> None:
        async with self._lock:
            if self._quota_reached():
                return

            record: dict[str, Any] = {"ts": time.time(), "event": event, "data": data}
            if self._session_id:
                record["session_id"] = self._session_id
            if self._context:
                record["ctx"] = dict(self._context)

            self._buffer.append(record)
            # Better estimate: actual JSON size + newline
            self._bytes_written += len(json.dumps(record)) + 1

            if len(self._buffer) >= self._batch_size:
                await self._flush_buffer_unlocked()

    async def _flush_buffer_unlocked(self) -> None:
        if not self._buffer or not self._session_id:
            return
        batch = list(self._buffer)
        # Clear only AFTER append_events succeeds: if the store raises, the
        # batch stays buffered for the next flush attempt instead of being
        # lost. Every caller holds self._lock across this await (the only
        # direct caller, _write_event, runs inside the lock; the other entry
        # point, _flush_buffer, acquires it), so no concurrent append can
        # mutate self._buffer during append_events — clearing the whole list
        # here is safe and cannot drop a newly-appended record.
        await self._store.append_events(self._session_id, batch)
        self._buffer.clear()

    async def _flush_buffer(self) -> None:
        async with self._lock:
            await self._flush_buffer_unlocked()

    async def _periodic_flush(self) -> None:
        while True:
            await asyncio.sleep(self._flush_interval)
            try:
                await self._flush_buffer()
            except Exception as exc:
                # A transient store failure must not kill the periodic flusher.
                # _flush_buffer_unlocked keeps the batch buffered on failure, so
                # the next tick retries it; letting the exception escape would
                # cancel this task and strand the retained batch (no flushes) for
                # the rest of the session. CancelledError is a BaseException, so
                # stop() still tears the task down cleanly. Logged at warning (not
                # exception) because this is an expected, retried condition — a
                # full traceback every interval would be noisy under an outage.
                logger.warning(
                    "session_logger_periodic_flush_failed",
                    session_id=self._session_id,
                    error=type(exc).__name__,
                )

    def _redact_text(self, value: str) -> str:
        return redact_text(value, self._redactor)

    @property
    def quota_reached(self) -> bool:
        """True once the byte quota is spent, and nothing more will be written."""
        return self._max_bytes > 0 and self._bytes_written >= self._max_bytes

    def _quota_reached(self) -> bool:
        """Return True (warning once) when the byte quota is exhausted.

        Checked by every ``log_*`` entry point before any redaction, so a
        session past its quota stops paying to redact records that
        ``_write_event`` would only drop. ``_write_event`` re-checks under the
        lock, since another task may cross the quota in between.
        """
        if self._max_bytes > 0 and self._bytes_written >= self._max_bytes:
            if not self._quota_warned:
                self._quota_warned = True
                logger.warning("session_logger_quota_reached — further writes suppressed")
            return True
        return False

    def _redact_payload(self, data: dict[str, Any]) -> dict[str, Any]:
        """Return the recordable copy of a caller-supplied payload.

        The one payload path for screens, named events and control frames.
        With a redactor, :func:`provide.uterm.redaction.redact_structure`
        rebuilds it with every string redacted, sensitive-key values masked,
        and anything nested past the depth cap replaced by a marker. Without
        one the strings and keys are recorded verbatim, but the containers are
        still rebuilt by the same walker (deep copy, same depth cap): the
        record is buffered until the next flush, and a caller that mutates any
        nested dict or list after logging must not rewrite it.
        """
        redacted: dict[str, Any] = redact_structure(
            data, self._redactor or _verbatim, key_aware=self._redactor is not None
        )
        return redacted
