#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import contextlib
import re
from typing import TYPE_CHECKING
from urllib.parse import parse_qs, urlparse

from provide.uterm.cloudflare.api._numbers import int_or
from provide.uterm.cloudflare.auth.visitor import SIGNED_OUT

from provide.uterm.identity import identity_of

from ._shared import (
    _MAX_INPUT_CHARS,
    _MAX_REGEX_LEN,
    _MAX_TIMEOUT_MS,
    PromptRegexError,
    _extract_hijack_id,
    _extract_prompt_id,
    _mono_to_wall,
    _parse_lease_s,
    _wait_for_prompt,
    build_hijack_events_response,
    build_hijack_snapshot_response,
    compile_expect_regex,
)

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

    from provide.uterm.bridge.coordinator import HijackSession


async def _may_release(runtime: RuntimeProtocol, request: object, session: HijackSession) -> bool:
    """Whether a caller who drives the terminal may end a hijack whose id he has.

    As on the hosted server that is whoever acquired it, the session's owner
    and an admin of the deployment. What a guest acquired who did not sign in
    goes by its id.
    """
    return (
        session.acquired_by is None
        or session.acquired_by == await runtime.identity_for_request(request)
        or await runtime.may_manage_session(request)
    )


async def set_input_mode(runtime: RuntimeProtocol, request: object) -> object:
    """Change who types: whoever drives, or everybody.

    That is for the session's owner and for whoever may make a hijack, the
    holder of a control link among them.
    """
    if await runtime.browser_role_for_request(request) != "admin" and not await runtime.may_manage_session(request):
        return json_response({"error": "owner or admin role required"}, status=403)
    payload = await runtime.request_json(request)
    mode = str(payload.get("input_mode") or "")
    if mode not in {"hijack", "open"}:
        return json_response({"error": "input_mode must be 'hijack' or 'open'"}, status=400)
    async with runtime.input_delivery_guard():
        if mode == "open" and runtime.hijack.session is not None:
            return json_response({"error": "Cannot switch to open while hijack is active."}, status=409)
        runtime.input_mode = mode
        runtime.store.save_input_mode(runtime.worker_id, mode)
    await runtime.broadcast_hijack_state()
    return json_response({"ok": True, "input_mode": mode, "worker_id": runtime.worker_id})


async def route_hijack(
    runtime: RuntimeProtocol,
    request: object,
    path: str,
    url: str,
    method: str,
) -> object | None:
    """Handle all /hijack/ routes. Returns a response if matched, or None."""

    if path.endswith("/hijack/acquire") and method == "POST":
        # Hijack requires admin role.
        if await runtime.browser_role_for_request(request) != "admin":
            return json_response({"error": "admin role required"}, status=403)
        visitor = await runtime.visitor_of(request)
        payload = await runtime.request_json(request)
        owner = str(payload.get("owner") or "operator")
        lease_s, lease_error = _parse_lease_s(payload)
        if lease_error is not None or lease_s is None:
            return json_response({"error": lease_error or "invalid lease_s"}, status=400)
        acquired_by = identity_of(visitor.principal)
        async with runtime.input_delivery_guard():
            end = runtime.end_of(visitor, "admin")
            if end is not None:
                # They have lost the right to it since they were let in.
                return (
                    json_response({"error": "authentication required"}, status=401)
                    if end is SIGNED_OUT
                    else json_response({"error": "forbidden"}, status=403)
                )
            active = runtime.hijack.session
            # The label is the caller's own word. Only who acquired the lease
            # renews it, and a browser's lease is nobody's to renew here.
            if active is not None and active.owner == owner and active.acquired_by != acquired_by:
                return json_response({"error": "owner_mismatch"}, status=409)
            result = runtime.hijack.acquire(owner, lease_s)
            if not result.ok:
                return json_response({"error": result.error}, status=409)
            result.session.acquired_by = acquired_by
            runtime.persist_lease(result.session)
            runtime.remember_holder(result.session.hijack_id, visitor)
            # Only send pause on a fresh acquisition; a same-owner renewal leaves the
            # worker already paused and a redundant pause frame could confuse workers
            # that track pause/resume counts or that need to acknowledge a new hijack_id.
            if not result.is_renewal and not await runtime.push_worker_control("pause", owner=owner, lease_s=lease_s):
                runtime.hijack.release(result.session.hijack_id)
                runtime.clear_lease()
                return json_response({"error": "no_worker"}, status=409)
        await runtime.broadcast_hijack_state()
        return json_response(
            {
                "ok": True,
                "worker_id": runtime.worker_id,
                "hijack_id": result.session.hijack_id,
                "lease_expires_at": _mono_to_wall(result.session.lease_expires_at),
                "owner": owner,
            }
        )

    if "/hijack/" in path and path.endswith("/heartbeat") and method == "POST":
        if await runtime.browser_role_for_request(request) != "admin":
            return json_response({"error": "admin role required"}, status=403)
        hijack_id = _extract_hijack_id(path)
        if not hijack_id:
            return json_response({"error": "not_found", "path": path}, status=404)
        payload = await runtime.request_json(request)
        lease_s, lease_error = _parse_lease_s(payload)
        if lease_error is not None or lease_s is None:
            return json_response({"error": lease_error or "invalid lease_s"}, status=400)
        visitor = await runtime.visitor_of(request)
        acquired_by = identity_of(visitor.principal)
        async with runtime.input_delivery_guard():
            session = runtime.hijack.session
            if session is not None and session.acquired_by is not None and session.acquired_by != acquired_by:
                return json_response({"error": "owner_mismatch"}, status=409)
            has_ended = await runtime.end_expired_lease()
            result = runtime.hijack.heartbeat(hijack_id, lease_s)
            if result.ok:
                runtime.persist_lease(result.session)
                runtime.carry_over(visitor)
        if result.ok or has_ended:
            await runtime.broadcast_hijack_state()
        if not result.ok:
            return json_response({"error": result.error}, status=409)
        return json_response(
            {
                "ok": True,
                "worker_id": runtime.worker_id,
                "hijack_id": hijack_id,
                "lease_expires_at": _mono_to_wall(result.session.lease_expires_at),
            }
        )

    if "/hijack/" in path and path.endswith("/release") and method == "POST":
        if await runtime.browser_role_for_request(request) != "admin":
            return json_response({"error": "admin role required"}, status=403)
        hijack_id = _extract_hijack_id(path)
        if not hijack_id:
            return json_response({"error": "not_found", "path": path}, status=404)
        async with runtime.input_delivery_guard():
            session = runtime.hijack.session
            if session is not None and not await _may_release(runtime, request, session):
                return json_response({"error": "not_lease_owner"}, status=403)
            result = runtime.hijack.release(hijack_id)
            if not result.ok:
                return json_response({"error": result.error}, status=409)
            runtime.clear_lease()
            await runtime.push_worker_control("resume", owner="release", lease_s=0)
        await runtime.broadcast_hijack_state()
        return json_response({"ok": True, "worker_id": runtime.worker_id, "hijack_id": hijack_id})

    if "/hijack/" in path and path.endswith("/step") and method == "POST":
        if await runtime.browser_role_for_request(request) != "admin":
            return json_response({"error": "admin role required"}, status=403)
        hijack_id = _extract_hijack_id(path)
        if not hijack_id:
            return json_response({"error": "not_found", "path": path}, status=404)
        visitor = await runtime.visitor_of(request)
        async with runtime.input_delivery_guard():
            if not runtime.hijack.can_send_input(hijack_id):
                return json_response({"error": "not_hijack_owner"}, status=403)
            session = runtime.hijack.session
            owner = session.owner if session is not None else "unknown"
            lease_expires_at = session.lease_expires_at if session is not None else None
            ok = await runtime.push_worker_control("step", owner=owner, lease_s=0)
            if not ok:
                return json_response({"error": "no_worker"}, status=409)
            runtime.carry_over(visitor)
        return json_response(
            {
                "ok": True,
                "worker_id": runtime.worker_id,
                "hijack_id": hijack_id,
                "lease_expires_at": _mono_to_wall(lease_expires_at),
            }
        )

    if "/hijack/" in path and path.endswith("/send") and method == "POST":
        return await _handle_hijack_send(runtime, request, path)

    if "/hijack/" in path and path.endswith("/snapshot") and method == "GET":
        if await runtime.browser_role_for_request(request) != "admin":
            return json_response({"error": "admin role required"}, status=403)
        hijack_id = _extract_hijack_id(path)
        if not hijack_id:
            return json_response({"error": "not_found", "path": path}, status=404)
        session = runtime.hijack.session
        if session is None or session.hijack_id != hijack_id:
            return json_response({"error": "invalid or expired hijack session"}, status=404)
        # Prefer in-memory snapshot (most recent); fall back to store for DOs
        # that resumed after hibernation and have not yet received a new snapshot.
        snapshot: dict[str, object] | None = runtime.last_snapshot
        if snapshot is None:
            row = runtime.store.load_session(runtime.worker_id)
            snapshot = row.get("last_snapshot") if row else None
        return json_response(
            build_hijack_snapshot_response(
                worker_id=runtime.worker_id,
                hijack_id=hijack_id,
                snapshot=snapshot,
                lease_expires_at=_mono_to_wall(session.lease_expires_at),
            )
        )

    if "/hijack/" in path and path.endswith("/events") and method == "GET":
        if await runtime.browser_role_for_request(request) != "admin":
            return json_response({"error": "admin role required"}, status=403)
        hijack_id = _extract_hijack_id(path)
        if not hijack_id:
            return json_response({"error": "not_found", "path": path}, status=404)
        session = runtime.hijack.session
        if session is None or session.hijack_id != hijack_id:
            return json_response({"error": "invalid or expired hijack session"}, status=404)
        qs = parse_qs(urlparse(url).query)
        after_seq = int_or(0, qs.get("after_seq", ["0"])[0])
        limit = int_or(100, qs.get("limit", ["100"])[0], min_val=1, max_val=500)
        rows = runtime.store.list_events_since(runtime.worker_id, after_seq, limit)
        latest_seq = runtime.store.current_event_seq(runtime.worker_id)
        min_event_seq = runtime.store.min_event_seq(runtime.worker_id)
        return json_response(
            build_hijack_events_response(
                worker_id=runtime.worker_id,
                hijack_id=hijack_id,
                after_seq=after_seq,
                latest_seq=latest_seq,
                min_event_seq=min_event_seq,
                events=rows,
                limit=limit,
                lease_expires_at=_mono_to_wall(session.lease_expires_at),
            )
        )

    if path.endswith("/input_mode") and method == "POST":
        return await set_input_mode(runtime, request)

    if path.endswith("/disconnect_worker") and method == "POST":
        # Not for the holder of a control link: that is for the terminal.
        if not await runtime.may_manage_session(request):
            return json_response({"error": "owner or admin role required"}, status=403)
        async with runtime.input_delivery_guard():
            worker_ws = runtime.worker_ws
            runtime.worker_ws = None
        if worker_ws is None:
            return json_response({"error": "No worker connected."}, status=404)
        with contextlib.suppress(Exception):
            worker_ws.close(1001, "disconnected by operator")
        return json_response({"ok": True, "worker_id": runtime.worker_id})

    return None


async def _handle_hijack_send(
    runtime: RuntimeProtocol,
    request: object,
    path: str,
) -> object:
    """Handle POST /hijack/{id}/send — validate, wait for the prompt if one is named, send input."""
    if await runtime.browser_role_for_request(request) != "admin":
        return json_response({"error": "admin role required"}, status=403)
    hijack_id = _extract_hijack_id(path)
    if not hijack_id:
        return json_response({"error": "not_found", "path": path}, status=404)
    payload = await runtime.request_json(request)
    data = str(payload.get("keys") or "")
    if not data:
        return json_response({"error": "keys must be non-empty"}, status=400)
    if len(data) > _MAX_INPUT_CHARS:
        return json_response({"error": "keys too long", "max": _MAX_INPUT_CHARS}, status=400)
    # Validate every guard before worker delivery: a malformed regex must have
    # exactly zero downstream effects.
    expect_prompt_id = str(payload.get("expect_prompt_id") or "") or None
    expect_regex_raw = str(payload.get("expect_regex") or "") or None
    expect_regex_obj: re.Pattern[str] | None = None
    if expect_regex_raw:
        try:
            expect_regex_obj = compile_expect_regex(
                expect_regex_raw, flags=re.IGNORECASE | re.MULTILINE, max_length=_MAX_REGEX_LEN
            )
        except PromptRegexError as exc:
            error_payload: dict[str, object] = {"error": str(exc)}
            if exc.kind == "too_long":
                error_payload["max"] = int(exc.max_length or _MAX_REGEX_LEN)
            return json_response(error_payload, status=400)
    screen = runtime.last_snapshot
    visitor = await runtime.visitor_of(request)
    if expect_prompt_id or expect_regex_obj:
        if not runtime.hijack.can_send_input(hijack_id):
            return json_response({"error": "not_hijack_owner"}, status=403)
        # Before anything is typed, which cannot be taken back.
        matched, screen = await _wait_for_prompt(
            runtime,
            expect_prompt_id=expect_prompt_id,
            expect_regex=expect_regex_obj,
            timeout_ms=int_or(5_000, payload.get("timeout_ms"), min_val=100, max_val=_MAX_TIMEOUT_MS),
            poll_interval_ms=int_or(200, payload.get("poll_interval_ms"), min_val=50, max_val=5_000),
        )
        if not matched:
            return json_response(
                {"error": "prompt_guard_not_satisfied", "current_prompt_id": _extract_prompt_id(screen)}, status=409
            )
    async with runtime.input_delivery_guard():
        if not runtime.hijack.can_send_input(hijack_id):
            return json_response({"error": "not_hijack_owner"}, status=403)
        session = runtime.hijack.session
        lease_expires_at = session.lease_expires_at if session is not None else None
        ok = await runtime.push_worker_input(data)
        if not ok:
            return json_response({"error": "no_worker"}, status=409)
        runtime.carry_over(visitor)
    return json_response(
        {
            "ok": True,
            "worker_id": runtime.worker_id,
            "hijack_id": hijack_id,
            "sent": data,
            "matched_prompt_id": _extract_prompt_id(screen),
            "lease_expires_at": _mono_to_wall(lease_expires_at),
        }
    )
