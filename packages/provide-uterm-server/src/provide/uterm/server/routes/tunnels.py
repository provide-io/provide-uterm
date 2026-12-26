#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Mutation-enforced at killed==100 ([tool.mutmut]), minus 20 documented-equivalent
# mutants in mutation_equivalents.toml (17 typing.cast type-arg mutations, which are
# runtime no-ops, plus 3 unreachable defaults). Bound suites:
#   tests/server/test_routes_mutation_killing.py               decorated-era surface
#   tests/server/test_routes_tunnels_connect_mutation_killing.py  quick_connect
#   tests/server/test_routes_tunnels_create_mutation_killing.py   create_tunnel
#   tests/server/test_routes_tunnels_tokens_mutation_killing.py   revoke + rotate
# The three tunnels suites were written after this module measured 4.98% (659
# survivors): 9bc4dd0c moved these handlers out of @router.* decorators into the
# undecorated factory below, and mutmut skips decorated functions, so every literal
# here became mutable at once behind tests that already had 100% line coverage.
# Most of what they pin is security-relevant — an audit trail with no credential
# in it, digest-only token storage, the TTL clamp, and
# the ownership rules — so keep the bar when editing.
"""Quick-connect and tunnel routes for the hosted server app.

Exposes:
  POST   /api/connect                          -- quick connect
  POST   /api/tunnels                          -- create tunnel
  DELETE /api/tunnels/{tunnel_id}/tokens        -- revoke tunnel tokens
  POST   /api/tunnels/{tunnel_id}/tokens/rotate -- rotate tunnel tokens
"""

from __future__ import annotations

import time
import uuid
from typing import TYPE_CHECKING, Annotated, Any, cast

from fastapi import APIRouter, Body, HTTPException, Request

from provide.telemetry import get_tracer
from provide.uterm.api_routes import API_ROUTES, RouteDef
from provide.uterm.server.audit import audit_event
from provide.uterm.server.config_schema import mount_prefix
from provide.uterm.server.egress import EgressBlockedError, assert_session_egress_allowed
from provide.uterm.server.models import model_dump
from provide.uterm.server.registry import SessionValidationError
from provide.uterm.server.routes._helpers import (
    SessionId,
    authz,
    principal,
    refuse_programs,
    refuse_tenant,
    registry,
    session_definition,
    set_span_attrs,
    source_ip,
    whole_number,
)
from provide.uterm.server.routes.route_defs import bind_api_routes
from provide.uterm.server.tunnel_invites import discard_tunnel_invites_for_session, issue_tunnel_invites
from provide.uterm.tunnel.token_hash import hash_token

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.server.auth import Principal
    from provide.uterm.server.authorization import AuthorizationService
    from provide.uterm.server.config_schema_session import SessionDefinition


async def _manages(az: AuthorizationService, p: Principal, session: SessionDefinition) -> bool:
    """Whether the links to the session are for *p* to replace and to take back."""
    return await az.belongs(p, session) and (await az.is_admin(p) or await az.is_owner(p, session))


def tunnel_capability_handlers() -> dict[str, Callable[..., object]]:
    """Return the FastAPI handlers for shared tunnel RouteDefs."""

    async def quick_connect(request: Request, payload: Annotated[dict[str, Any], Body(...)]) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        connector_type = str(payload.get("connector_type", "ssh")).strip()
        await refuse_programs(request, connector_type)
        if not await az.can_create_session(p) or not await az.can_use_connector(p, connector_type):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        refuse_tenant(payload)
        display_name = str(payload.get("display_name") or connector_type).strip() or connector_type
        input_mode = str(payload.get("input_mode", "open")).strip()
        tags_raw = payload.get("tags", [])
        tags = [str(t).strip() for t in tags_raw if str(t).strip()] if isinstance(tags_raw, list) else []
        session_id = f"connect-{uuid.uuid4().hex[:12]}"
        # Exclude session-level fields so they are not passed into connector_config,
        # which would cause connectors to reject them as unknown keys.
        _top_level = {
            "connector_type",
            "display_name",
            "input_mode",
            "tags",
            "auto_start",
            "visibility",
            "owner",
            "recording_enabled",
            "ephemeral",
        }
        connector_config = {k: v for k, v in payload.items() if k not in _top_level}
        session_payload: dict[str, Any] = {
            "session_id": session_id,
            "display_name": display_name,
            "connector_type": connector_type,
            "connector_config": connector_config,
            "input_mode": input_mode,
            "tags": tags,
            "auto_start": True,
            "ephemeral": True,
            "visibility": "private",
            "owner": p.subject_id,
            "tenant_id": p.tenant_id,
        }
        if payload.get("recording_enabled"):
            session_payload["recording_enabled"] = True
        # Egress guard: block cloud-metadata IPs always; optionally block private
        # targets (multi-tenant posture).  Host derivation is single-sourced in
        # assert_session_egress_allowed (also enforced at the registry
        # chokepoint, so this is defense-in-depth that yields a synchronous 422).
        # The internal tunnel path (create_tunnel) uses connector_type="websocket"
        # with no url in the payload, so it is naturally skipped (no host derived).
        _cfg = request.app.state.uterm_config
        _block_private: bool = _cfg.security.block_private_connector_targets
        try:
            await assert_session_egress_allowed(connector_type, connector_config, block_private=_block_private)
        except EgressBlockedError as exc:
            raise HTTPException(status_code=422, detail=str(exc)) from exc
        with get_tracer(__name__).start_as_current_span("uterm.session.quick_connect") as span:
            set_span_attrs(
                span,
                session_id=session_id,
                operation="session.quick_connect",
                principal=p.subject_id,
                http_method="POST",
                http_path="/api/connect",
            )
            try:
                session = await registry(request).create_session(session_payload)
            except SessionValidationError as exc:
                raise HTTPException(status_code=422, detail=str(exc)) from exc
            except ValueError as exc:
                raise HTTPException(status_code=409, detail=str(exc)) from exc
        audit_event(
            "session.create",
            principal=p.subject_id,
            tenant_id=p.tenant_id,
            session_id=session_id,
            session_tenant_id=p.tenant_id,
            source_ip=source_ip(request),
            # Connector_type only — never include the raw payload here, even
            # masked.  Audit downstreams may persist this verbatim.
            detail={"connector_type": connector_type, "ephemeral": True},
        )
        cfg = request.app.state.uterm_config
        url = f"{mount_prefix(cfg.ui.app_path)}/session/{session_id}"
        return {"session_id": session_id, "url": url, **model_dump(session)}

    async def create_tunnel(request: Request, payload: Annotated[dict[str, Any], Body(...)]) -> dict[str, Any]:
        """Create a tunnel session for ``uterm share``.

        Returns tunnel_id, ws_endpoint, share_url, control_url, and expires_at.
        Accepts optional ``ttl_s`` in payload to override server default.
        """
        import secrets

        p = principal(request)
        az = authz(request)
        if not await az.can_create_session(p):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        refuse_tenant(payload)
        cfg = request.app.state.uterm_config
        tunnel_cfg = cfg.tunnel

        tunnel_type = str(payload.get("tunnel_type", "terminal")).strip()
        display_name = str(payload.get("display_name") or "tunnel").strip()
        tunnel_id = f"tunnel-{uuid.uuid4().hex[:12]}"
        worker_token = secrets.token_urlsafe(32)
        share_token = secrets.token_urlsafe(32)
        control_token = secrets.token_urlsafe(32)

        # TTL: per-tunnel override clamped to [60, server default * 24]
        requested_ttl = whole_number(payload, "ttl_s")
        if requested_ttl is None:
            requested_ttl = tunnel_cfg.token_ttl_s
        max_ttl = tunnel_cfg.token_ttl_s * 24
        ttl_s = max(60, min(requested_ttl, max_ttl))
        now = time.time()
        expires_at = now + ttl_s

        src_ip = source_ip(request)

        reg = registry(request)
        base = cfg.server.public_base_url or str(request.base_url).rstrip("/")
        ws_base = base.replace("http://", "ws://").replace("https://", "wss://")
        tunnel_tokens = cast("dict[str, dict[str, object]]", request.app.state.uterm_tunnel_tokens)
        tunnel_invites = cast("dict[str, dict[str, object]]", request.app.state.uterm_tunnel_invites)

        with get_tracer(__name__).start_as_current_span("uterm.tunnel.create") as span:
            set_span_attrs(
                span,
                session_id=tunnel_id,
                operation="tunnel.create",
                principal=p.subject_id,
                http_method="POST",
                http_path="/api/tunnels",
            )
            try:
                await reg.create_session(
                    {
                        "session_id": tunnel_id,
                        "display_name": display_name,
                        "connector_type": "websocket",
                        "connector_config": {"tunnel_type": tunnel_type},
                        "input_mode": "open",
                        "auto_start": False,
                        "ephemeral": True,
                        # Tunnels rely on one-time invite URLs that bootstrap an
                        # HttpOnly tunnel cookie. The session itself is private
                        # and owned by the creator so other authenticated
                        # principals cannot list/read/mutate it without that
                        # cookie.
                        "owner": p.subject_id,
                        "tenant_id": p.tenant_id,
                        "visibility": "private",
                        "recording_enabled": True,
                    },
                    validate_connector_target=False,
                )
            except SessionValidationError as exc:
                raise HTTPException(status_code=422, detail=str(exc)) from exc
            except ValueError as exc:
                raise HTTPException(status_code=409, detail=str(exc)) from exc

        # Mirrored in cloudflare/api/_tunnel_api.py -- keep both in sync.
        # The hub holds BLAKE2b digests, not the raw tokens — a memory
        # disclosure on the server can no longer leak the bearer values.
        # The plain tokens leave this scope only via the JSON response
        # below and never again return to the hub's in-process state.
        share_page = "inspect" if tunnel_type == "http" else "session"
        tunnel_tokens[tunnel_id] = {
            "worker_token_hash": hash_token(worker_token),
            "share_token_hash": hash_token(share_token),
            "control_token_hash": hash_token(control_token),
            "created_at": now,
            "expires_at": expires_at,
            "issued_ip": src_ip if tunnel_cfg.ip_binding else None,
            "tunnel_type": tunnel_type,
            "share_page": share_page,
        }
        share_invite, control_invite = issue_tunnel_invites(
            tunnel_invites,
            session_id=tunnel_id,
            share_token=share_token,
            control_token=control_token,
            tunnel_expires_at=expires_at,
            issued_ip=src_ip if tunnel_cfg.ip_binding else None,
            now=now,
        )

        from provide.telemetry import get_logger

        get_logger(__name__).info(
            "tunnel_token_created session_id=%s ttl_s=%d source_ip=%s",
            tunnel_id,
            ttl_s,
            src_ip,
        )
        audit_event(
            "tunnel.create",
            principal=p.subject_id,
            tenant_id=p.tenant_id,
            session_id=tunnel_id,
            session_tenant_id=p.tenant_id,
            source_ip=src_ip,
            detail={"tunnel_type": tunnel_type, "ttl_s": ttl_s},
        )
        return {
            "tunnel_id": tunnel_id,
            "display_name": display_name,
            "tunnel_type": tunnel_type,
            "ws_endpoint": f"{ws_base}/tunnel/{tunnel_id}",
            "worker_token": worker_token,
            "share_url": f"{base}/s/{tunnel_id}?invite={share_invite}",
            "control_url": f"{base}/s/{tunnel_id}?invite={control_invite}",
            "expires_at": expires_at,
        }

    async def revoke_tunnel_tokens(request: Request, tunnel_id: SessionId) -> dict[str, Any]:
        """Revoke all tokens for a tunnel session. Owner or admin only.

        Idempotent: if the tunnel session no longer exists, return 200 (the
        tokens are effectively already revoked).  If the session exists but
        the caller is not the owner/admin, return 403.  One of another tenant
        is answered as one that is gone, and keeps its tokens.
        """
        p = principal(request)
        az = authz(request)
        session = await registry(request).get_definition(tunnel_id)
        if session is not None and not await az.can_know_of(p, session):
            return {"ok": True, "session_id": tunnel_id}
        if session is not None and not await _manages(az, p, session):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        tunnel_tokens = cast("dict[str, dict[str, object]]", request.app.state.uterm_tunnel_tokens)
        removed = tunnel_tokens.pop(tunnel_id, None)
        request.app.state.uterm_visits.session_changed(tunnel_id)
        tunnel_invites = cast("dict[str, dict[str, object]]", request.app.state.uterm_tunnel_invites)
        discard_tunnel_invites_for_session(tunnel_invites, tunnel_id)
        from provide.telemetry import get_logger

        get_logger(__name__).info("tunnel_token_revoked session_id=%s found=%s", tunnel_id, removed is not None)
        audit_event(
            "tunnel.tokens.revoke",
            principal=p.subject_id,
            tenant_id=p.tenant_id,
            session_id=tunnel_id,
            session_tenant_id=None if session is None else session.tenant_id,
            source_ip=source_ip(request),
        )
        return {"ok": True, "session_id": tunnel_id}

    async def rotate_tunnel_tokens(request: Request, tunnel_id: SessionId) -> dict[str, Any]:
        """Rotate all tokens for a tunnel session. Owner or admin only."""
        import secrets

        p = principal(request)
        az = authz(request)
        session = await session_definition(request, tunnel_id)
        if not await _manages(az, p, session):
            raise HTTPException(status_code=403, detail="insufficient privileges")

        tunnel_tokens = cast("dict[str, dict[str, object]]", request.app.state.uterm_tunnel_tokens)
        tunnel_invites = cast("dict[str, dict[str, object]]", request.app.state.uterm_tunnel_invites)
        old = tunnel_tokens.get(tunnel_id)
        if old is None:
            raise HTTPException(status_code=404, detail=f"no tunnel tokens for {tunnel_id}")

        cfg = request.app.state.uterm_config
        ttl_s = cfg.tunnel.token_ttl_s
        now = time.time()
        worker_token = secrets.token_urlsafe(32)
        share_token = secrets.token_urlsafe(32)
        control_token = secrets.token_urlsafe(32)
        src_ip = source_ip(request)

        tunnel_type_r = str(old.get("tunnel_type", "terminal"))
        share_page_r = "inspect" if tunnel_type_r == "http" else "session"
        tunnel_tokens[tunnel_id] = {
            "worker_token_hash": hash_token(worker_token),
            "share_token_hash": hash_token(share_token),
            "control_token_hash": hash_token(control_token),
            "created_at": now,
            "expires_at": now + ttl_s,
            "issued_ip": src_ip if cfg.tunnel.ip_binding else None,
            "tunnel_type": tunnel_type_r,
            "share_page": share_page_r,
        }
        request.app.state.uterm_visits.session_changed(tunnel_id)
        discard_tunnel_invites_for_session(tunnel_invites, tunnel_id)
        share_invite, control_invite = issue_tunnel_invites(
            tunnel_invites,
            session_id=tunnel_id,
            share_token=share_token,
            control_token=control_token,
            tunnel_expires_at=now + ttl_s,
            issued_ip=src_ip if cfg.tunnel.ip_binding else None,
            now=now,
        )

        base = cfg.server.public_base_url or str(request.base_url).rstrip("/")
        ws_base = base.replace("http://", "ws://").replace("https://", "wss://")
        from provide.telemetry import get_logger

        get_logger(__name__).info("tunnel_token_rotated session_id=%s source_ip=%s", tunnel_id, src_ip)
        audit_event(
            "tunnel.tokens.rotate",
            principal=p.subject_id,
            tenant_id=p.tenant_id,
            session_id=tunnel_id,
            session_tenant_id=session.tenant_id,
            source_ip=src_ip,
        )

        return {
            "tunnel_id": tunnel_id,
            "ws_endpoint": f"{ws_base}/tunnel/{tunnel_id}",
            "worker_token": worker_token,
            "share_url": f"{base}/s/{tunnel_id}?invite={share_invite}",
            "control_url": f"{base}/s/{tunnel_id}?invite={control_invite}",
            "expires_at": now + ttl_s,
        }

    return {
        "tunnels.connect": quick_connect,
        "tunnels.create": create_tunnel,
        "tunnels.revoke_token": revoke_tunnel_tokens,
        "tunnels.rotate_token": rotate_tunnel_tokens,
    }


async def _unregistered_capability_handler() -> None:
    """Satisfy the adapter's complete-inventory validation for unbound routes."""
    raise RuntimeError("unregistered shared API capability invoked")


def register_tunnel_routes(router: APIRouter) -> None:
    """Bind the shared tunnel HTTP family exactly once through RouteDefs."""
    tunnel_handlers = tunnel_capability_handlers()
    handlers: dict[str, Callable[..., object]] = {
        route.capability: _unregistered_capability_handler for route in API_ROUTES
    }
    handlers.update(tunnel_handlers)
    selected: tuple[RouteDef, ...] = tuple(route for route in API_ROUTES if route.capability in tunnel_handlers)
    tunnel_router = APIRouter()
    bind_api_routes(tunnel_router, handlers, selected)
    router.routes.extend(tunnel_router.routes)
