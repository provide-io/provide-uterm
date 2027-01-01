#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Record the screens, input and wire events of a hosted session."""

from __future__ import annotations

import time
from typing import TYPE_CHECKING, Any

from provide.uterm import split_incomplete_escape, strip_ansi
from provide.uterm.server.runtime_connection import ConnectionRecordingMixin
from provide.uterm.server.runtime_helpers import _add_bounded, _read_annotation_key, asks_for_password

if TYPE_CHECKING:
    from provide.uterm.annotation import PatternDetector, StreamingDetector
    from provide.uterm.session_logger import SessionLogger


class RecordingEventsMixin(ConnectionRecordingMixin):
    """Maintain per-session annotation state across reads and snapshots."""

    def __init__(self, detector: PatternDetector | None = None) -> None:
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
            from provide.uterm.annotation import StreamingDetector as DetectorStream

            self._send_stream = DetectorStream(detector)
            self._read_stream = DetectorStream(detector)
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
        self._at_password_prompt = asks_for_password(text)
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
