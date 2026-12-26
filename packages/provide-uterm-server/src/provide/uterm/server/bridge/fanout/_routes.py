#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""REST routes for the fan-out feature.

Registers:
- ``POST   /api/fanout/groups``                — create a fan-out group
- ``GET    /api/fanout/groups``                — list groups for the caller
- ``DELETE /api/fanout/groups/{group_id}``     — delete a group
- ``POST   /api/fanout/groups/{group_id}/send``   — broadcast input to a group
- ``POST   /api/fanout/groups/{group_id}/grants`` — grant access to another principal
"""

from __future__ import annotations

import time
import uuid
from dataclasses import asdict
from typing import TYPE_CHECKING, Any

try:
    from fastapi import APIRouter, HTTPException, Request
    from fastapi.responses import JSONResponse
except ImportError as _e:  # pragma: no cover
    raise ImportError("fastapi is required for fanout routes: pip install 'provide-uterm[websocket]'") from _e

from provide.telemetry import get_logger
from provide.uterm.identity import identity_in
from provide.uterm.server.audit import audit_event
from provide.uterm.server.bridge.fanout._controller import FanOutGroupRejectedError
from provide.uterm.server.bridge.fanout._models import FanOutGroup, FanOutResult
from provide.uterm.server.bridge.hub.ext import without_secrets
from provide.uterm.server.bridge.rest_helpers import PromptRegexError
from provide.uterm.server.config_schema_session import MAX_SESSION_ID_BYTES, is_session_id_text
from provide.uterm.server.json_bodies import json_object
from provide.uterm.server.routes._helpers import finite_number, whole_number

if TYPE_CHECKING:
    from provide.uterm.server.bridge.fanout._controller import FanOutController
    from provide.uterm.server.bridge.hub import TermHub
    from provide.uterm.server.bridge.identity import Principal

logger = get_logger(__name__)

#: The longest a send may wait for a member, in milliseconds.
_LONGEST_WAIT_MS = 600_000
#: The longest group name, and the longest subject a group is shared with, in characters.
_LONGEST_NAME = 200
_LONGEST_GRANTEE = 1024


async def _require_global_admin(request: Request) -> Any:
    """Reject before parsing or looking up any fan-out resource."""
    principal = getattr(request.state, "uterm_principal", None)
    if principal is None or principal.subject_id == "anonymous":
        raise HTTPException(status_code=401, detail="authentication required")
    authz = getattr(request.app.state, "uterm_authz", None)
    try:
        is_admin = authz is not None and await authz.is_admin(principal)
    except Exception:
        is_admin = False
    if not is_admin:
        raise HTTPException(status_code=403, detail="global admin role required")
    return principal


def _missing(key: str) -> HTTPException:
    return HTTPException(status_code=422, detail=f"{key} is required")


def _text(body: dict[str, Any], key: str) -> str:
    """The text field *key*; without one, or with anything else in it, it is a 422."""
    if key not in body:
        raise _missing(key)
    value = body[key]
    if not isinstance(value, str):
        raise HTTPException(status_code=422, detail=f"{key} must be a string")
    return value


def _name(body: dict[str, Any], key: str, longest: int) -> str:
    """The text field *key*, which names somebody or something: neither empty nor too long."""
    value = _text(body, key)
    if not value:
        raise _missing(key)
    if len(value) > longest:
        raise HTTPException(status_code=422, detail=f"{key} must be a string of at most {longest} characters")
    return value


def _milliseconds(body: dict[str, Any], key: str) -> int | None:
    """The optional duration *key*, at most the longest a send may wait."""
    value = whole_number(body, key)
    if value is not None and value.bit_length() > 63:
        raise HTTPException(status_code=422, detail=f"{key} must be a whole number")
    if value is not None and not 0 <= value <= _LONGEST_WAIT_MS:
        raise HTTPException(status_code=422, detail=f"{key} must be a whole number from 0 to {_LONGEST_WAIT_MS}")
    return value


def _fraction(body: dict[str, Any], key: str) -> float | None:
    """The optional number *key*, from 0 to 1."""
    value = finite_number(body, key)
    if value is not None and not 0 <= value <= 1:
        raise HTTPException(status_code=422, detail=f"{key} must be a number from 0 to 1")
    return value


def _is_session_id(value: str) -> bool:
    return is_session_id_text(value) and len(value.encode()) <= MAX_SESSION_ID_BYTES


def _identity(principal: Principal) -> str:
    return identity_in(principal.tenant_id, principal.subject_id)


def _get_controller(hub: TermHub) -> FanOutController:
    """Retrieve the FanOutController from the hub, raising 501 if absent."""
    ctrl: FanOutController | None = getattr(hub, "fan_out_controller", None)
    if ctrl is None:
        from fastapi import HTTPException

        raise HTTPException(status_code=501, detail="fan-out feature is not enabled")
    return ctrl


def record_send(group_id: str, data: str, result: FanOutResult, *, principal: Principal) -> None:
    """Put into the audit log what was sent to a group, over whichever way it came."""
    command = without_secrets(data)[:120]
    audit_event(
        "fanout.send",
        principal=principal.subject_id,
        tenant_id=principal.tenant_id,
        detail={"group_id": group_id, "send_id": result.send_id, "command": command},
    )
    logger.info("fanout_send group_id=%s send_id=%s principal=%s", group_id, result.send_id, principal.subject_id)


def register_fanout_routes(hub: TermHub, router: APIRouter) -> None:
    """Attach fan-out REST routes to *router*."""

    @router.post("/api/fanout/groups")
    async def create_group(request: Request) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        body = await json_object(request)
        worker_ids = body.get("worker_ids", [])
        if not isinstance(worker_ids, list) or not all(isinstance(worker_id, str) for worker_id in worker_ids):
            raise HTTPException(status_code=422, detail="worker_ids must be a list of strings")
        if not all(map(_is_session_id, worker_ids)):
            raise HTTPException(status_code=422, detail="worker_ids must be a list of session ids")
        # No route adds one later.
        if not worker_ids:
            raise _missing("worker_ids")
        name = _name(body, "name", _LONGEST_NAME)
        mode = body.get("mode", "parallel")
        if mode not in ("parallel", "sequential"):
            raise HTTPException(status_code=422, detail="mode must be parallel or sequential")
        stop_on_first_error = body.get("stop_on_first_error", False)
        if not isinstance(stop_on_first_error, bool):
            raise HTTPException(status_code=422, detail="stop_on_first_error must be true or false")
        error_pattern = body.get("error_pattern")
        if error_pattern is not None and not isinstance(error_pattern, str):
            raise HTTPException(status_code=422, detail="error_pattern must be a string")
        quiesce_ms = _milliseconds(body, "quiesce_ms")
        max_response_ms = _milliseconds(body, "max_response_ms")
        divergence_threshold = _fraction(body, "divergence_threshold")

        # A controller that cannot judge access does not get to admit members
        # on the strength of the checks that remain.
        if not ctrl.authorization_ready:
            return JSONResponse({"error": "fan-out authorization is unavailable"}, status_code=403)

        # Each member is judged from ONE resolution, and read access is checked
        # against that same definition. Resolving twice — once to decide access
        # and again to decide whether the member exists — lets a session the
        # caller may not read be filed as merely unknown and admitted by the
        # dormant-member opt-in, and lets a member the controller's own
        # authorizer approves skip the registry's answer entirely.
        registry = request.app.state.uterm_registry
        authz = request.app.state.uterm_authz
        for worker_id in worker_ids:
            definition = await registry.get_definition(worker_id)
            # One of another tenant is not there, and a send refuses it (validate_members).
            if definition is None or not await authz.can_know_of(principal, definition):
                if not ctrl.allow_unknown_members:
                    return JSONResponse({"error": f"unknown fan-out session: {worker_id}"}, status_code=400)
                continue
            if not (await authz.belongs(principal, definition) and await authz.can_read_session(principal, definition)):
                return JSONResponse(
                    {"error": f"forbidden: no read access to session {worker_id}"},
                    status_code=403,
                )

        group = FanOutGroup(
            group_id=uuid.uuid4().hex,
            name=name,
            worker_ids=list(worker_ids),
            created_by=_identity(principal),
            created_at=time.time(),
            mode=mode,
            stop_on_first_error=stop_on_first_error,
            error_pattern=error_pattern,
            quiesce_ms=500 if quiesce_ms is None else quiesce_ms,
            max_response_ms=10_000 if max_response_ms is None else max_response_ms,
            divergence_threshold=0.8 if divergence_threshold is None else divergence_threshold,
        )
        # Only the two refusals written for the caller are echoed. Any other
        # ValueError (a pluggable store's, say) is a server fault: it propagates
        # to the framework's generic 500 and is logged there, not returned.
        try:
            group_id = await ctrl.create_group(group, principal=principal)
        except FanOutGroupRejectedError as exc:
            return JSONResponse({"error": exc.public_message}, status_code=400)
        except PromptRegexError as exc:
            return JSONResponse({"error": exc.message}, status_code=400)
        audit_event(
            "fanout.create_group",
            principal=principal.subject_id,
            tenant_id=principal.tenant_id,
            detail={"group_id": group_id, "name": name},
        )
        logger.info("fanout_group_created group_id=%s principal=%s", group_id, principal.subject_id)
        return {"group_id": group_id, "name": name, "session_count": len(worker_ids)}

    @router.get("/api/fanout/groups")
    async def list_groups(request: Request) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        groups = await ctrl.list_groups(_identity(principal))
        return [
            {"group_id": g.group_id, "name": g.name, "session_count": len(g.worker_ids), "mode": g.mode} for g in groups
        ]

    @router.delete("/api/fanout/groups/{group_id}")
    async def delete_group(request: Request, group_id: str) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        existing = await ctrl.get_group(group_id, principal=_identity(principal))
        if existing is None:
            return JSONResponse({"error": "group not found"}, status_code=404)
        if existing.created_by != _identity(principal):
            return JSONResponse({"error": "only the group creator can delete it"}, status_code=403)
        await ctrl.delete_group(group_id, principal=_identity(principal))
        audit_event(
            "fanout.delete_group",
            principal=principal.subject_id,
            tenant_id=principal.tenant_id,
            detail={"group_id": group_id},
        )
        logger.info("fanout_group_deleted group_id=%s principal=%s", group_id, principal.subject_id)
        return JSONResponse(status_code=204, content=None)

    @router.post("/api/fanout/groups/{group_id}/send")
    async def send_to_group(request: Request, group_id: str) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        existing = await ctrl.get_group(group_id, principal=_identity(principal))
        if existing is None:
            return JSONResponse({"error": "group not found"}, status_code=404)
        body = await json_object(request)
        data = _text(body, "data")
        quiesce_ms = _milliseconds(body, "quiesce_ms")
        max_response_ms = _milliseconds(body, "max_response_ms")
        result = await ctrl.send(
            group_id,
            data,
            principal=principal,
            quiesce_ms=quiesce_ms,
            max_response_ms=max_response_ms,
        )
        record_send(group_id, data, result, principal=principal)
        return {
            "group_id": result.group_id,
            "send_id": result.send_id,
            "command": result.command,
            "sent_at": result.sent_at,
            "results": [asdict(r) for r in result.results],
            "divergent_sessions": result.divergent_sessions,
            "failed_sessions": result.failed_sessions,
            "error": result.error,
            "approval_required": result.approval_required,
            "approval_id": result.approval_id,
        }

    @router.post("/api/fanout/groups/{group_id}/grants")
    async def grant_access(request: Request, group_id: str) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        existing = await ctrl.get_group(group_id, principal=_identity(principal))
        if existing is None:
            return JSONResponse({"error": "group not found"}, status_code=404)
        if existing.created_by != _identity(principal):
            return JSONResponse({"error": "only the group creator can grant access"}, status_code=403)
        body = await json_object(request)
        grantee = _name(body, "grantee", _LONGEST_GRANTEE)
        # Somebody of the creator's own tenant: a name says nothing about another's.
        member = identity_in(principal.tenant_id, grantee)
        await ctrl.grant_access(group_id, member, principal=_identity(principal))
        audit_event(
            "fanout.grant_access",
            principal=principal.subject_id,
            tenant_id=principal.tenant_id,
            detail={"group_id": group_id, "grantee": grantee},
        )
        logger.info("fanout_grant group_id=%s grantee=%s principal=%s", group_id, grantee, principal.subject_id)
        return JSONResponse(status_code=204, content=None)
