#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Worker-side WebSocket frame helpers for the hijack hub.

Extracted from ``websockets_impl.py`` to keep that module under the source-size
cap. These module-level helpers drive the ``ws_worker_term`` recv loop:

- ``_handle_worker_hello`` — protocol negotiation + input-mode application
  (runs OUTSIDE the per-frame builder guard; carries no validated builder).
- ``_build_worker_frame`` — validated wire-frame construction (runs INSIDE the
  narrow per-frame builder guard).
- ``_dispatch_worker_frame`` — downstream I/O for a built frame (runs OUTSIDE
  the guard so a genuine server-side fault propagates).
"""

from __future__ import annotations

import json
import time
from contextlib import suppress
from typing import TYPE_CHECKING, Any, cast

from provide.telemetry import get_logger
from provide.uterm.bridge.contracts import (
    MAX_PROTOCOL_VERSION,
    MIN_PROTOCOL_VERSION,
    negotiate_protocol_version,
)
from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.bridge.frames import (
    coerce_worker_status_frame,
    make_analysis_frame,
    make_snapshot_frame,
)
from provide.uterm.server.bridge.hub.screen_for_one import is_for_those_who_wait, show_those_who_wait
from provide.uterm.server.bridge.models import _safe_float, _safe_int

if TYPE_CHECKING:
    from fastapi import WebSocket

    from provide.uterm.server.bridge.hub import TermHub
else:
    WebSocket = Any

logger = get_logger(__name__)


async def _handle_worker_hello(hub: TermHub, websocket: WebSocket, worker_id: str, msg: dict[str, Any]) -> bool:
    """Handle a ``worker_hello`` frame: negotiate protocol + apply input mode.

    Returns ``True`` if the caller should ``break`` the recv loop (protocol
    mismatch → 1002 close), ``False`` to ``continue``. Carries no validated
    frame builder, so it lives OUTSIDE the per-frame builder guard.
    """
    _hello_mode = msg.get("input_mode")
    # Protocol range negotiation. Workers may send either the legacy
    # ``protocol_version`` field (single int) or the new ``protocol`` object
    # ``{min, max, preferred}``. Absent fields default to ``{min=1, max=1}`` —
    # preserves behaviour for old clients that never advertised.
    _proto_block = msg.get("protocol")
    if isinstance(_proto_block, dict):
        _client_min = _safe_int(_proto_block.get("min"), MIN_PROTOCOL_VERSION, min_val=1)
        _client_max = _safe_int(_proto_block.get("max"), MAX_PROTOCOL_VERSION, min_val=1)
    elif "protocol_version" in msg:
        _legacy_v = _safe_int(msg.get("protocol_version"), 0)
        _client_min = _legacy_v if _legacy_v >= 1 else 1
        _client_max = _client_min
    else:
        _client_min = 1
        _client_max = 1
    _selected = negotiate_protocol_version(_client_min, _client_max)
    if _selected is None:
        # No overlap → close 1002. Send a structured error frame first so the
        # worker can surface a meaningful disconnect reason.
        logger.warning(
            "worker_hello_protocol_mismatch worker_id=%s client=[%d,%d] server=[%d,%d]",
            worker_id,
            _client_min,
            _client_max,
            MIN_PROTOCOL_VERSION,
            MAX_PROTOCOL_VERSION,
        )
        with suppress(Exception):
            await websocket.send_text(
                encode_control_frame(
                    {
                        "type": "error",
                        "reason": "protocol_mismatch",
                        "client_min": _client_min,
                        "client_max": _client_max,
                        "server_min": MIN_PROTOCOL_VERSION,
                        "server_max": MAX_PROTOCOL_VERSION,
                    }
                )
            )
            await websocket.close(code=1002, reason="protocol_mismatch")
        return True
    if _hello_mode in ("hijack", "open"):
        mode_applied = await hub.set_worker_hello(worker_id, _hello_mode, _selected)
        if mode_applied:  # pragma: no branch — set_worker_hello returns False only on a missing worker registration, already filtered upstream
            await hub.broadcast_hijack_state(worker_id)
        logger.info(
            "worker_hello worker_id=%s input_mode=%s protocol_selected=%d applied=%s",
            worker_id,
            _hello_mode,
            _selected,
            mode_applied,
        )
    elif _hello_mode is not None:
        logger.warning(
            "worker_hello_invalid_mode worker_id=%s input_mode=%r — expected 'hijack' or 'open', ignoring",
            worker_id,
            _hello_mode,
        )
    return False


def _opt_int(value: Any) -> int | None:
    """Coerce to ``int`` but preserve absence as ``None``.

    Deliberately NOT ``_safe_int``, which substitutes a default: a worker that
    predates the ingest counters must stay distinguishable from one reporting a
    genuine zero. Collapsing the two would make "nothing was ever read" and
    "this build cannot tell you" the same value — which is the exact ambiguity
    these counters exist to remove.
    """
    return value if isinstance(value, int) and not isinstance(value, bool) else None


def _build_worker_frame(mtype: str, msg: dict[str, Any]) -> dict[str, Any]:
    """Build the validated wire frame for a worker control frame.

    Runs INSIDE the narrow per-frame guard: a malformed worker frame makes the
    builder raise (ValidationError/ValueError/KeyError/TypeError), which the
    caller isolates. No state is mutated here, so a build failure cannot leave
    partial state. The matching downstream I/O lives in
    ``_dispatch_worker_frame`` and runs OUTSIDE the guard.
    """
    frame = _frame_of(mtype, msg)
    # What no viewer can be sent is refused here, for one of them would be the
    # first to notice: a lone surrogate, which JSON has an escape for and UTF-8
    # nothing. ``UnicodeEncodeError`` is a ``ValueError``.
    json.dumps(frame, ensure_ascii=False, allow_nan=False).encode()
    return frame


def _frame_of(mtype: str, msg: dict[str, Any]) -> dict[str, Any]:
    if mtype == "snapshot":
        return cast(
            "dict[str, Any]",
            make_snapshot_frame(
                screen=str(msg.get("screen", "")),
                cursor=cast("dict[str, int]", msg.get("cursor", {"x": 0, "y": 0})),
                cols=_safe_int(msg.get("cols"), 80, min_val=1),
                rows=_safe_int(msg.get("rows"), 25, min_val=1),
                screen_hash=str(msg.get("screen_hash", "")),
                cursor_at_end=bool(msg.get("cursor_at_end", True)),
                has_trailing_space=bool(msg.get("has_trailing_space", False)),
                prompt_detected=cast("dict[str, Any] | None", msg.get("prompt_detected")),
                raw_tail=cast("str | None", msg.get("raw_tail")),
                # This frame is REBUILT from an explicit field list, so anything
                # not named here is silently dropped in transit. The ingest
                # counters are only useful end-to-end — forwarding them is what
                # makes a frozen-screen report decisive at the consumer.
                chunks_read=_opt_int(msg.get("chunks_read")),
                bytes_read=_opt_int(msg.get("bytes_read")),
                ts=_safe_float(msg.get("ts"), time.time()),
            ),
        )
    if mtype == "analysis":
        return cast(
            "dict[str, Any]",
            make_analysis_frame(
                formatted=str(msg.get("formatted", "")),
                raw=msg.get("raw"),
                ts=_safe_float(msg.get("ts"), time.time()),
            ),
        )
    # mtype == "status" — the only remaining builder branch (filtered upstream).
    return cast("dict[str, Any]", coerce_worker_status_frame(msg))


async def _dispatch_worker_frame(
    hub: TermHub,
    worker_id: str,
    mtype: str,
    frame: dict[str, Any],
    expected_worker: WebSocket | None = None,
    req_id: Any = None,
) -> None:
    """Run the downstream I/O for a successfully-built worker frame.

    Runs OUTSIDE the per-frame builder guard: a failure here (snapshot commit /
    broadcast / append_event / redaction) is a genuine server-side fault and must
    propagate to the outer handler, NOT be mis-isolated as an "invalid worker
    frame" (which would mis-count it and silently swallow a real bug).

    *req_id* is that of the question that a snapshot answers.
    """
    if mtype == "snapshot" and expected_worker is not None and is_for_those_who_wait(req_id):
        await show_those_who_wait(hub, worker_id, frame, expected_worker)
    elif mtype == "snapshot":
        if expected_worker is None:
            committed = await hub.commit_snapshot_event(worker_id, frame)
            await hub.broadcast(worker_id, committed)
        else:
            owned_commit = await hub.commit_snapshot_event(worker_id, frame, expected_worker=expected_worker)
            if owned_commit is not None:
                await hub.broadcast(
                    worker_id,
                    owned_commit,
                    expected_worker=expected_worker,
                    expected_event_seq=int(owned_commit["event_seq"]),
                )
    elif mtype == "analysis":
        await hub.broadcast(worker_id, frame)
    else:  # mtype == "status"
        await hub.broadcast(worker_id, frame)
        await hub.append_event(worker_id, "worker_status", {"status": frame})
