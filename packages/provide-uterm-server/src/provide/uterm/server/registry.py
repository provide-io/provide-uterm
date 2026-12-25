#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Session registry for the hosted terminal server.

Mutation-enforced at killed==100 (see [tool.mutmut].source_paths). The bound suite
is tests/server/test_registry_mutation_killing.py — a SELF-CONTAINED, fully-mocked
suite (patches HostedSessionRuntime / connectors.registered_types / egress /
asyncio.sleep and drives the EventBus queue with mocks, consuming the SSE generators
under a per-step asyncio.wait_for bound). That keeps external connector-registry state
and real async streaming/timers out of mutmut's forked workers, which is what made the
existing test_registry.py suites abort/timeout/segfault in the mutants tree.
"""

from __future__ import annotations

import asyncio
import json
import re
import time
from typing import TYPE_CHECKING, Any

from pydantic import ValidationError

from provide.telemetry import get_logger
from provide.uterm.recording import retire_recording
from provide.uterm.server.config_schema import OWNER_ONLY_CAPTURE_SOCKET_MODE
from provide.uterm.server.config_schema_session import MAX_SESSION_ID_BYTES
from provide.uterm.server.models import (
    InputMode,
    RecordingConfig,
    SessionDefinition,
    SessionRuntimeStatus,
    Visibility,
    unusable_session_field,
    validation_error_message,
)
from provide.uterm.server.runtime import HostedSessionRuntime

logger = get_logger(__name__)

# How long a create waits for a teardown holding its id (_reserve_for_create).
_RESERVED_ID_WAIT_S = 15.0

# How long a removal waits for the session's runtime to stop before it retires
# the recording and releases the id regardless.
_REMOVAL_STOP_TIMEOUT_S = 10.0

# Fields that callers may mutate on an existing session via update_session().
# Immutable fields (session_id, connector_type, created_at, ephemeral) are
# intentionally excluded so they cannot drift after creation.  ``owner`` is
# immutable by default too, and mutable only through the explicit
# ``allow_owner_change`` opt-in that the HTTP control plane passes for an
# authenticated administrator.
_MUTABLE_SESSION_FIELDS = frozenset(
    {"display_name", "input_mode", "visibility", "auto_start", "tags", "recording_enabled", "connector_config"}
)

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator, Callable, Iterable
    from pathlib import Path

    from provide.uterm.annotation import PatternDetector
    from provide.uterm.recording import RecordingStore
    from provide.uterm.server.bridge.hub import TermHub
    from provide.uterm.server.bridge.hub.event_view import EventView
    from provide.uterm.server.capture_state import CaptureRecord, CaptureStateStore


class SessionValidationError(ValueError):
    """Raised when session creation/update data fails format validation."""


class SessionRegistry:
    """Config-backed registry for named hosted sessions and their runtimes."""

    def __init__(
        self,
        sessions: Iterable[SessionDefinition],
        *,
        hub: TermHub,
        public_base_url: str,
        recording: RecordingConfig,
        recording_store: RecordingStore | None = None,
        worker_bearer_token: str | None = None,
        max_sessions: int | None = None,
        detector: PatternDetector | None = None,
        tunnel_tokens: dict[str, dict[str, object]] | None = None,
        block_private_connector_targets: bool = False,
        default_visibility: Visibility = "public",
        capture_state: CaptureStateStore | None = None,
        capture_socket_mode: int = OWNER_ONLY_CAPTURE_SOCKET_MODE,
        on_removed: Callable[[str], None] = lambda _session_id: None,
    ) -> None:
        self._hub = hub
        # Where PAM capture sessions are kept across a restart and after they
        # end (session_persistence); None when neither is configured.
        self._capture_state = capture_state
        # pam.capture_socket_mode: the permissions every capture session's
        # socket is bound with, however the session was made.
        self._capture_socket_mode = capture_socket_mode
        self._recording = recording
        # Egress SSRF posture for connector targets.  Cloud-metadata IPs are
        # ALWAYS blocked at the chokepoint below; private/internal hosts are
        # blocked only when this is True (multi-tenant / hosted posture).
        self._block_private = block_private_connector_targets
        # Visibility for a session created without an explicit ``visibility``
        # (server.security.default_session_visibility). Defaults to ``public``
        # for back-compat; ``private`` gives a "private unless shared" posture.
        self._default_visibility = default_visibility

        if recording_store is None:
            from provide.uterm.recording import LocalFileRecordingStore

            self._recording_store: RecordingStore = LocalFileRecordingStore(recording.directory)
        else:
            self._recording_store = recording_store

        self._public_base_url = public_base_url
        self._worker_bearer_token = worker_bearer_token
        self._max_sessions = max_sessions
        self._detector = detector
        self._tunnel_tokens = tunnel_tokens
        # Told in the same step as a session goes: no other can have its id yet.
        self._on_removed = on_removed
        self._lock = asyncio.Lock()
        self._sessions: dict[str, SessionDefinition] = {session.session_id: session for session in sessions}
        self._runtimes: dict[str, HostedSessionRuntime] = {}
        # Ids whose session is being torn down, or whose leftover recording is
        # being retired before a new session takes them. Held until the old
        # runtime has stopped (its last flush written) and the recording has
        # been retired, so a new session under the id can neither be served
        # the old recording nor receive the old runtime's late writes.
        # Each reserved id's event is set when the reservation is released, for
        # a create waiting on it (see _reserve_for_create).
        self._retiring: dict[str, asyncio.Event] = {}
        hub.on_worker_empty = self._on_worker_empty

    async def _on_worker_empty(self, session_id: str) -> None:
        """Auto-delete an ephemeral session when the last browser disconnects.

        A short grace period lets reconnecting browsers (page refresh, brief
        network drop, or the initial redirect to a freshly-created session) land
        before the session is torn down.
        """
        async with self._lock:
            session = self._sessions.get(session_id)
            if session is None or not session.ephemeral:
                return
        await asyncio.sleep(5)
        if await self._hub.browser_count(session_id) > 0:
            return
        # Re-acquire the lock and verify the session object identity before
        # deleting.  Another coroutine may have deleted and re-created a session
        # under the same ID during the grace period sleep; checking identity
        # prevents silently destroying the freshly-created session.
        async with self._lock:
            if self._sessions.get(session_id) is not session:
                return
            runtime = self._remove_locked(session_id)
        await self._finish_removal(session_id, runtime)

    def _remove_locked(self, session_id: str) -> HostedSessionRuntime | None:
        """Take a session out of the registry and reserve its id.  Caller holds ``self._lock``.

        The id stays reserved (see ``_retiring``) until :meth:`_finish_removal`.
        """
        self._sessions.pop(session_id, None)
        runtime = self._runtimes.pop(session_id, None)
        if self._tunnel_tokens is not None:
            self._tunnel_tokens.pop(session_id, None)
        self._on_removed(session_id)
        self._retiring[session_id] = asyncio.Event()
        return runtime

    def _release_mine(self, session_id: str, reservation: asyncio.Event) -> None:
        """Release *reservation* if it still holds *session_id*; a no-op otherwise.

        Synchronous, with no await, so it needs no lock: nothing else on the
        event loop can run in between. That is what lets a ``finally`` call it
        even when the task was cancelled while waiting for the lock, which would
        otherwise leak the reservation (every later create would wait out
        ``_RESERVED_ID_WAIT_S`` and be refused). Checking the event makes it safe
        to call twice: a later holder's reservation is never released.
        """
        if self._retiring.get(session_id) is reservation:
            del self._retiring[session_id]
            reservation.set()

    async def _reserve_for_create(self, session_id: str) -> asyncio.Event:
        """Reserve *session_id* for a create, waiting out a teardown that holds it.

        A delete (or another create) still retiring the id is waited for, up to
        ``_RESERVED_ID_WAIT_S``: a tty-named PAM id is reused by the next login
        on that tty, and the relay retries an open, so the id is often wanted
        again while its last holder is still going. Then the usual checks run,
        so a session that now exists is still "already exists". Only a teardown
        that outlasts the wait is refused, as "session is being deleted".
        """
        deadline = asyncio.get_running_loop().time() + _RESERVED_ID_WAIT_S
        while True:
            async with self._lock:
                if self._max_sessions is not None and len(self._sessions) >= self._max_sessions:
                    raise ValueError(f"session limit reached: max_sessions={self._max_sessions}")
                if session_id in self._sessions:
                    raise ValueError(f"session already exists: {session_id}")
                pending = self._retiring.get(session_id)
                if pending is None:
                    reservation = asyncio.Event()
                    self._retiring[session_id] = reservation
                    return reservation
            remaining = deadline - asyncio.get_running_loop().time()
            try:
                if remaining <= 0:
                    raise TimeoutError
                await asyncio.wait_for(pending.wait(), remaining)
            except TimeoutError:
                raise ValueError(f"session is being deleted: {session_id}") from None

    async def _finish_removal(self, session_id: str, runtime: HostedSessionRuntime | None) -> None:
        """Stop the removed runtime, retire its recording, then release the id.

        Stop first: it writes the recording's last flush and ``log_stop``, which
        must land in the recording being retired, not in a successor's.
        """
        try:
            if runtime is not None:
                try:
                    await asyncio.wait_for(runtime.stop(), _REMOVAL_STOP_TIMEOUT_S)
                except TimeoutError:
                    # A stop that hangs must not hold the id forever: retire and
                    # release anyway. Whatever it still owed the recording is
                    # lost with the retired file's tail.
                    logger.warning(
                        "session_removal_stop_timed_out session_id=%s timeout_s=%s",
                        session_id,
                        _REMOVAL_STOP_TIMEOUT_S,
                    )
        finally:
            reservation = self._retiring.get(session_id)
            try:
                if self._capture_state is not None:
                    # After the stop, whose last screen this keeps.
                    await self._capture_state.end(session_id)
                await retire_recording(self._recording_store, session_id)
            finally:
                if reservation is not None:
                    self._release_mine(session_id, reservation)

    def _require_session(self, session_id: str) -> SessionDefinition:
        """Return the session definition or raise ``KeyError``.  Caller must hold ``self._lock``."""
        session = self._sessions.get(session_id)
        if session is None:
            raise KeyError(f"unknown session: {session_id!r}")
        return session

    def get_runtime(self, session_id: str) -> HostedSessionRuntime | None:
        """Return the HostedSessionRuntime for *session_id*, or ``None`` if not active."""
        return self._runtimes.get(session_id)

    def _runtime_for(self, session: SessionDefinition) -> HostedSessionRuntime:
        runtime = self._runtimes.get(session.session_id)
        if runtime is None:
            runtime = HostedSessionRuntime(
                session,
                public_base_url=self._public_base_url,
                recording=self._recording,
                recording_store=self._recording_store,
                worker_bearer_token=self._worker_bearer_token,
                hub=self._hub,
                detector=self._detector,
                block_private_connector_targets=self._block_private,
                screen_keeper=self._capture_state.keeper(session) if self._capture_state is not None else None,
                capture_socket_mode=self._capture_socket_mode,
            )
            self._runtimes[session.session_id] = runtime
        return runtime

    async def _save_definition(self, session: SessionDefinition) -> None:
        """Write a kept capture session's definition as it now stands; a no-op for any other."""
        if self._capture_state is not None and self._capture_state.tracks(session):
            await self._capture_state.save_definition(session.session_id)

    async def adopt_restored(self, record: CaptureRecord) -> bool:
        """Re-create a capture session from its file after a restart; False when it cannot be.

        Unlike :meth:`create_session` the recording under the id is kept: it is
        this session's, and the runtime carries on recording under the same
        instance. A session that exists already, or a full registry, keeps the
        record where it is for the next start; a registry that keeps no capture
        sessions adopts none.
        """
        definition = record.definition
        store = self._capture_state
        async with self._lock:
            if store is None or definition.session_id in self._sessions or definition.session_id in self._retiring:
                return False
            if self._max_sessions is not None and len(self._sessions) >= self._max_sessions:
                logger.warning(
                    "capture_state_restore_skipped session_id=%s reason=session_limit", definition.session_id
                )
                return False
            store.adopt(record)
            self._sessions[definition.session_id] = definition
            self._runtime_for(definition)
        return True

    async def _force_release_hijack(self, session_id: str) -> bool:
        return await self._hub.force_release_hijack(session_id)

    async def start_auto_start_sessions(self) -> None:
        for session in list(self._sessions.values()):
            if session.auto_start:
                await self.start_session(session.session_id)

    async def shutdown(self) -> None:
        # Every runtime is stopped even when one fails (a final recording flush
        # that raised): the others' connectors must not outlive the server.
        # The first failure is raised once all of them are down.
        failure: Exception | None = None
        for runtime in list(self._runtimes.values()):
            try:
                await runtime.stop()
            except Exception as exc:
                failure = failure or exc
        if failure is not None:
            raise failure

    async def list_sessions(self) -> list[SessionRuntimeStatus]:
        async with self._lock:
            runtimes = [self._runtime_for(s) for s in self._sessions.values()]
        return [r.status() for r in runtimes]

    async def list_sessions_with_definitions(self) -> list[tuple[SessionRuntimeStatus, SessionDefinition]]:
        """Return (status, definition) pairs in a single lock acquisition."""
        async with self._lock:
            pairs = [(self._runtime_for(s), s) for s in self._sessions.values()]
        return [(r.status(), s) for r, s in pairs]

    async def get_session(self, session_id: str) -> SessionRuntimeStatus:
        async with self._lock:
            session = self._require_session(session_id)
            runtime = self._runtime_for(session)
        return runtime.status()

    async def get_definition(self, session_id: str) -> SessionDefinition | None:
        async with self._lock:
            return self._sessions.get(session_id)

    async def unknown_sessions(self, session_ids: Iterable[str]) -> list[str]:
        """The ids in ``session_ids`` with no definition, in one lock acquisition."""
        async with self._lock:
            return [session_id for session_id in session_ids if session_id not in self._sessions]

    def _validate_create_payload(self, payload: dict[str, Any]) -> tuple[str, str, InputMode, Visibility]:
        """Validate and extract core fields from a session creation payload.

        Raises SessionValidationError on invalid input.
        Returns (session_id, connector_type_raw, input_mode_raw, visibility_raw).
        A payload that omits ``visibility`` takes ``self._default_visibility``
        (server.security.default_session_visibility).
        """
        if payload.get("session_id") is None:
            raise SessionValidationError("session_id is required")
        session_id = str(payload["session_id"])
        if not re.fullmatch(r"[\w\-]+", session_id):
            raise SessionValidationError(f"session_id must match ^[\\w\\-]+$, got: {session_id!r}")
        if len(session_id.encode("utf-8")) > MAX_SESSION_ID_BYTES:
            raise SessionValidationError(
                f"session_id must be at most {MAX_SESSION_ID_BYTES} bytes (UTF-8), got: {session_id!r}"
            )
        connector_type_raw = str(payload.get("connector_type", "shell"))
        from provide.uterm.server.connectors import registered_types

        known = registered_types()
        if connector_type_raw not in known:
            raise SessionValidationError(f"connector_type must be one of {sorted(known)}, got: {connector_type_raw!r}")
        if (problem := unusable_session_field(payload)) is not None:
            raise SessionValidationError(problem)
        input_mode_raw = str(payload.get("input_mode", "open"))
        if input_mode_raw not in {"open", "hijack"}:
            raise SessionValidationError(f"input_mode must be 'open' or 'hijack', got: {input_mode_raw!r}")
        input_mode: InputMode = "hijack" if input_mode_raw == "hijack" else "open"
        visibility_raw = str(payload.get("visibility", self._default_visibility))
        if visibility_raw not in {"public", "operator", "private"}:
            raise SessionValidationError(
                f"visibility must be 'public', 'operator', or 'private', got: {visibility_raw!r}"
            )
        visibility: Visibility = (
            "operator" if visibility_raw == "operator" else "private" if visibility_raw == "private" else "public"
        )
        return session_id, connector_type_raw, input_mode, visibility

    async def create_session(
        self, payload: dict[str, Any], *, validate_connector_target: bool = True
    ) -> SessionRuntimeStatus:
        session_id, connector_type_raw, input_mode_raw, visibility_raw = self._validate_create_payload(payload)
        connector_config = dict(payload.get("connector_config", {}))
        # Egress SSRF chokepoint: EVERY route that creates a session funnels
        # through here, so guarding the connector target once covers them all
        # (no per-route guard to forget).  Converting to SessionValidationError
        # reuses each route's existing 422 mapping.  Imported lazily to avoid an
        # import cycle (egress -> webhooks -> bridge.hub -> egress).
        from provide.uterm.server.egress import EgressBlockedError, assert_session_egress_allowed

        if validate_connector_target:
            try:
                await assert_session_egress_allowed(
                    connector_type_raw, connector_config, block_private=self._block_private
                )
            except EgressBlockedError as exc:
                raise SessionValidationError(str(exc)) from exc
        session = SessionDefinition(
            session_id=session_id,
            display_name=str(payload.get("display_name", session_id)),
            connector_type=connector_type_raw,
            connector_config=connector_config,
            input_mode=input_mode_raw,
            auto_start=bool(payload.get("auto_start")),
            tags=list(payload.get("tags", [])),
            recording_enabled=(
                None if payload.get("recording_enabled") is None else bool(payload.get("recording_enabled"))
            ),
            owner=(None if payload.get("owner") is None else str(payload.get("owner"))),
            visibility=visibility_raw,
            ephemeral=bool(payload.get("ephemeral")),
        )
        reservation = await self._reserve_for_create(session.session_id)
        try:
            # A recording left under this id (a session from before a restart,
            # or one a store kept) is not this new session's: retire it before
            # the session becomes visible, so nothing can read it as this one's.
            await retire_recording(self._recording_store, session.session_id)
            async with self._lock:
                # Released and inserted in one step: no other create can slip in.
                self._release_mine(session.session_id, reservation)
                if self._max_sessions is not None and len(self._sessions) >= self._max_sessions:
                    raise ValueError(f"session limit reached: max_sessions={self._max_sessions}")
                self._sessions[session.session_id] = session
                runtime = self._runtime_for(session)
        finally:
            # However this ended, a cancelled wait for the lock included.
            self._release_mine(session.session_id, reservation)
        await self._save_definition(session)
        if session.auto_start:
            await runtime.start()
        return runtime.status()

    async def update_session(
        self,
        session_id: str,
        payload: dict[str, Any],
        *,
        allow_owner_change: bool = False,
    ) -> SessionRuntimeStatus:
        updates = {k: v for k, v in payload.items() if k in _MUTABLE_SESSION_FIELDS}
        if allow_owner_change and "owner" in payload:
            updates["owner"] = payload["owner"]
        if (problem := unusable_session_field(updates)) is not None:
            raise SessionValidationError(problem)
        async with self._lock:
            session = self._require_session(session_id)
            if not updates:
                # Nothing mutable was sent: report the current status without
                # validating, egress-checking, or touching the connector.
                return self._runtime_for(session).status()
            try:
                validated = SessionDefinition.model_validate({**session.model_dump(mode="python"), **updates})
            except ValidationError as exc:
                raise SessionValidationError(validation_error_message(exc)) from exc
            # Egress chokepoint for mutations: re-validate the EFFECTIVE
            # (merged) connector target so a host CHANGE to a metadata/blocked
            # IP is rejected.  connector_type is immutable, so the session's
            # type is authoritative.  Lazy import avoids an import cycle.
            from provide.uterm.server.egress import EgressBlockedError, assert_session_egress_allowed

            try:
                await assert_session_egress_allowed(
                    session.connector_type,
                    validated.connector_config,
                    block_private=self._block_private,
                )
            except EgressBlockedError as exc:
                raise SessionValidationError(str(exc)) from exc
            runtime = self._runtime_for(session)
            if "connector_config" in updates:
                # Offered to the running connector BEFORE anything is committed,
                # which may take it in place; the status reports whether a
                # restart is still owed. The connector is the only thing that
                # knows its own config schema, and it rejects a config it cannot
                # use (an unknown key, `"cols": "wide"`) with a bare ValueError
                # or TypeError. Raised here, that rejection leaves the stored
                # definition exactly as it was -- had the config been committed
                # first, the next start() would build from it and fail -- and
                # surfaces as SessionValidationError, i.e. a 422, not a 500.
                # A connector must therefore validate the whole config before it
                # changes any of its own state. A stopped session has no
                # connector and validates nothing here.
                # The connector sees the session's CURRENT input_mode; a mode
                # change in the same PATCH reaches it through set_mode() below.
                try:
                    await runtime.reconfigure(validated.connector_config)
                except (ValueError, TypeError) as exc:
                    raise SessionValidationError(f"connector_config rejected: {exc}") from exc
            # Apply non-mode fields immediately; input_mode is deferred
            # to runtime.set_mode() so it only commits after the
            # connector-side change succeeds.
            for field in updates:
                if field != "input_mode":
                    setattr(session, field, getattr(validated, field))
        if "input_mode" in updates:
            await runtime.set_mode(validated.input_mode)
            await self._hub.set_input_mode(session_id, validated.input_mode)
        await self._save_definition(session)
        return runtime.status()

    async def delete_session(self, session_id: str) -> None:
        async with self._lock:
            if session_id in self._retiring:
                # Already being torn down by another call; that call retires it.
                return
            runtime = self._remove_locked(session_id)
        await self._finish_removal(session_id, runtime)

    async def _locked_runtime(self, session_id: str) -> HostedSessionRuntime:
        async with self._lock:
            return self._runtime_for(self._require_session(session_id))

    async def start_session(self, session_id: str) -> SessionRuntimeStatus:
        runtime = await self._locked_runtime(session_id)
        await runtime.start()
        return runtime.status()

    async def stop_session(self, session_id: str) -> SessionRuntimeStatus:
        runtime = await self._locked_runtime(session_id)
        await runtime.stop()
        return runtime.status()

    async def restart_session(self, session_id: str) -> SessionRuntimeStatus:
        runtime = await self._locked_runtime(session_id)
        await runtime.restart()
        return runtime.status()

    async def set_mode(self, session_id: str, mode: str) -> SessionRuntimeStatus:
        async with self._lock:
            session = self._require_session(session_id)
            try:
                SessionDefinition.model_validate({**session.model_dump(mode="python"), "input_mode": mode})
            except ValidationError as exc:
                raise SessionValidationError(validation_error_message(exc)) from exc
            runtime = self._runtime_for(session)
        if mode == "open":
            await self._force_release_hijack(session_id)
        # runtime.set_mode() commits session.input_mode only after the
        # connector-side change succeeds, avoiding state drift on failure.
        await runtime.set_mode(mode)
        # Synchronously update the hub's input_mode so REST acquire checks
        # see the new mode immediately (connector WS pipeline is async).
        # SessionDefinition.model_validate above already enforced the
        # ``Literal['hijack', 'open']`` shape — cast tells mypy that.
        await self._hub.set_input_mode(session_id, mode)  # type: ignore[arg-type]  # ty:ignore[invalid-argument-type]
        await self._save_definition(session)
        return runtime.status()

    async def clear_session(self, session_id: str) -> SessionRuntimeStatus:
        runtime = await self._locked_runtime(session_id)
        await runtime.clear()
        return runtime.status()

    async def set_tunnel_connected(self, session_id: str, connected: bool) -> SessionRuntimeStatus | None:
        """Update tunnel-backed session liveness from the raw /tunnel websocket path."""
        async with self._lock:
            session = self._sessions.get(session_id)
            if session is None:
                return None
            runtime = self._runtime_for(session)
            runtime.set_tunnel_state(connected)
        return runtime.status()

    async def analyze_session(self, session_id: str) -> str:
        runtime = await self._locked_runtime(session_id)
        return await runtime.analyze()

    async def last_snapshot(self, session_id: str, recipient: Any = None, wait_ms: int = 0) -> dict[str, Any] | None:
        # ``recipient`` (the requesting Request) lets the hub apply the same
        # role-scoped output redaction as the live broadcast path so the REST
        # /snapshot read does not bypass a configured policy (M5).
        #
        # ``wait_ms`` asks the worker for a NEW snapshot and waits that long for
        # one to arrive. Without it this method answers from ``last_snapshot``,
        # a cache that is byte-identical whether the worker produced it a
        # millisecond ago or died an hour ago. The freshness fields stamped
        # below exist so the caller can tell those apart; ``wait_ms`` exists so
        # the caller can do something about it.
        fresh: dict[str, Any] | None = None
        if wait_ms > 0:
            # Drive a round trip for freshness, then re-read through
            # get_last_snapshot: only that path applies output redaction, and a
            # poll result must not be a way around the policy.
            fresh = await self._hub.wait_for_snapshot(session_id, timeout_ms=wait_ms)
        snapshot = await self._hub.get_last_snapshot(session_id, recipient=recipient)
        if snapshot is None:
            return None
        return self._stamp_snapshot_freshness(snapshot, requested_fresh=wait_ms > 0, got_fresh=fresh is not None)

    @staticmethod
    def _stamp_snapshot_freshness(
        snapshot: dict[str, Any], *, requested_fresh: bool, got_fresh: bool
    ) -> dict[str, Any]:
        """Annotate a snapshot with how old it is and where it came from.

        A snapshot carries a ``ts`` and nothing else about its provenance, so a
        client polling this endpoint sees a screen with no way to distinguish
        "the terminal is idle" from "the worker stopped answering an hour ago".
        Both render as the same unchanging screen. The three fields added here
        are the whole difference:

        * ``snapshot_age_ms``   -- how stale, or ``None`` if the snapshot has no
          usable ``ts`` (an old worker, or a hand-built one in tests).
        * ``snapshot_source``   -- ``"fresh"`` only when a round trip to the
          worker was requested AND a newer snapshot came back. A request that
          timed out reports ``"cache"``, because that is what the caller is
          holding.
        * ``snapshot_requested`` -- whether a round trip was even attempted, so
          ``"cache"`` on a plain read is not misread as a worker that failed to
          answer.
        """
        ts = snapshot.get("ts")
        age_ms: int | None = None
        # ``bool`` is excluded explicitly because it is a subclass of ``int``:
        # a ``ts`` of ``True`` would otherwise date the snapshot to one second
        # after the epoch and report it as ~57 years stale. ``ts > 0`` rejects
        # the absent-timestamp default of 0 for the same reason.
        if isinstance(ts, int | float) and not isinstance(ts, bool) and ts > 0:
            # max(0, ...) clamps clock skew between the worker and this process.
            # A negative age says nothing, and a consumer comparing it against a
            # staleness threshold would sail straight past it.
            age_ms = max(0, int((time.time() - float(ts)) * 1000))
        snapshot["snapshot_age_ms"] = age_ms
        snapshot["snapshot_source"] = "fresh" if got_fresh else "cache"
        snapshot["snapshot_requested"] = requested_fresh
        return snapshot

    async def events(self, session_id: str, limit: int = 100, recipient: Any = None) -> list[dict[str, Any]]:
        """Recent events, as *recipient*'s output policy lets it read them."""
        return await self._hub.get_recent_events(session_id, limit, recipient)

    async def _event_view(self, session_id: str, recipient: Any, pattern: str | None) -> EventView | None:
        """How *recipient* may see the events; ``None`` when nothing but *pattern* filters them."""
        if recipient is None:
            return None
        return await self._hub.router.event_view(session_id, recipient, pattern)

    async def watch_session_events(
        self,
        session_id: str,
        *,
        timeout_ms: int = 5000,
        event_types: list[str] | None = None,
        pattern: str | None = None,
        max_events: int = 50,
        recipient: Any = None,
    ) -> dict[str, Any]:
        """Long-poll: subscribe to EventBus and return events as they arrive.

        Falls back to the ring buffer when EventBus is not configured on the hub.
        """
        event_bus = getattr(self._hub, "event_bus", None)
        if event_bus is None:
            recent = await self._hub.get_recent_events(session_id, limit=max_events, recipient=recipient)
            return {"events": recent, "dropped_count": 0, "timed_out": False}

        collected: list[dict[str, Any]] = []
        timed_out = False
        timeout_s = timeout_ms / 1000
        deadline = time.monotonic() + timeout_s
        dropped = 0
        view = await self._event_view(session_id, recipient, pattern)

        async with event_bus.watch(
            session_id, event_types=event_types, pattern=pattern if view is None else None
        ) as sub:
            while len(collected) < max_events:
                remaining = deadline - time.monotonic()
                if remaining <= 0:  # pragma: no cover — race: clock advanced between iterations
                    timed_out = True
                    break
                try:
                    item = await asyncio.wait_for(sub.queue.get(), timeout=remaining)
                except TimeoutError:
                    timed_out = True
                    break
                if item is None:  # worker-disconnected sentinel
                    break
                if view is not None:
                    item = await view.show(item)
                    if item is None:
                        continue
                collected.append(item)
            dropped = sub.dropped

        return {"events": collected, "dropped_count": dropped, "timed_out": timed_out}

    async def stream_session_events(
        self,
        session_id: str,
        *,
        event_types: list[str] | None = None,
        pattern: str | None = None,
        heartbeat_s: float = 15.0,
        recipient: Any = None,
    ) -> AsyncGenerator[str, None]:
        """Async generator of SSE-formatted strings for *session_id*.

        Yields ``data: {json}\\n\\n`` per event, a heartbeat line every
        *heartbeat_s* seconds of idle time, and a final
        ``data: {"type":"worker_disconnected"}\\n\\n`` then stops on worker
        disconnect.  Returns immediately (empty generator) when EventBus is
        not configured on the hub.

        For ``snapshot`` events the *data* dict contains ``screen`` so that
        pattern filters in the EventBus work correctly.
        """
        event_bus = getattr(self._hub, "event_bus", None)
        if event_bus is None:
            return
        view = await self._event_view(session_id, recipient, pattern)

        async with event_bus.watch(
            session_id, event_types=event_types, pattern=pattern if view is None else None
        ) as sub:
            while True:
                try:
                    item = await asyncio.wait_for(sub.queue.get(), timeout=heartbeat_s)
                except TimeoutError:
                    yield 'data: {"type":"heartbeat"}\n\n'
                    continue
                if item is None:  # worker-disconnected sentinel
                    yield 'data: {"type":"worker_disconnected"}\n\n'
                    return
                if view is not None:
                    item = await view.show(item)
                    if item is None:
                        continue
                yield f"data: {json.dumps(item)}\n\n"

    async def _flush_runtime_recording(self, session_id: str) -> None:
        async with self._lock:
            runtime = self._runtimes.get(session_id)
        if runtime is not None:
            await runtime.flush_recording()

    async def recording_meta(self, session_id: str) -> dict[str, Any]:
        async with self._lock:
            session = self._require_session(session_id)
            runtime = self._runtime_for(session)
            enabled = runtime.status().recording_enabled

        await self._flush_runtime_recording(session_id)
        meta = await self._recording_store.recording_meta(session_id)
        return {**meta, "enabled": enabled}

    async def recording_path(self, session_id: str) -> Path | None:
        await self._flush_runtime_recording(session_id)
        return await self._recording_store.get_path(session_id)

    async def recording_entries(
        self,
        session_id: str,
        *,
        limit: int = 200,
        offset: int | None = None,
        event: str | None = None,
    ) -> list[dict[str, Any]]:
        await self._flush_runtime_recording(session_id)
        return await self._recording_store.get_entries(session_id, limit=limit, offset=offset, event=event)
