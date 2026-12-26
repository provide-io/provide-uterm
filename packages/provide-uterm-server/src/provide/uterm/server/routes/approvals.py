#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Mutation-enforced at killed==100 ([tool.mutmut]); bound suite: tests/server/test_routes_mutation_killing.py (router-endpoint extraction, mocked Request).
from __future__ import annotations

import time
from typing import TYPE_CHECKING, Any, cast

from fastapi import APIRouter, HTTPException, Request

from provide.uterm.identity import identity_in, identity_of
from provide.uterm.server.bridge.hub.approval_announcements import is_for_admin
from provide.uterm.server.bridge.hub.approvals import ApprovalStatus
from provide.uterm.server.bridge.hub.ext import PolicyDecision

if TYPE_CHECKING:
    from provide.uterm.server.authorization import AuthorizationService
    from provide.uterm.server.bridge.hub.approvals import ApprovalRequest


def _submitted(principal: Any, request: ApprovalRequest) -> bool:
    return identity_of(principal) == identity_in(request.submitter_tenant_id, request.submitter_id)


def create_approvals_router() -> APIRouter:
    router = APIRouter(prefix="/api/approvals", tags=["approvals"])

    @router.get("")
    async def list_approvals(request: Request) -> list[dict[str, Any]]:
        admin = await _require_admin(request)
        hub = request.app.state.uterm_hub
        return [
            {
                "id": req.id,
                "worker_id": req.worker_id,
                "group_id": req.group_id,
                "is_fanout": req.is_fanout,
                "submitter_id": req.submitter_id,
                "submitter_tenant_id": req.submitter_tenant_id,
                "command": req.command,
                "status": req.status.value,
                "created_at": req.created_at,
                "expires_at": req.expires_at,
            }
            for req in hub.approval_store.pending()
            if await is_for_admin(request.app.state, admin, req)
        ]

    async def _require_admin(request: Request) -> Any:
        principal = getattr(request.state, "uterm_principal", None)
        if not principal:
            raise HTTPException(status_code=401, detail="Authentication required")

        authz = cast("AuthorizationService", request.app.state.uterm_authz)
        if not await authz.is_admin(principal):
            raise HTTPException(status_code=403, detail="Admin role required")
        return principal

    @router.post("/{request_id}/approve")
    async def approve_command(request_id: str, request: Request) -> dict[str, str]:
        approver = await _require_admin(request)
        hub = request.app.state.uterm_hub
        approval_req = hub.approval_store.get(request_id)
        if not approval_req or not await is_for_admin(request.app.state, approver, approval_req):
            raise HTTPException(status_code=404, detail="Approval request not found")
        # require_different_user: the approval gate is a two-person control, so the
        # admin deciding a command, either way, must not be the person that
        # submitted it. Their namesake in another tenant is somebody else.
        if _submitted(approver, approval_req):
            raise HTTPException(status_code=403, detail="Cannot approve your own command")

        claimed = hub.approval_store.claim_request(
            request_id, ApprovalStatus.RESOLVING, expected_revision=approval_req.revision
        )
        if claimed is None:
            if approval_req.expires_at <= time.time():
                await hub.approval_store.notify_expired()
            raise HTTPException(status_code=400, detail="Approval request is not pending")
        try:
            delivered, reason = await hub.resolve_approval(
                claimed.worker_id,
                request_id,
                PolicyDecision(action="allow"),
                claimed.command,
                approval_request=claimed,
            )
        except BaseException:
            hub.approval_store.finalize(request_id, ApprovalStatus.REFUSED, expected_revision=claimed.revision)
            raise
        final_status = ApprovalStatus.APPROVED if delivered else ApprovalStatus.REFUSED
        hub.approval_store.finalize(request_id, final_status, expected_revision=claimed.revision)
        if not delivered:
            raise HTTPException(status_code=409, detail=f"Approval delivery refused: {reason or 'delivery_failed'}")
        response = {"status": "approved"}
        if reason is not None:
            response["detail"] = reason
        return response

    @router.post("/{request_id}/reject")
    async def reject_command(request_id: str, request: Request, reason: str | None = None) -> dict[str, str]:
        decider = await _require_admin(request)
        hub = request.app.state.uterm_hub
        approval_req = hub.approval_store.get(request_id)
        if not approval_req or not await is_for_admin(request.app.state, decider, approval_req):
            raise HTTPException(status_code=404, detail="Approval request not found")
        if _submitted(decider, approval_req):
            raise HTTPException(status_code=403, detail="Cannot reject your own command")

        claimed = hub.approval_store.claim_request(
            request_id, ApprovalStatus.REJECTED, expected_revision=approval_req.revision
        )
        if claimed is None:
            if approval_req.expires_at <= time.time():
                await hub.approval_store.notify_expired()
            raise HTTPException(status_code=400, detail="Approval request is not pending")
        await hub.resolve_approval(
            claimed.worker_id,
            request_id,
            PolicyDecision(action="deny", reason=reason),
            claimed.command,
            approval_request=claimed,
        )
        return {"status": "rejected"}

    return router
