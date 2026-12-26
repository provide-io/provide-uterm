#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import contextlib
import time
from collections.abc import Awaitable, Callable, Mapping
from itertools import islice
from typing import TYPE_CHECKING, Any
from urllib.parse import parse_qs, urlparse

from provide.uterm.api_routes import API_ROUTES, RouteDef, RouteRegistry, RouteScope
from provide.uterm.cloudflare.api._as_shown import as_shown
from provide.uterm.cloudflare.api._body import NAMES_A_TENANT
from provide.uterm.cloudflare.api._numbers import int_or
from provide.uterm.cloudflare.api._redaction_rules import redact
from provide.uterm.cloudflare.auth.access import session_record
from provide.uterm.cloudflare.state.registry import KV_REFRESH_S, SESSION_KEY_PREFIX, is_described

from provide.uterm.server._patterns import MAX_SEARCHED_CHARS, compile_bounded

from ._hijack import set_input_mode
from ._recording import route_recording
from ._shared import (
    _extract_prompt_id,
    _session_status_item,
    _wait_for_analysis,
)

try:
    from provide.uterm.cloudflare.do._sse import route_sse
    from provide.uterm.cloudflare.do._webhooks import route_webhooks
    from provide.uterm.cloudflare.do.ushell import end_shell, open_shell
except ImportError:  # pragma: no cover — CF flat-path fallback
    from do._sse import route_sse  # type: ignore[import-not-found,no-redef]  # ty:ignore[unresolved-import]
    from do._webhooks import route_webhooks  # type: ignore[import-not-found,no-redef]  # ty:ignore[unresolved-import]
    from do.ushell import end_shell, open_shell  # type: ignore[import-not-found,no-redef]  # ty:ignore[unresolved-import]

if TYPE_CHECKING:
    from provide.uterm.cloudflare.cf_types import json_response
else:
    try:
        from provide.uterm.cloudflare.cf_types import json_response
    except ImportError:  # pragma: no cover
        from cf_types import (
            json_response,  # type: ignore[import-not-found,no-redef]  # CF flat path  # pragma: no cover
        )

if TYPE_CHECKING:
    from provide.uterm.cloudflare.contracts import RuntimeProtocol


# The longest pattern of a watch.
_MAX_WATCH_PATTERN_CHARS = 200

SessionHandler = Callable[..., Awaitable[object]]
SESSION_ROUTE_REGISTRY = RouteRegistry(tuple(route for route in API_ROUTES if route.scope is RouteScope.SESSION))


async def _get_session(
    runtime: RuntimeProtocol,
    request: object,
    _path: str,
    _url: str,
    _route: RouteDef,
    _params: Mapping[str, str],
) -> object:
    within = await runtime.is_of_the_tenant(request)
    return json_response(session_record(_session_status_item(runtime), within=within))


async def _snapshot(
    runtime: RuntimeProtocol, _request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    snapshot2: dict[str, object] | None = runtime.last_snapshot
    if snapshot2 is None:
        row = runtime.store.load_session(runtime.worker_id)
        snapshot2 = row.get("last_snapshot") if row else None
    return json_response(
        {
            "session_id": runtime.worker_id,
            "snapshot": snapshot2,
            "prompt_detected": snapshot2.get("prompt_detected") if snapshot2 else None,
            "prompt_id": _extract_prompt_id(snapshot2),
        }
    )


async def _events(
    runtime: RuntimeProtocol, request: object, _path: str, url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    qs = parse_qs(urlparse(url).query)
    after_seq = int_or(0, qs.get("after_seq", ["0"])[0])
    limit = int_or(100, qs.get("limit", ["100"])[0], min_val=1, max_val=500)
    rows = runtime.store.list_events_since(runtime.worker_id, after_seq, limit)
    latest_seq = runtime.store.current_event_seq(runtime.worker_id)
    min_event_seq = runtime.store.min_event_seq(runtime.worker_id)
    return json_response(
        {
            "session_id": runtime.worker_id,
            "after_seq": after_seq,
            "latest_seq": latest_seq,
            "min_event_seq": min_event_seq,
            "has_more": len(rows) >= limit,
            "events": list(await as_shown(runtime, request, rows)),
        }
    )


async def _events_watch(
    runtime: RuntimeProtocol, request: object, _path: str, url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    """The newest events that are wanted, at once: an object that waited for more would be kept awake."""
    qs = parse_qs(urlparse(url).query)
    max_events = int_or(50, qs.get("max_events", ["50"])[0], min_val=1, max_val=200)
    event_types = {item for item in qs.get("event_types", [""])[0].split(",") if item}
    events = await as_shown(runtime, request, runtime.store.newest_events(runtime.worker_id))
    if event_types:
        events = (event for event in events if event["type"] in event_types)
    pattern = qs.get("pattern", [None])[0]
    if pattern:
        try:
            regex = compile_bounded(pattern, _MAX_WATCH_PATTERN_CHARS)
        except ValueError as exc:
            return json_response({"error": f"invalid pattern: {exc}"}, status=422)
        events = (event for event in events if regex.search(str(event["data"].get("screen", ""))[:MAX_SEARCHED_CHARS]))
    newest = list(islice(events, max_events))
    return json_response({"events": newest[::-1], "dropped_count": 0, "timed_out": False})


async def _set_mode(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    return await set_input_mode(runtime, request)


def _forget_screen(runtime: RuntimeProtocol) -> None:
    """Forget the screen, also what is put away of it: that would be shown again."""
    runtime.last_snapshot = None
    runtime.store.save_snapshot(runtime.worker_id, None)


async def _clear(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    if not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    if runtime._ushell is not None:
        await runtime._ushell.clear()
    else:
        _forget_screen(runtime)
        await runtime.request_snapshot()
    return json_response(_session_status_item(runtime))


async def _analyze(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    if not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    # What the worker said before is no answer to this.
    runtime.last_analysis = None
    if not await runtime.request_analysis():
        return json_response({"error": "no_worker"}, status=409)
    analysis = await _wait_for_analysis(runtime, timeout_ms=5_000)
    return json_response({"ok": True, "analysis": analysis, "worker_id": runtime.worker_id})


async def _delete(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    if not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    await delete_session(runtime)
    return json_response({"ok": True, "session_id": runtime.worker_id, "deleted": True})


async def delete_session(runtime: RuntimeProtocol, *, due: float | None = None) -> None:
    """Erase the session, and end it for everybody."""

    def erase() -> None:
        deleted_at = time.time()
        runtime.store.erase(runtime.worker_id, deleted_at)
        runtime.lifecycle_state = "deleted"
        runtime._deleted_at = deleted_at  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]

    await _end(runtime, erase, due=due)


async def make_room(runtime: RuntimeProtocol) -> None:
    """End the session that had this id before, if it has not ended, and forget it: the next one is another."""

    def forget() -> None:
        runtime.store.forget()
        runtime.lifecycle_state = "stopped"
        runtime.input_mode = "hijack"
        runtime.last_snapshot = None
        runtime.last_analysis = None
        # What it was set to is forgotten with the rest.
        runtime._alarm_at = None  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]

    await _end(runtime, forget)


async def _end(runtime: RuntimeProtocol, forget: Callable[[], None], *, due: float | None = None) -> None:
    async with runtime.input_delivery_guard():
        if due is not None:
            # Recheck under the same lock as installing a replacement. Drain old
            # registry writes before deleting the entry. A failed delete keeps
            # the deadline so the next alarm can finish the job.
            async with runtime._entry_lock:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
                kept = runtime.store.load_tunnel_invite_state(runtime.worker_id) or {}
                if (
                    kept.get("_tunnel_due") != due
                    or runtime.worker_ws is not None
                    or getattr(runtime, "_worker_generation", None) is not None
                    or runtime._ushell is not None
                ):
                    return
                registry = getattr(runtime.env, "SESSION_REGISTRY", None)
                if registry is not None:
                    try:
                        await registry.delete(f"{SESSION_KEY_PREFIX}{runtime.worker_id}")
                    except Exception:
                        runtime.wake_at(time.time() + KV_REFRESH_S)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
                        return
        # First: a session that cannot be erased would be back after a while.
        forget()
        if turns := getattr(runtime, "turns", None):
            turns.reset()
        sockets = [
            runtime.worker_ws,
            *getattr(runtime, "browser_sockets", {}).values(),
            *getattr(runtime, "raw_sockets", {}).values(),
        ]
        runtime.worker_ws = None
        # Its worker still says that it is gone, which is nothing to whoever comes next.
        runtime._worker_generation = None  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        for sockets_by_id in (getattr(runtime, "browser_sockets", None), getattr(runtime, "raw_sockets", None)):
            if sockets_by_id is not None:
                sockets_by_id.clear()
        getattr(runtime, "browser_hijack_owner", {}).clear()
        getattr(runtime, "browser_resume_tokens", {}).clear()
        active = runtime.hijack.session
        if active is not None:
            runtime.hijack.release(active.hijack_id)
            runtime.clear_lease()
    for sock in sockets:
        if sock is not None:
            with contextlib.suppress(Exception):
                sock.close(1001, "session deleted")
    shell, runtime._ushell = runtime._ushell, None
    if shell is not None:
        await shell.stop()
    # What is on its way to the registry arrives before the Worker deletes or replaces the entry.
    async with runtime._entry_lock:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        pass


async def _restart(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    if not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    _forget_screen(runtime)
    async with runtime.input_delivery_guard():
        worker_ws = runtime.worker_ws
        runtime.worker_ws = None
    if worker_ws is not None:
        with contextlib.suppress(Exception):
            worker_ws.close(1001, "restart requested")
    await end_shell(runtime)
    await _start_shell(runtime)
    return json_response({**_session_status_item(runtime), "restarted": True})


async def _start_shell(runtime: RuntimeProtocol) -> None:
    """Start the shell of a session that is one, if somebody is there and it does not run."""
    shell = open_shell(runtime)
    if shell is not None:
        await shell.start()


async def _connect(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    if not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    # A Durable Object cannot start an external connector process, but it can
    # its own shell.
    await _start_shell(runtime)
    if runtime.worker_ws is None and runtime._ushell is None:
        return json_response({"error": "no_worker"}, status=409)
    runtime.lifecycle_state = "running"
    return json_response(_session_status_item(runtime))


async def _disconnect(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    if not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    async with runtime.input_delivery_guard():
        worker_ws = runtime.worker_ws
        runtime.worker_ws = None
    if worker_ws is not None:
        with contextlib.suppress(Exception):
            worker_ws.close(1001, "disconnect requested")
    if not await end_shell(runtime):
        runtime.lifecycle_state = "stopped"
        await runtime.report_to_registry(connected=False)
    return json_response(_session_status_item(runtime))


async def _update(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    if not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    payload = await runtime.request_json(request)
    if "tenant_id" in payload:
        return json_response({"error": NAMES_A_TENANT}, status=422)
    supported = frozenset({"display_name", "tags", "visibility"})
    unsupported = sorted(set(payload) - supported)
    if not payload or unsupported:
        return json_response({"error": "unsupported session update fields", "fields": unsupported}, status=422)
    if not is_described(runtime.meta) and runtime._registry_unreadable:
        # The session may be somebody's, whose description this one would take
        # the place of.
        return json_response({"error": "registry_unavailable"}, status=503)
    next_meta = dict(runtime.meta)
    if "display_name" in payload:
        display_name = payload["display_name"]
        if not isinstance(display_name, str) or not display_name.strip():
            return json_response({"error": "display_name must be a non-empty string"}, status=422)
        next_meta["display_name"] = display_name.strip()
    if "tags" in payload:
        tags = payload["tags"]
        if not isinstance(tags, list) or not all(isinstance(tag, str) for tag in tags):
            return json_response({"error": "tags must be a list of strings"}, status=422)
        next_meta["tags"] = tags
    if "visibility" in payload:
        visibility = payload["visibility"]
        if visibility not in {"public", "operator", "private"}:
            return json_response({"error": "visibility must be public, operator, or private"}, status=422)
        next_meta["visibility"] = visibility
    if not is_described(next_meta):
        next_meta["visibility"] = "private"
    runtime.meta = next_meta
    runtime.store.save_session_meta(runtime.worker_id, runtime.meta)
    await runtime.end_without_right()
    await runtime.report_to_registry(connected=None)
    return json_response(_session_status_item(runtime))


def _text(payload: dict[str, Any], name: str) -> str:
    """A field as text. One that is null is one that was left out."""
    value = payload.get(name)
    return "" if value is None else str(value)


async def _annotate(
    runtime: RuntimeProtocol, request: object, _path: str, _url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    if not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    payload = await runtime.request_json(request)
    label = _text(payload, "label").strip()
    if not label:
        return json_response({"error": "label is required"}, status=400)
    severity = _text(payload, "severity") or "info"
    if severity not in {"info", "warning", "high", "critical"}:
        return json_response({"error": f"invalid severity: {severity}"}, status=400)
    from provide.uterm.redaction import redact_structure

    # The frame is stored in the event ring, broadcast to every browser and
    # delivered to webhooks, so the operator's free text is redacted first --
    # the same shared, key-aware walker and server-default ruleset the FastAPI
    # hub applies to annotation events before they enter its ring.
    event: dict[str, object] = redact_structure(
        {
            "type": "annotation",
            "label": label,
            "description": _text(payload, "description"),
            "severity": severity,
            "ts": time.time(),
        },
        redact,
        key_aware=True,
    )
    await runtime.broadcast_worker_frame(event)
    return json_response({"ts": event["ts"], "seq": runtime.store.current_event_seq(runtime.worker_id)})


async def _events_stream(
    runtime: RuntimeProtocol, request: object, _path: str, url: str, _route: RouteDef, _params: Mapping[str, str]
) -> object:
    return await route_sse(runtime, request, url, runtime.worker_id)


async def _recording(
    runtime: RuntimeProtocol, request: object, _path: str, url: str, route: RouteDef, _params: Mapping[str, str]
) -> object:
    suffix = route.operation.removeprefix("sessions.recording")
    sub = suffix.removeprefix("_") or None
    return await route_recording(runtime, request, url, runtime.worker_id, sub)


async def _webhooks(
    runtime: RuntimeProtocol, request: object, path: str, url: str, route: RouteDef, params: Mapping[str, str]
) -> object:
    return await route_webhooks(
        runtime, request, path, url, route.method.value, runtime.worker_id, params.get("webhook_id")
    )


SESSION_CAPABILITIES: dict[str, SessionHandler] = {
    "sessions.get": _get_session,
    "sessions.update": _update,
    "sessions.delete": _delete,
    "sessions.connect": _connect,
    "sessions.disconnect": _disconnect,
    "sessions.restart": _restart,
    "sessions.set_mode": _set_mode,
    "sessions.clear": _clear,
    "sessions.annotate": _annotate,
    "sessions.analyze": _analyze,
    "sessions.snapshot": _snapshot,
    "sessions.events": _events,
    "sessions.events_watch": _events_watch,
    "sessions.events_stream": _events_stream,
    "sessions.recording": _recording,
    "sessions.recording_entries": _recording,
    "sessions.recording_download": _recording,
    "sessions.webhooks.create": _webhooks,
    "sessions.webhooks.list": _webhooks,
    "sessions.webhooks.delete": _webhooks,
}


def _validate_session_capabilities() -> None:
    """Ensure the Durable Object owns every shared session capability only."""
    SESSION_ROUTE_REGISTRY.validate_capabilities(SESSION_CAPABILITIES)
    global_capabilities = {route.capability for route in API_ROUTES if route.scope is RouteScope.GLOBAL}
    if global_capabilities & set(SESSION_CAPABILITIES):
        msg = "global RouteDef capability registered in Durable Object"
        raise ValueError(msg)


_validate_session_capabilities()
