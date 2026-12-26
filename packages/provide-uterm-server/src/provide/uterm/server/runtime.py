#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Hosted session runtime that bridges a connector into TermHub."""

from __future__ import annotations

import asyncio
import contextlib
import re
import time
import uuid
from typing import TYPE_CHECKING, Any, Literal, cast

from provide.telemetry import get_logger
from provide.uterm import split_incomplete_escape, strip_ansi
from provide.uterm.control_channel import (
    ControlFrameDecoder,
    ControlFrameProtocolError,
    DataChunk,
)
from provide.uterm.server.config_schema import OWNER_ONLY_CAPTURE_SOCKET_MODE
from provide.uterm.server.connectors import SessionConnector, build_connector
from provide.uterm.server.models import RecordingConfig, SessionDefinition, SessionLifecycle, SessionRuntimeStatus
from provide.uterm.server.runtime_connection import ConnectionRecordingMixin

# Re-exported so the public import surface of ``runtime`` is unchanged: tests
# and callers import these helpers directly from ``provide.uterm.server.runtime``.
from provide.uterm.server.runtime_helpers import (
    RunOutcome,  # noqa: F401 — re-export
    _add_bounded,
    _await_task_completion,
    _build_recording_redactor,
    _build_server_redactor,
    _cancel_and_wait,
    _classify_run_error,
    _encode_runtime_frame,
    _read_annotation_key,
    settled_screen_due,
)
from provide.uterm.session_logger import SessionLogger

if TYPE_CHECKING:
    from pathlib import Path

    from provide.uterm.annotation import PatternDetector, StreamingDetector
    from provide.uterm.recording import RecordingStore
    from provide.uterm.server.bridge.hub import TermHub
    from provide.uterm.server.capture_state import ScreenKeeper
    from provide.uterm.shell._http import Send

logger = get_logger(__name__)

#: ``last_error`` of a session that nobody stopped.
_UPSTREAM_ENDED = "the session's program or peer ended"
_REPLACED = "another worker took over this session"


class HostedSessionRuntime(ConnectionRecordingMixin):
    """Long-lived worker runtime for one named hosted session."""

    def __init__(
        self,
        definition: SessionDefinition,
        *,
        public_base_url: str,
        recording: RecordingConfig,
        recording_store: RecordingStore | None = None,
        worker_bearer_token: str | None = None,
        hub: TermHub | None = None,
        detector: PatternDetector | None = None,
        max_buffer_bytes: int = 1_048_576,  # 1MB default
        block_private_connector_targets: bool = False,
        ushell_send: Send | None = None,
        screen_keeper: ScreenKeeper | None = None,
        capture_socket_mode: int = OWNER_ONLY_CAPTURE_SOCKET_MODE,
    ) -> None:
        self.definition = definition
        self._public_base_url = public_base_url.rstrip("/")
        self._recording_cfg = recording
        # One recording redactor per runtime, handed to the SessionLogger of
        # every connection; it follows recording.redact_sensitive.
        self._redactor = _build_recording_redactor(recording.redact_sensitive)
        # status().last_error and the server log are not recording sinks, so
        # error text bound for them is always redacted with the server-default
        # ruleset (as the hub's event ring is), whatever the recording setting.
        self._error_redactor = _build_server_redactor()
        if recording_store is None:
            from provide.uterm.recording import LocalFileRecordingStore

            self._recording_store: RecordingStore = LocalFileRecordingStore(recording.directory)
        else:
            self._recording_store = recording_store
        self._worker_bearer_token = worker_bearer_token
        self._connector: SessionConnector | None = None
        self._config_pending_restart = False
        self._on_metric = hub.metric if hub is not None else (lambda *_a, **_kw: None)
        self._task: asyncio.Task[None] | None = None
        self._queue: asyncio.Queue[dict[str, Any]] | None = None
        self._queue_bytes = 0
        self._max_buffer_bytes = max_buffer_bytes
        self._block_private_connector_targets = block_private_connector_targets
        self._ushell_send = ushell_send
        # pam.capture_socket_mode, for a pty_capture connector's socket.
        self._capture_socket_mode = capture_socket_mode
        self._stop = asyncio.Event()
        self._connected = False
        self._state: SessionLifecycle = "stopped"
        self._stopped_at: float | None = None
        self._last_error: str | None = None
        # A recording close that failed while the run loop was being STOPPED: the
        # loop swallows it (it must still reach cleanup), and stop() raises it
        # once everything is down. See _end_connection_recording.
        self._pending_close_failure: Exception | None = None
        self._recording_path: Path | None = None
        # Names this runtime's recording to the store. A session id outlives the
        # session it names -- a PAM capture id is a pid, and pids are reused --
        # so a reconnect continues the recording only under the same instance,
        # and a later session reusing the id starts its own. A capture session
        # re-created after a restart is the same session, and keeps its own.
        self._screen_keeper = screen_keeper
        self._recording_instance = screen_keeper.recording_instance if screen_keeper else uuid.uuid4().hex
        self._logger: SessionLogger | None = None
        self._detector = detector
        # Per-session streaming wrapper for the *send* path only: keystroke
        # input can fragment a pattern across chunks, while the *read* path
        # already receives the fully reassembled screen. Held per session so
        # carried text never bleeds between sessions (the detector is shared).
        self._send_stream: StreamingDetector | None = None
        # And one for streamed output. The read path's snapshot is a whole screen
        # for most connectors, but a capture connector's is the raw tail of the
        # stream, which a blinking cursor can fill with redraws of a single line;
        # text a rule should match then never reaches a snapshot at all.
        self._read_stream: StreamingDetector | None = None
        if detector is not None:
            from provide.uterm.annotation import StreamingDetector

            self._send_stream = StreamingDetector(detector)
            self._read_stream = StreamingDetector(detector)
        # An escape sequence the last streamed chunk ended inside of, held back
        # and prepended to the next chunk before strip_ansi: see _scan_output.
        self._escape_carry = ""
        # Read-path rules run twice over the same output -- once over each
        # streamed `term` chunk, once over each snapshot screen. Dedupe between
        # the two, keyed by _read_annotation_key (a sha256 of rule id + matched
        # text; never the raw text). THE RULE (ports mirror it exactly):
        #   * _read_annotation_keys: every non-empty key recorded in this
        #     recording, by either path.
        #   * _snapshot_only_keys: non-empty keys the SNAPSHOT path recorded
        #     since the last processed stream chunk.
        #   EMPTY key (an annotation the detector did not build carries
        #     match_key ""): never deduped on either path -- always recorded,
        #     and added to neither set.
        #   Snapshot match: key in _read_annotation_keys -> skip. Otherwise
        #     record it and add the key to BOTH sets.
        #   Stream chunk (non-empty, while recording): for each match, key in
        #     _snapshot_only_keys -> remove it and skip (the snapshot already
        #     recorded this occurrence). Otherwise record it and add the key to
        #     _read_annotation_keys. AFTER the chunk's matches are handled,
        #     _snapshot_only_keys is CLEARED, matched or not.
        # So a pending key absorbs AT MOST ONE same-key match, and only in the
        # very next stream chunk after the snapshot(s). Inside that one chunk a
        # genuinely new occurrence of the same text is indistinguishable from the
        # snapshot's and is absorbed; in any later chunk every match records.
        # Stream-then-snapshot records once, snapshot-then-next-chunk records
        # once, a run of identical snapshots records once, and a command streamed
        # twice (in separate chunks) is annotated twice. Accepted cost: if the
        # snapshot's text reaches the stream only in a LATER chunk (split over
        # several, or after unrelated output), it is recorded a second time -- a
        # duplicate is preferred over a missed annotation. Both sets are bounded
        # (_MAX_READ_ANNOTATION_KEYS, cleared when full), scoped to one recording
        # and reset with it: see _stop_recording.
        self._read_annotation_keys: set[str] = set()
        self._snapshot_only_keys: set[str] = set()
        self._event_seq: int = 0
        self._at_password_prompt: bool = False
        # Output not yet in the recording as a screen: when the first of it
        # came, and when the latest did; and the last screen recorded, and
        # when. See _record_settled_screen.
        self._unrecorded_since: float | None = None
        self._last_output_at: float = 0.0
        self._last_screen_recorded_at: float = float("-inf")
        self._last_screen_recorded: str | None = None

    def _ws_url(self) -> str:
        if self._public_base_url.startswith("https://"):
            return "wss://" + self._public_base_url.removeprefix("https://")
        return "ws://" + self._public_base_url.removeprefix("http://")

    def _recording_enabled(self) -> bool:
        if self.definition.recording_enabled is not None:
            return bool(self.definition.recording_enabled)
        return self._recording_cfg.enabled_by_default

    def status(self) -> SessionRuntimeStatus:
        return SessionRuntimeStatus(
            session_id=self.definition.session_id,
            display_name=self.definition.display_name,
            created_at=self.definition.created_at,
            connector_type=self.definition.connector_type,
            lifecycle_state=self._state,
            input_mode=self.definition.input_mode,
            connected=self._connected,
            auto_start=self.definition.auto_start,
            tags=self.definition.tags,
            recording_enabled=self._recording_enabled(),
            recording_available=self._recording_enabled(),
            owner=self.definition.owner,
            tenant_id=self.definition.tenant_id,
            visibility=self.definition.visibility,
            stopped_at=self._stopped_at,
            last_error=self._last_error,
            config_pending_restart=self._config_pending_restart,
        )

    async def start(self) -> None:
        if self._task is not None and not self._task.done():
            return
        self._stop = asyncio.Event()
        self._queue = asyncio.Queue(maxsize=2000)
        self._state = "starting"
        self._stopped_at = None
        self._last_error = None
        self._pending_close_failure = None
        self._task = asyncio.create_task(self._run())

    async def stop(self) -> None:
        """Stop the run loop, close the recording, release the connector.

        Every step runs even when an earlier one fails. A final recording flush
        that raises (disk full, EACCES) used to skip the connector and the state
        update, leaking the connector's process while the status still read
        running/connected. Now the first failure is kept, the connector is
        discarded and the state is set to stopped regardless, the failure is
        recorded in ``_last_error``, and only then is it re-raised to the caller.

        Which failure is raised, in priority order: (1) the run task's own
        failure; (2) a recording close that failed inside the run loop while it
        was being stopped (``_pending_close_failure``, set by
        ``_end_connection_recording``); (3) a failure closing a recording that
        was still open here.
        """
        self._stop.set()
        failure: Exception | None = None
        try:
            await self._finish_run_task()
        except Exception as exc:
            failure = exc
        failure = failure or self._pending_close_failure
        self._pending_close_failure = None
        try:
            await self._stop_recording()
        except Exception as exc:
            failure = failure or exc
        self._task = None
        await self._keep_last_screen()
        await self._discard_connector()
        self._state = "stopped"
        self._stopped_at = time.time()
        self._connected = False
        if failure is not None:
            self._last_error = str(failure)
            raise failure

    async def _finish_run_task(self) -> None:
        """Cancel the run loop (if still running) and wait for it to end.

        Raises whatever the task itself failed with, other than cancellation.
        """
        task = self._task
        if task is None:
            return
        if task.done():
            with contextlib.suppress(asyncio.CancelledError):
                task.result()
            return
        running_loop = asyncio.get_running_loop()
        task_loop = task.get_loop()
        if task_loop is running_loop:
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await task
        else:
            task_loop.call_soon_threadsafe(task.cancel)
            future = asyncio.run_coroutine_threadsafe(_await_task_completion(task), task_loop)
            with contextlib.suppress(asyncio.CancelledError):
                await asyncio.wrap_future(future)

    async def restart(self) -> None:
        await self.stop()
        await self.start()

    async def set_mode(self, mode: str) -> None:
        if mode not in {"hijack", "open"}:
            raise ValueError(f"invalid mode: {mode}")
        # mypy does not narrow `str in {...}` to a Literal, so the cast stays for it.
        typed_mode = cast("Literal['hijack', 'open']", mode)  # ty:ignore[redundant-cast]
        if self._connector is not None:
            await self._enqueue_messages(await self._connector.set_mode(typed_mode))
        self.definition.input_mode = typed_mode

    async def clear(self) -> None:
        if self._connector is None:
            return
        await self._enqueue_messages(await self._connector.clear())

    def set_tunnel_state(self, connected: bool) -> None:
        """Update tunnel-backed liveness fields from the raw /tunnel websocket path.

        Encapsulates the lifecycle mutations the registry previously poked into
        via private-attribute writes. Mirrors that behavior exactly.
        """
        self._connected = connected
        if connected:
            self._state = "running"
            self._last_error = None
            self._stopped_at = None
        else:
            self._state = "stopped"
            self._stopped_at = time.time()

    async def flush_recording(self) -> None:
        """Flush the active recording logger, if any (no-op when not recording)."""
        if self._logger is not None:
            await self._logger.flush()

    async def analyze(self) -> str:
        if self._connector is None:
            return "connector offline"
        return await self._connector.get_analysis()

    async def get_recording_path(self) -> Path | None:
        return await self._recording_store.get_path(self.definition.session_id)

    async def _enqueue_messages(self, messages: list[dict[str, Any]]) -> None:
        if self._queue is None:
            return
        for msg in messages:
            encoded = _encode_runtime_frame(msg)
            msg_len = len(encoded)
            if self._queue_bytes + msg_len > self._max_buffer_bytes:
                logger.warning(
                    "hosted_session_runtime_buffer_full session_id=%s queue_bytes=%d msg_len=%d max=%d — dropping frame",
                    self.definition.session_id,
                    self._queue_bytes,
                    msg_len,
                    self._max_buffer_bytes,
                )
                self._on_metric("hosted_session_runtime_buffer_full")
                await self._queue.put({"type": "error", "message": "Buffer overflow — input dropped"})
                continue
            self._queue_bytes += msg_len
            await self._queue.put(msg)

    def _effective_connector_config(self, connector_config: dict[str, Any]) -> dict[str, Any]:
        """The config a connector is actually given: the stored one, plus the mode."""
        effective = {**connector_config, "input_mode": self.definition.input_mode}
        if self.definition.connector_type in {"ssh", "telnet", "websocket"}:
            # A session may ask for the block; it cannot lift the server's.
            effective["block_private_connector_targets"] = self._block_private_connector_targets or bool(
                connector_config.get("block_private_connector_targets")
            )
        if self.definition.connector_type == "ushell":
            effective["send"] = self._ushell_send
        if self.definition.connector_type == "pty_capture":
            # The server's, over anything the stored config says: who may
            # connect to a socket this server binds is not a session's to widen.
            effective["socket_mode"] = self._capture_socket_mode
        return effective

    async def reconfigure(self, connector_config: dict[str, Any]) -> None:
        """Offer a stored connector_config change to the running connector.

        A connector with ``reconfigure`` may take it in place and answer True.
        Anything else -- no such method, or a change it cannot apply live -- is
        left for the next start, and the status says a restart is owed. A
        session that is not running owes nothing: its next start builds from the
        stored definition.
        """
        if self._connector is None:
            return
        apply = getattr(self._connector, "reconfigure", None)
        applied = bool(apply(self._effective_connector_config(connector_config))) if callable(apply) else False
        # True means the running connector now matches the WHOLE effective
        # config it was given -- the full stored config, not a delta -- so
        # nothing earlier is still owed either: a socket change that was pending
        # and has since been reverted is settled by this one. False leaves (or
        # makes) a restart owed.
        self._config_pending_restart = not applied

    async def _start_connector(self) -> SessionConnector:
        connector = build_connector(
            self.definition.session_id,
            self.definition.display_name,
            self.definition.connector_type,
            self._effective_connector_config(self.definition.connector_config),
        )
        await connector.start()
        if self._screen_keeper is not None:
            self._screen_keeper.attach(connector)
        if connector.is_connected():
            self._connected = True
        return connector

    async def _start_recording(self) -> None:
        """Open a recording for one bridged connection.

        Separate from the connector because the two have different lifetimes: a
        recording spans one worker connection, and the connector spans the
        session those connections attach to.
        """

        if self._logger is None and self._recording_enabled():
            self._logger = SessionLogger(
                self._recording_store,
                max_bytes=self._recording_cfg.max_bytes,
                control_channel_mode=self._recording_cfg.control_channel_mode,
                redactor=self._redactor,
                # Both flush knobs were previously omitted, so every hosted
                # session recorded at the SessionLogger defaults no matter what
                # the operator configured. It went unnoticed because the
                # interval default (5.0) matches the config default, and because
                # the config name (flush_batch_size) differs from the parameter
                # name (batch_size) — so the mismatch never looked like one.
                flush_interval_s=self._recording_cfg.flush_interval_s,
                batch_size=self._recording_cfg.flush_batch_size,
                instance=self._recording_instance,
            )
            await self._logger.start(self.definition.session_id)
            self._recording_path = await self._recording_store.get_path(self.definition.session_id)

    async def _stop_recording(self) -> None:
        # try/finally: a logger whose stop() raises (its final flush failed) is
        # still dropped, along with everything scoped to its recording, so a
        # failed close never leaves a half-closed logger behind.
        try:
            if self._logger is not None:
                await self._logger.stop()
        finally:
            self._logger = None
            self._recording_path = None
            # Both belong to the recording that just ended: the next one annotates
            # what it sees afresh, and does not begin with a stale half-sequence.
            self._escape_carry = ""
            self._read_annotation_keys.clear()
            self._snapshot_only_keys.clear()

    async def _keep_last_screen(self) -> None:
        """Take the last screen before the connector goes.

        It is what a restart paints back, or what the session leaves as its
        previous one.
        """
        if self._screen_keeper is not None and self._connector is not None:
            await self._screen_keeper.save_now(self._connector)

    async def _discard_connector(self) -> None:
        """Drop the connector alone, leaving the recording where it is.

        Replacing a failed connector says nothing about the recording, which
        belongs to the worker connection and is opened and closed around it.
        """

        connector = self._connector
        self._connector = None
        # The next one is built from the stored definition.
        self._config_pending_restart = False
        if connector is not None:
            with contextlib.suppress(Exception):
                await connector.stop()

    async def _stop_connector(self) -> None:
        # The connector goes even when closing the recording fails.
        try:
            await self._stop_recording()
        finally:
            await self._discard_connector()

    def _note_output(self) -> None:
        now = time.monotonic()
        self._last_output_at = now
        if self._unrecorded_since is None:
            self._unrecorded_since = now
        if self._screen_keeper is not None:
            self._screen_keeper.note_output(now)

    async def _record_settled_screen(self, connector: Any) -> None:
        """Record the session's screen as it changes, at recording.screen_interval_s.

        A connector that streams raw output (a PAM capture) sends a screen only
        when a viewer asks for one, and only a sent screen was recorded, so the
        recording of a session nobody read held its opening screen and nothing
        after it. Taken once output pauses, rather than per chunk: a repaint
        arrives as many chunks, and a screen for each would be a recording of
        halves. Output that never pauses is taken once an interval. A screen
        the same as the last one recorded is not recorded again.
        """

        interval = self._recording_cfg.screen_interval_s
        if interval <= 0 or self._logger is None:
            return
        # Past its quota the recording drops every write: a screen built for
        # it would be rendered only to be thrown away.
        if self._logger.quota_reached:
            return
        now = time.monotonic()
        if not settled_screen_due(
            now,
            pending_since=self._unrecorded_since,
            last_output_at=self._last_output_at,
            last_taken_at=self._last_screen_recorded_at,
            interval=interval,
        ):
            return
        try:
            snapshot = await connector.get_snapshot()
        except Exception as error:
            # A screen for the recording is not worth the session's connection,
            # which an exception here would end. Tried again an interval on.
            self._last_screen_recorded_at = now
            # Redacted as _run redacts a connector's errors: the text can quote
            # what the connector was handed.
            logger.warning(
                "hosted_session_settled_screen_failed session_id=%s error=%s",
                self.definition.session_id,
                self._error_redactor(str(error)),
            )
            return
        if str(snapshot.get("screen", "")) == self._last_screen_recorded:
            self._unrecorded_since = None
            return
        await self._log_snapshot(snapshot, annotate=False)

    async def _log_snapshot(self, msg: dict[str, Any], *, annotate: bool = True) -> None:
        """Record a screen as a "read", and run the read-path rules over it.

        ``annotate=False`` is for a screen the recording took for itself
        (_record_settled_screen). Its output was already scanned as it
        streamed; running the rules over it again, once an interval, would
        re-annotate whatever stays on screen each time the bounded dedupe set
        is cleared, where before only a viewer's read could.
        """
        screen = str(msg.get("screen", ""))
        # Whoever asked for it, this screen is now in the recording.
        self._unrecorded_since = None
        self._last_screen_recorded_at = time.monotonic()
        self._last_screen_recorded = screen
        # Read as text. A rendered screen carries SGR codes and ends each row
        # with a reset, which hides a trailing "Password:" from the prompt check
        # and splits a styled match from the read-path rules.
        text = strip_ansi(screen)
        self._at_password_prompt = bool(re.search(r"(?i)(?:password|passphrase)[^\n]*:\s*$", text.rstrip()))
        if self._logger is None:
            return
        await self._logger.log_screen(msg, screen.encode("cp437", errors="replace"))
        self._event_seq += 1
        if self._detector is not None and annotate:
            for annotation in self._detector.detect("read", text, seq=self._event_seq):
                # The snapshot path DEDUPES (rule in __init__): a match already
                # recorded by the stream or an earlier snapshot is skipped; a new
                # one is recorded and left pending for the next stream chunk. An
                # empty key is never deduped and never remembered.
                key = _read_annotation_key(annotation)
                if key:
                    if key in self._read_annotation_keys:
                        continue
                    self._remember_read_annotation(key)
                    _add_bounded(self._snapshot_only_keys, key)
                await self._logger.log_event("annotation", annotation.to_dict())

    def _remember_read_annotation(self, key: str) -> None:
        """Add *key* to the bounded read-path set, clearing it first when full."""
        _add_bounded(self._read_annotation_keys, key)

    async def _scan_output(self, data: str) -> None:
        """Run read-path rules over streamed output, escape sequences removed.

        Only while recording, as the snapshot path is: annotations are recording
        entries, and with no recording there is nowhere for one to go.

        An escape sequence split across chunks (``...\\x1b[1`` | ``msudo ...``)
        would leave ``msudo`` behind if each chunk were stripped alone, so an
        unterminated trailing sequence is held back in ``_escape_carry`` and
        prepended to the next chunk (``provide.uterm.split_incomplete_escape``, bounded by ``MAX_ESCAPE_CARRY``).

        The stream path records every match -- a command run twice is annotated
        twice -- EXCEPT a match in the first chunk after a snapshot that already
        recorded it (a key in ``_snapshot_only_keys``), which it consumes once
        instead; the pending keys are then cleared, matched or not. Every match
        it records is remembered so the snapshot path, which sees the same text
        again, does not record it a second time. Full rule: ``__init__``.
        """
        if self._logger is None or self._read_stream is None or not data:
            return
        text, self._escape_carry = split_incomplete_escape(self._escape_carry + data)
        for annotation in self._read_stream.detect("read", strip_ansi(text), seq=self._event_seq):
            key = _read_annotation_key(annotation)
            if key:
                if key in self._snapshot_only_keys:
                    self._snapshot_only_keys.discard(key)
                    continue
                self._remember_read_annotation(key)
            await self._logger.log_event("annotation", annotation.to_dict())
        # Pending snapshot keys expire with the first chunk after the snapshot,
        # matched or not, so they never suppress a later, new match.
        self._snapshot_only_keys.clear()

    async def _log_send(self, data: str) -> None:
        if self._logger is not None:
            if self._at_password_prompt:
                await self._logger.log_send_masked(len(data.encode("cp437", errors="replace")))
            else:
                await self._logger.log_send(data)
            self._event_seq += 1
            if self._send_stream is not None:
                for annotation in self._send_stream.detect("send", data, seq=self._event_seq):
                    await self._logger.log_event("annotation", annotation.to_dict())

    async def _log_event(self, event: str, payload: dict[str, Any]) -> None:
        if self._logger is not None:
            await self._logger.log_event(event, payload)

    async def _log_wire_send(self, payload: str, msg: dict[str, Any]) -> None:
        if self._logger is None:
            return
        await self._logger.log_wire("send", payload)
        # term frames are already the wire text itself, and snapshot frames are
        # recorded in full as a "read" event by _log_snapshot right after this
        # (_send_outbound_frame) — a decoded control_send copy of a snapshot
        # would be a third redaction pass over the same screen for no new data.
        if str(msg.get("type") or "") not in ("term", "snapshot"):
            await self._logger.log_control("send", msg)

    async def _log_wire_recv(self, payload: str) -> None:
        if self._logger is not None:
            await self._logger.log_wire("recv", payload)

    async def _log_control_recv(self, msg: dict[str, Any]) -> None:
        if self._logger is not None:
            await self._logger.log_control("recv", msg)

    async def _send_outbound_frame(self, ws: Any, outbound: dict[str, Any]) -> None:
        """Encode and send one outbound frame, logging wire and snapshot events."""
        payload = _encode_runtime_frame(outbound)
        await ws.send(payload)
        await self._log_wire_send(payload, outbound)
        if outbound.get("type") == "snapshot":
            await self._log_snapshot(outbound)
        elif outbound.get("type") == "term":
            self._note_output()
            await self._scan_output(str(outbound.get("data") or ""))

    async def _process_control_msg(
        self,
        connector: Any,
        responses: list[dict[str, Any]],
        message: dict[str, Any],
    ) -> None:
        """Dispatch a single decoded control message to the connector."""
        await self._log_control_recv(message)
        mtype = message.get("type")
        if mtype == "snapshot_req":
            responses.append(await connector.get_snapshot())
        elif mtype == "analyze_req":
            responses.append(
                {
                    "type": "analysis",
                    "formatted": await connector.get_analysis(),
                    "ts": time.time(),
                }
            )
        elif mtype == "control":
            responses.extend(await connector.handle_control(str(message.get("action", ""))))

    async def _process_inbound(
        self,
        ws: Any,
        connector: Any,
        decoder: ControlFrameDecoder,
        raw_text: str,
    ) -> None:
        """Decode inbound data, dispatch events, and send responses."""
        await self._log_wire_recv(raw_text)
        try:
            events = decoder.feed(raw_text)
        except ControlFrameProtocolError as exc:
            raise RuntimeError(f"invalid control channel: {exc}") from exc
        responses: list[dict[str, Any]] = []
        for event in events:
            if isinstance(event, DataChunk):
                await self._log_send(event.data)
                responses.extend(await connector.handle_input(event.data))
                continue
            await self._process_control_msg(connector, responses, event.control)
        for outbound in responses:
            await self._send_outbound_frame(ws, outbound)

    async def _bridge_session(self, ws: Any) -> None:
        connector = self._connector
        if connector is None:
            raise RuntimeError("connector unavailable")
        decoder = ControlFrameDecoder(max_control_payload_bytes=1_048_576, on_error=self._on_metric)
        self._state = "running"
        self._connected = True
        self._last_error = None  # what it recovered from
        await self._enqueue_messages(await connector.set_mode(self.definition.input_mode))
        await self._enqueue_messages([await connector.get_snapshot()])
        await self._log_event("runtime_started", {"session_id": self.definition.session_id})

        recv_task: asyncio.Task[Any] | None = None
        try:
            while not self._stop.is_set():
                await self._record_settled_screen(connector)
                if self._screen_keeper is not None:
                    await self._screen_keeper.save_if_due(connector, time.monotonic())
                if self._queue is not None and not self._queue.empty():
                    outbound = await self._queue.get()
                    encoded = _encode_runtime_frame(outbound)
                    self._queue_bytes = max(0, self._queue_bytes - len(encoded))
                    await self._send_outbound_frame(ws, outbound)
                    continue
                # If recv_task completed while we were processing poll output, handle it
                # now before creating a new one — otherwise its result would be discarded.
                if recv_task is not None and recv_task.done():
                    try:
                        raw = recv_task.result()
                    except asyncio.CancelledError:  # pragma: no cover — WS teardown race
                        break
                    recv_task = None
                    raw_text = raw if isinstance(raw, str) else raw.decode("latin-1", errors="replace")
                    await self._process_inbound(ws, connector, decoder, raw_text)
                    continue
                if not connector.is_connected():
                    return  # what it said last has been sent
                if recv_task is None:
                    recv_task = asyncio.create_task(ws.recv())
                poll_task = asyncio.create_task(connector.poll_messages())
                done, _ = await asyncio.wait({recv_task, poll_task}, timeout=0.5, return_when=asyncio.FIRST_COMPLETED)
                await _cancel_and_wait({cast("asyncio.Task[object]", poll_task)})
                if not done:
                    continue
                if poll_task in done:
                    poll_result = poll_task.result()
                    for outbound in poll_result:
                        await self._send_outbound_frame(ws, outbound)
                    if not poll_result and recv_task not in done:
                        # poll_messages() returned empty instantly — backoff
                        # to avoid hot-spinning when the connector has no
                        # internal wait (e.g. shell, pty, capture connectors).
                        await asyncio.sleep(0.05)
                if recv_task in done:
                    try:
                        raw = recv_task.result()
                    except asyncio.CancelledError:
                        break
                    recv_task = None
                    raw_text = raw if isinstance(raw, str) else raw.decode("latin-1", errors="replace")
                    await self._process_inbound(ws, connector, decoder, raw_text)
        finally:
            if recv_task is not None and not recv_task.done():
                recv_task.cancel()
                with contextlib.suppress(asyncio.CancelledError):
                    await recv_task

    async def _run(self) -> None:
        import websockets

        from provide.uterm.transports.ws_dial import NoRedirectConnection, unquoted

        backoff_s = [0.25, 0.5, 1.0, 2.0, 5.0]
        attempt = 0
        while not self._stop.is_set():
            self._state = "starting"
            connection_error: str | None = None
            try:
                # Kept across worker reconnects rather than rebuilt with each
                # one. A capture connector's socket is a rendezvous point that
                # a running session connected to once, at exec: rebinding it
                # leaves that session writing into a socket nobody holds, with
                # no way to reconnect, and the terminal silently stops
                # appearing anywhere. Only a connector that has actually failed
                # is replaced.
                if self._connector is not None and not self._connector.is_connected():
                    await self._discard_connector()
                if self._connector is None:
                    self._connector = await self._start_connector()
                await self._start_recording()
                worker_url = self._ws_url() + f"/ws/worker/{self.definition.session_id}/term"
                headers = {"Authorization": f"Bearer {self._worker_bearer_token}"} if self._worker_bearer_token else {}
                async with (
                    unquoted(worker_url),
                    websockets.connect(
                        worker_url,
                        create_connection=NoRedirectConnection,
                        additional_headers=headers,
                        open_timeout=10,
                    ) as ws,
                ):
                    await self._bridge_session(ws)
                    # Reset backoff only after a session completes normally,
                    # not on bare TCP connect — prevents tight loops on auth errors.
                    attempt = 0
            except Exception as exc:
                outcome = _classify_run_error(exc)
                if (
                    outcome == "cancelled"
                ):  # pragma: no cover — break exit only reachable on shutdown cancellation, covered by integration
                    break
                if outcome == "replaced":
                    logger.warning("hosted_session_replaced session_id=%s", self.definition.session_id)
                    self._last_error = connection_error = _REPLACED
                    break
                self._state = "error"
                self._connected = False
                # str(exc) can quote what the connector was handed (a URL with
                # credentials, a rejected command line). Each sink redacts it
                # once under its own policy: status() and the server log always
                # get the server-default ruleset (`error`); the runtime_error
                # recording gets the raw text, which SessionLogger.log_event
                # redacts per recording.redact_sensitive.
                raw_error = str(exc)
                error = self._error_redactor(raw_error)
                self._last_error = connection_error = error
                if outcome == "permanent":
                    if isinstance(exc, ValueError):
                        logger.error(
                            "hosted_session_runtime_permanent_failure session_id=%s error=%s",
                            self.definition.session_id,
                            error,
                        )
                        await self._log_runtime_error({"error": raw_error, "permanent": True})
                    else:
                        # Permanent HTTP failure (401/403/404). Log the warning
                        # event first so observers see what failed, then the
                        # error line that explains the stop decision.
                        logger.warning(
                            "hosted_session_runtime_failed session_id=%s error=%s",
                            self.definition.session_id,
                            error,
                        )
                        await self._log_runtime_error({"error": raw_error})
                        _status = getattr(exc, "status_code", None) or getattr(
                            getattr(exc, "response", None), "status_code", None
                        )
                        logger.error(
                            "hosted_session_runtime_permanent_http_error session_id=%s status=%s — stopping",
                            self.definition.session_id,
                            _status,
                        )
                    break
                logger.warning(
                    "hosted_session_runtime_failed session_id=%s error=%s", self.definition.session_id, error
                )
                await self._log_runtime_error({"error": raw_error})
                delay = backoff_s[min(attempt, len(backoff_s) - 1)]
                attempt += 1
                await asyncio.sleep(delay)
            finally:
                self._connected = False
                # The recording belongs to the connection that just ended; the
                # connector belongs to the session and outlives it.
                await self._end_connection_recording(connection_error)
            if self._connector is not None and not self._connector.is_connected():
                # The program or the peer is gone, not the hub. A new one would
                # run its command once more, which nobody has asked for.
                logger.info("hosted_session_upstream_ended session_id=%s", self.definition.session_id)
                self._last_error = _UPSTREAM_ENDED
                await self._keep_last_screen()
                break
        await self._stop_connector()
        self._state = "stopped"
        self._stopped_at = time.time()
