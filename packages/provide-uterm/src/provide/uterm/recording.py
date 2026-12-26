#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Recording-store backends for terminal session capture.

Defines the :class:`RecordingStore` protocol plus three reference
implementations: :class:`LocalFileRecordingStore` (JSONL files),
:class:`InMemoryRecordingStore` (ephemeral), and :class:`NullRecordingStore`
(no-op). See the protocol docstring for the lifecycle contract.
"""

from __future__ import annotations

import asyncio
import inspect
import json
import os
import secrets
import time
from collections import deque
from pathlib import Path
from typing import TYPE_CHECKING, Any, Protocol, runtime_checkable

from provide.uterm.json_nesting import loads

from provide.uterm.file_io import secure_open_append

if TYPE_CHECKING:
    from io import TextIOWrapper


def _ensure_owner_only_dir(directory: Path) -> None:
    """Create ``directory`` (and parents) 0o700, re-tightening if it pre-exists.

    L13: ``mkdir(mode=0o700, exist_ok=True)`` only applies the mode when it
    *creates* the directory — a pre-existing 0o755 recordings dir would stay
    group/world-readable (session filenames enumerable by other local users).
    The explicit ``chmod`` after the mkdir enforces 0o700 whether or not the
    directory already existed.
    """
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    directory.chmod(0o700)


def _normalize_limit(limit: int) -> int:
    """Clamp *limit* to 1..500; treat 0 as the default of 200 (Go/C# parity)."""
    if limit == 0:
        limit = 200
    return max(1, min(limit, 500))


def _open_append_owner_only(path: Path) -> TextIOWrapper:
    """Open ``path`` for append, symlink-safe, with owner-only (0o600) perms.

    Creating the file via ``os.open(..., 0o600)`` and wrapping the fd avoids the
    TOCTOU window of ``open()`` then ``chmod()`` (where the file is briefly
    world/group-readable). The mode only applies on creation and is subject to
    umask — but umask can only *remove* bits, and 0o600 has no group/world bits
    for umask to clear, so the result is always exactly 0o600.

    L12 hardening:

    * ``O_NOFOLLOW`` refuses to open a symlink at the target path — an attacker
      who pre-creates a symlink there cannot redirect our writes through to the
      link target. The open raises ``OSError`` (ELOOP) instead; a symlinked
      recording path is an attack/misconfig, so failing loudly is correct.
    * The create-mode arg only applies on *creation*, so a PRE-EXISTING loose
      file would keep its mode (e.g. a world-readable 0o644 file). ``fchmod`` on
      the just-opened fd re-tightens it to 0o600 with no TOCTOU race (we target
      the fd, not the path).
    * A regular-file check (``S_ISREG``) rejects a fifo/device pre-created at the
      path — there is no legitimate non-regular recording sink, and refusing
      closes a residual write-blocking / observation vector.
    """
    return secure_open_append(path)


#: Metadata key naming the session instance a recording belongs to.
#:
#: A session id can be reused (a PAM capture session is named after a pid, and
#: pids are reused), so the id alone does not say whose recording a file is.
#: ``start_session`` resumes the recording on file only when it was started
#: under the same instance -- a reconnect of the same session -- and otherwise
#: begins a fresh one, so a new session never inherits an old one's entries.
RECORDING_INSTANCE_KEY = "instance"

# The most of a recording's first line read to find its instance. A log_start
# line is small; one longer than this is not one this store wrote.
_FIRST_LINE_LIMIT = 64 * 1024


def recording_instance(metadata: dict[str, Any]) -> str | None:
    """The instance named by ``start_session`` metadata, or None when it names none."""
    value = metadata.get(RECORDING_INSTANCE_KEY) if isinstance(metadata, dict) else None
    return value if isinstance(value, str) and value else None


def _instance_on_file(path: Path) -> str | None:
    """The instance that started the recording at ``path``, or None if it cannot say.

    Read without following a symlink: a link planted at the path is not a
    recording this store wrote, and None retires it like any other stranger.
    Nor wait for a writer on a FIFO, which reads as empty (``O_NONBLOCK``).
    So does anything that opens but cannot be read, such as a directory.
    """
    try:
        fd = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0))
    except OSError:
        return None
    try:
        with os.fdopen(fd, "rb") as f:
            first = f.readline(_FIRST_LINE_LIMIT)
    except OSError:  # a directory, or a file that cannot be read: not a recording we wrote
        return None
    try:
        start = loads(first)
    except ValueError:
        return None
    if not isinstance(start, dict) or start.get("event") != "log_start":
        return None
    data = start.get("data")
    return recording_instance(data) if isinstance(data, dict) else None


def retired_recording_name(session_id: str) -> str:
    """A unique name to move a superseded recording aside to.

    It keeps the ``.jsonl`` suffix, so the retention sweep still ages it out,
    and puts a ``.`` before it that no session id may contain, so no session's
    recording path can ever name it: the file is kept, but served to nobody.
    """
    return f"{session_id}.{time.time_ns()}-{secrets.token_hex(4)}.jsonl"


def _retire_foreign_recording(path: Path, session_id: str, instance: str | None) -> None:
    """Move the recording at ``path`` aside unless ``instance`` started it."""
    if not os.path.lexists(path):
        return
    if instance is not None and _instance_on_file(path) == instance:
        return
    path.rename(path.with_name(retired_recording_name(session_id)))


async def retire_recording(store: object, session_id: str) -> None:
    """Retire *session_id*'s recording in *store*, if the store can.

    Called when a session is deleted (and before one is created), so the next
    session to hold the id is never served this one's entries -- not even before
    it starts recording, or when it never records at all. A file store moves the
    recording aside, an in-memory store drops it. A store without
    ``retire_session`` (a custom backend written before it existed) is left
    alone: it still has the ``start_session`` instance rule.
    """
    retire = getattr(store, "retire_session", None)
    if callable(retire):
        result = retire(session_id)
        if inspect.isawaitable(result):
            await result


@runtime_checkable
class RecordingStore(Protocol):  # pragma: no mutate block — stub-only Protocol; trampolined members break isinstance
    """Protocol for persisting and retrieving session recordings.

    Implement this protocol to provide a custom recording backend (e.g. S3,
    GCS, a database, or any remote object store).  The lifecycle is:

    1. ``start_session`` -- called when a session begins recording.
       Persist *metadata* keyed by *session_id*. A session id may be reused by
       a later, unrelated session, so a store must never let one session
       instance read another's entries: when ``metadata["instance"]`` (see
       :data:`RECORDING_INSTANCE_KEY`) matches the instance that started the
       recording already held for *session_id*, continue it (a reconnect);
       otherwise -- a different instance, or none named -- begin a fresh
       recording, keeping or dropping the old one but never serving it under
       *session_id* again.
    2. ``append_events`` -- called repeatedly with batches of JSON-serialisable
       event dicts.  Each dict has at minimum ``ts``, ``event``, and ``data``.
    3. ``end_session`` -- called once when the session stops recording.

    Query methods (``recording_meta``, ``get_entries``, ``get_path``) may be
    called at any time, including while the session is still active.

    See ``InMemoryRecordingStore`` for a minimal reference implementation.
    """

    async def start_session(self, session_id: str, metadata: dict[str, Any]) -> None:
        """Initialize a new recording session.

        Args:
            session_id: Unique identifier for the session.
            metadata: Arbitrary key/value pairs describing the session.
        """
        ...

    async def append_events(self, session_id: str, events: list[dict[str, Any]]) -> None:
        """Append a batch of events to the session recording.

        Args:
            session_id: The session to append to.
            events: One or more event dicts to persist (order matters).
        """
        ...

    async def end_session(self, session_id: str) -> None:
        """Finalize the recording session.

        After this call the session is considered closed.  Implementations
        should flush any buffers and release resources.

        Args:
            session_id: The session to finalize.
        """
        ...

    async def recording_meta(self, session_id: str) -> dict[str, Any]:
        """Retrieve metadata about the recording.

        Must return at least ``{"session_id": ..., "exists": bool,
        "size_bytes": int}``.  Additional keys are permitted.

        Args:
            session_id: The session to query.
        """
        ...

    async def get_entries(
        self,
        session_id: str,
        limit: int = 200,  # pragma: no mutate — trampoline-masked default
        offset: int | None = None,
        event: str | None = None,
    ) -> list[dict[str, Any]]:
        """Retrieve paginated events from the recording.

        When *offset* is ``None``, return the **last** *limit* events (tail).
        When *offset* is given, skip that many matching events, then return up
        to *limit*.  If *event* is provided, only include entries whose
        ``"event"`` key matches.

        Args:
            session_id: The session to read from.
            limit: Maximum number of events to return. ``0`` means the default
                of 200; values are then clamped to 1..500 (Go/C# parity).
            offset: Number of matching events to skip from the start.
                Negative values skip nothing.
            event: Optional event-type filter.
        """
        ...

    async def get_path(self, session_id: str) -> Path | None:
        """Return a local file path for the recording, if one exists.

        Remote stores that have no local file should return ``None``.

        Args:
            session_id: The session to locate.
        """
        ...


class LocalFileRecordingStore(RecordingStore):
    """File-backed implementation of RecordingStore using JSONL files."""

    def __init__(self, directory: str | Path):
        self._directory = Path(directory)
        self._locks: dict[str, asyncio.Lock] = {}
        self._files: dict[str, TextIOWrapper] = {}

    def _get_path(self, session_id: str) -> Path:
        return self._directory / f"{session_id}.jsonl"

    def _get_lock(self, session_id: str) -> asyncio.Lock:
        if session_id not in self._locks:
            self._locks[session_id] = asyncio.Lock()
        return self._locks[session_id]

    async def start_session(self, session_id: str, metadata: dict[str, Any]) -> None:
        async with self._get_lock(session_id):
            path = self._get_path(session_id)
            _ensure_owner_only_dir(path.parent)
            # A handle an earlier start left open is closed first: whether this
            # start continues that recording is decided from the file alone.
            stale = self._files.pop(session_id, None)
            if stale is not None:
                stale.close()
            _retire_foreign_recording(path, session_id, recording_instance(metadata))
            f = _open_append_owner_only(path)
            self._files[session_id] = f
            event = {"ts": time.time(), "event": "log_start", "data": metadata, "session_id": session_id}
            f.write(json.dumps(event) + "\n")
            f.flush()

    async def append_events(self, session_id: str, events: list[dict[str, Any]]) -> None:
        async with self._get_lock(session_id):
            f = self._files.get(session_id)
            if not f:
                path = self._get_path(session_id)
                _ensure_owner_only_dir(path.parent)
                f = _open_append_owner_only(path)
                self._files[session_id] = f

            for event in events:
                f.write(json.dumps(event) + "\n")
            f.flush()

    async def retire_session(self, session_id: str) -> None:
        """Move the session's recording aside: it is kept, but served to nobody.

        A handle still open for it is closed first, without a ``log_stop``: the
        session is gone, and anything written after this lands in a new file.
        """
        async with self._get_lock(session_id):
            stale = self._files.pop(session_id, None)
            if stale is not None:
                stale.close()
            _retire_foreign_recording(self._get_path(session_id), session_id, None)

    async def end_session(self, session_id: str) -> None:
        async with self._get_lock(session_id):
            f = self._files.pop(session_id, None)
            if f:
                event = {"ts": time.time(), "event": "log_stop", "data": {}, "session_id": session_id}
                f.write(json.dumps(event) + "\n")
                f.flush()
                f.close()

    async def recording_meta(self, session_id: str) -> dict[str, Any]:
        path = self._get_path(session_id)
        return {
            "session_id": session_id,
            "exists": path.exists(),
            "path": str(path) if path.exists() else None,
            "size_bytes": path.stat().st_size if path.exists() else 0,
        }

    async def get_entries(
        self,
        session_id: str,
        limit: int = 200,  # pragma: no mutate — trampoline-masked default
        offset: int | None = None,
        event: str | None = None,
    ) -> list[dict[str, Any]]:
        path = self._get_path(session_id)
        if not path.exists():
            return []

        normalized_limit = _normalize_limit(limit)
        # Negative offset skips nothing (matches Go file/memory store).
        skip = 0 if offset is None else max(0, offset)

        def _read() -> list[dict[str, Any]]:
            if offset is not None:
                entries: list[dict[str, Any]] = []
                skipped = 0
                with path.open(encoding="utf-8") as f:
                    for line in f:
                        try:
                            item = loads(line)
                            if event and item.get("event") != event:
                                continue
                            if skipped < skip:
                                skipped += 1
                                continue
                            entries.append(item)
                            if len(entries) >= normalized_limit:
                                break
                        except json.JSONDecodeError:
                            continue
                return entries
            tail: deque[dict[str, Any]] = deque(maxlen=normalized_limit)
            with path.open(encoding="utf-8") as f:
                for line in f:
                    try:
                        item = loads(line)
                        if event and item.get("event") != event:
                            continue
                        tail.append(item)
                    except json.JSONDecodeError:
                        continue
            return list(tail)

        return await asyncio.to_thread(_read)

    async def get_path(self, session_id: str) -> Path | None:
        path = self._get_path(session_id)
        return path if path.exists() else None


class InMemoryRecordingStore:
    """In-memory implementation of ``RecordingStore``.

    Keeps all events in Python lists.  Useful for tests and as a reference
    implementation showing the expected behaviour for custom remote stores.

    Note: data is lost when the process exits.  Do not use in production
    unless you only need ephemeral recordings.
    """

    def __init__(self) -> None:
        self._sessions: dict[str, dict[str, Any]] = {}
        self._events: dict[str, list[dict[str, Any]]] = {}

    async def start_session(self, session_id: str, metadata: dict[str, Any]) -> None:
        instance = recording_instance(metadata)
        previous = self._sessions.get(session_id)
        if instance is None or previous is None or recording_instance(previous["metadata"]) != instance:
            # Another instance's entries are dropped, never carried over.
            self._events[session_id] = []
        self._sessions[session_id] = {"metadata": metadata, "active": True}
        start_event = {"ts": time.time(), "event": "log_start", "data": metadata, "session_id": session_id}
        self._events[session_id].append(start_event)

    async def append_events(self, session_id: str, events: list[dict[str, Any]]) -> None:
        self._events.setdefault(session_id, []).extend(events)

    async def retire_session(self, session_id: str) -> None:
        """Drop the session's recording: no later holder of the id is served it."""
        self._sessions.pop(session_id, None)
        self._events.pop(session_id, None)

    async def end_session(self, session_id: str) -> None:
        stop_event = {"ts": time.time(), "event": "log_stop", "data": {}, "session_id": session_id}
        self._events.setdefault(session_id, []).append(stop_event)
        if session_id in self._sessions:
            self._sessions[session_id]["active"] = False

    async def recording_meta(self, session_id: str) -> dict[str, Any]:
        exists = session_id in self._events and len(self._events[session_id]) > 0
        size_bytes = sum(len(json.dumps(e)) + 1 for e in self._events.get(session_id, []))
        return {"session_id": session_id, "exists": exists, "size_bytes": size_bytes}

    async def get_entries(
        self,
        session_id: str,
        limit: int = 200,  # pragma: no mutate — trampoline-masked default
        offset: int | None = None,
        event: str | None = None,
    ) -> list[dict[str, Any]]:
        all_events = self._events.get(session_id, [])
        if event is not None:
            all_events = [e for e in all_events if e.get("event") == event]

        normalized_limit = _normalize_limit(limit)

        if offset is not None:
            # Negative offset skips nothing (Go/C# parity).
            start = max(0, offset)
            return all_events[start : start + normalized_limit]
        # Tail behaviour: return last N events
        return all_events[-normalized_limit:]

    async def get_path(self, session_id: str) -> Path | None:
        _ = session_id
        return None


class NullRecordingStore:
    """No-op implementation of ``RecordingStore``.

    All writes are silently discarded and all reads return empty results.
    Use this when recording is disabled -- it eliminates ``None`` checks
    throughout the calling code while keeping the ``RecordingStore`` interface
    consistent.
    """

    async def start_session(self, session_id: str, metadata: dict[str, Any]) -> None:
        _ = (session_id, metadata)
        return

    async def append_events(self, session_id: str, events: list[dict[str, Any]]) -> None:
        _ = (session_id, events)
        return

    async def end_session(self, session_id: str) -> None:
        _ = session_id
        return

    async def retire_session(self, session_id: str) -> None:
        _ = session_id
        return

    async def recording_meta(self, session_id: str) -> dict[str, Any]:
        return {"session_id": session_id, "exists": False, "size_bytes": 0}

    async def get_entries(
        self,
        session_id: str,
        limit: int = 200,  # pragma: no mutate — trampoline-masked default
        offset: int | None = None,
        event: str | None = None,
    ) -> list[dict[str, Any]]:
        _ = (session_id, limit, offset, event)
        return []

    async def get_path(self, session_id: str) -> Path | None:
        _ = session_id
        return None
