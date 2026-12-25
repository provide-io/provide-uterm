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
from provide.uterm.server.audit import audit_event
from provide.uterm.server.bridge.fanout._controller import FanOutGroupRejectedError
from provide.uterm.server.bridge.fanout._models import FanOutGroup
from provide.uterm.server.bridge.rest_helpers import PromptRegexError

if TYPE_CHECKING:
    from provide.uterm.server.bridge.fanout._controller import FanOutController
    from provide.uterm.server.bridge.hub import TermHub

logger = get_logger(__name__)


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


async def _json_object(request: Request) -> dict[str, Any]:
    """The request body, which must be a JSON object; anything else is a 422."""
    try:
        body = await request.json()
    except ValueError:
        body = None
    if not isinstance(body, dict):
        raise HTTPException(status_code=422, detail="request body must be a JSON object")
    return body


def _get_controller(hub: TermHub) -> FanOutController:
    """Retrieve the FanOutController from the hub, raising 501 if absent."""
    ctrl: FanOutController | None = getattr(hub, "fan_out_controller", None)
    if ctrl is None:
        from fastapi import HTTPException

        raise HTTPException(status_code=501, detail="fan-out feature is not enabled")
    return ctrl


def register_fanout_routes(hub: TermHub, router: APIRouter) -> None:
    """Attach fan-out REST routes to *router*."""

    @router.post("/api/fanout/groups")
    async def create_group(request: Request) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        body = await _json_object(request)
        worker_ids = body.get("worker_ids", [])
        if not isinstance(worker_ids, list) or not all(isinstance(worker_id, str) for worker_id in worker_ids):
            raise HTTPException(status_code=422, detail="worker_ids must be a list of strings")
        name = body.get("name", "")
        mode = body.get("mode", "parallel")
        stop_on_first_error = body.get("stop_on_first_error", False)
        error_pattern = body.get("error_pattern")
        quiesce_ms = body.get("quiesce_ms", 500)
        max_response_ms = body.get("max_response_ms", 10_000)
        divergence_threshold = body.get("divergence_threshold", 0.8)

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
            if definition is None:
                if not ctrl.allow_unknown_members:
                    return JSONResponse({"error": f"unknown fan-out session: {worker_id}"}, status_code=400)
                continue
            if not await authz.can_read_session(principal, definition):
                return JSONResponse(
                    {"error": f"forbidden: no read access to session {worker_id}"},
                    status_code=403,
                )

        group = FanOutGroup(
            group_id=uuid.uuid4().hex,
            name=name,
            worker_ids=list(worker_ids),
            created_by=principal.subject_id,
            created_at=time.time(),
            mode=mode,
            stop_on_first_error=stop_on_first_error,
            error_pattern=error_pattern,
            quiesce_ms=quiesce_ms,
            max_response_ms=max_response_ms,
            divergence_threshold=divergence_threshold,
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
        audit_event("fanout.create_group", principal=principal.subject_id, detail={"group_id": group_id, "name": name})
        logger.info("fanout_group_created group_id=%s principal=%s", group_id, principal.subject_id)
        return {"group_id": group_id, "name": name, "session_count": len(worker_ids)}

    @router.get("/api/fanout/groups")
    async def list_groups(request: Request) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        groups = await ctrl.list_groups(principal.subject_id)
        return [
            {"group_id": g.group_id, "name": g.name, "session_count": len(g.worker_ids), "mode": g.mode} for g in groups
        ]

    @router.delete("/api/fanout/groups/{group_id}")
    async def delete_group(request: Request, group_id: str) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        existing = await ctrl.get_group(group_id, principal=principal.subject_id)
        if existing is None:
            return JSONResponse({"error": "group not found"}, status_code=404)
        if existing.created_by != principal.subject_id:
            return JSONResponse({"error": "only the group creator can delete it"}, status_code=403)
        await ctrl.delete_group(group_id, principal=principal.subject_id)
        audit_event("fanout.delete_group", principal=principal.subject_id, detail={"group_id": group_id})
        logger.info("fanout_group_deleted group_id=%s principal=%s", group_id, principal.subject_id)
        return JSONResponse(status_code=204, content=None)

    @router.post("/api/fanout/groups/{group_id}/send")
    async def send_to_group(request: Request, group_id: str) -> Any:
        principal = await _require_global_admin(request)
        ctrl = _get_controller(hub)
        existing = await ctrl.get_group(group_id, principal=principal.subject_id)
        if existing is None:
            return JSONResponse({"error": "group not found"}, status_code=404)
        body = await _json_object(request)
        data = body.get("data", "")
        if not isinstance(data, str):
            raise HTTPException(status_code=422, detail="data must be a string")
        quiesce_ms = body.get("quiesce_ms")
        max_response_ms = body.get("max_response_ms")
        result = await ctrl.send(
            group_id,
            data,
            principal=principal,
            quiesce_ms=quiesce_ms,
            max_response_ms=max_response_ms,
        )
        audit_event(
            "fanout.send",
            principal=principal.subject_id,
            detail={"group_id": group_id, "send_id": result.send_id, "command": data[:120]},
        )
        logger.info("fanout_send group_id=%s send_id=%s principal=%s", group_id, result.send_id, principal.subject_id)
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
        existing = await ctrl.get_group(group_id, principal=principal.subject_id)
        if existing is None:
            return JSONResponse({"error": "group not found"}, status_code=404)
        if existing.created_by != principal.subject_id:
            return JSONResponse({"error": "only the group creator can grant access"}, status_code=403)
        body = await _json_object(request)
        grantee = body.get("grantee", "")
        await ctrl.grant_access(group_id, grantee, principal=principal.subject_id)
        audit_event(
            "fanout.grant_access",
            principal=principal.subject_id,
            detail={"group_id": group_id, "grantee": grantee},
        )
        logger.info("fanout_grant group_id=%s grantee=%s principal=%s", group_id, grantee, principal.subject_id)
        return JSONResponse(status_code=204, content=None)
