#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Recording route handlers for the Cloudflare Durable Object session runtime.

Exposes existing ``session_events`` data through recording-compatible routes
so the replay frontend can consume it without changes.

Routes
------
``GET /api/sessions/{id}/recording``           — metadata (enabled, entry count)
``GET /api/sessions/{id}/recording/entries``   — paginated entries as ``{ts, event, data}``
``GET /api/sessions/{id}/recording/download``  — full JSONL stream
"""

from __future__ import annotations

import json
from typing import TYPE_CHECKING
from urllib.parse import parse_qs, quote, urlparse

from provide.uterm.cloudflare.api._numbers import int_or
from provide.uterm.cloudflare.api._stream import stream_of

if TYPE_CHECKING:
    from provide.uterm.cloudflare.cf_types import json_response
else:
    try:
        from provide.uterm.cloudflare.cf_types import json_response
    except ImportError:  # pragma: no cover
        from cf_types import json_response  # type: ignore[import-not-found,no-redef]  # CF flat path

if TYPE_CHECKING:
    from collections.abc import Iterator

    from provide.uterm.cloudflare.contracts import RuntimeProtocol


_LINES_AT_ONCE = 20


async def route_recording(
    runtime: RuntimeProtocol,
    _request: object,
    url: str,
    session_id: str,
    sub: str | None,
) -> object:
    """Dispatch a RouteDef-matched recording sub-route."""

    if session_id != runtime.worker_id:
        return json_response({"error": "not_found"}, status=404)

    if sub is None:
        return _recording_meta(runtime, session_id)

    if sub == "entries":
        return _recording_entries(runtime, session_id, url)

    if sub == "download":
        return _recording_download(runtime, session_id)

    return json_response({"error": "not_found"}, status=404)


def _recording_meta(runtime: RuntimeProtocol, session_id: str) -> object:
    count = runtime.store.count_events(runtime.worker_id)
    return json_response(
        {
            "session_id": session_id,
            "enabled": True,
            "entry_count": count,
            "exists": count > 0,
        }
    )


def _recording_entries(runtime: RuntimeProtocol, _session_id: str, url: str) -> object:
    qs = parse_qs(urlparse(url).query)
    limit = int_or(200, qs.get("limit", [None])[0], min_val=1, max_val=500)
    raw_offset = qs.get("offset", [None])[0]
    offset: int | None = None if raw_offset is None else int_or(0, raw_offset, min_val=0)
    event = qs.get("event", [None])[0]

    entries = runtime.store.list_recording_entries(
        runtime.worker_id,
        limit=limit,
        offset=offset,
        event=event,
    )
    return json_response(entries)


def _recorded(runtime: RuntimeProtocol, end: int) -> Iterator[str]:
    """The whole recording up to *end*, some lines at a time: all of it may be more than there is memory."""
    seq = 0
    while page := runtime.store.list_events_since(runtime.worker_id, seq, _LINES_AT_ONCE):
        seq = page[-1]["seq"]
        entries = ({"ts": e["ts"], "event": e["type"], "data": e["data"]} for e in page if e["seq"] <= end)
        if text := "".join(f"{json.dumps(entry, ensure_ascii=True)}\n" for entry in entries):
            yield text
        if seq >= end:
            return


def _file_name(name: str) -> str:
    """The parameter of a header, which has room for ASCII only."""
    return f'filename="{name}"' if name.isascii() else f"filename*=UTF-8''{quote(name)}"


def _recording_download(runtime: RuntimeProtocol, session_id: str) -> object:
    """Stream all events as JSONL (one JSON object per line)."""
    if TYPE_CHECKING:
        from provide.uterm.cloudflare.cf_types import Response
    else:
        try:
            from provide.uterm.cloudflare.cf_types import Response
        except ImportError:  # pragma: no cover
            from cf_types import Response

    end = runtime.store.current_event_seq(runtime.worker_id)
    return Response(
        stream_of(_recorded(runtime, end)),
        status=200,
        headers={
            "content-type": "application/x-ndjson",
            "content-disposition": f"attachment; {_file_name(f'{session_id}.jsonl')}",
        },
    )
