#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Mutation-enforced at killed==100 ([tool.mutmut]), minus 14 documented-equivalent
# mutants in mutation_equivalents.toml. Bound suites:
#   tests/server/test_routes_mutation_killing.py             decorated-era surface
#   tests/server/test_routes_capability_mutation_killing.py  shared handler skeleton
#   tests/server/test_routes_sessions_list_mutation_killing.py    list + bulk_delete
#   tests/server/test_routes_sessions_crud_mutation_killing.py    create/get/patch/delete/lifecycle
#   tests/server/test_routes_sessions_reads_mutation_killing.py   annotate/analyze/snapshot/events/recording
#   tests/server/test_routes_sessions_argforward_mutation_killing.py  argument forwarding
#
# This module measured 46.12% until 2026-08-10. 9bc4dd0c moved the handlers out
# of @router.* decorators into the undecorated factory below, and mutmut skips
# decorated functions, so ~1000 literals became mutable at once behind tests
# that already had 100% line coverage. The table-driven suite killed the shared
# skeleton (authorize -> 403 -> 404 -> forward the id); the four suites above
# cover the bodies.
#
# The last file exists because of a class of mutant no behavioural test can
# reach: an AsyncMock answers identically whatever it is handed, so
# `session_definition(request, None)` — present in twelve handlers — changes no
# outcome. Those die only to assertions on the CALL. The same file pins the
# absent-key `.get` defaults (only wrong when the key is missing) and the sort
# whitelist (only distinguishable when the field disagrees with created_at).
#
# Note `authorize_session_route_roles` below is CONJUNCTIVE — every required
# role must hold — unlike the identically-shaped disjunctive helper in
# pam_events.py. Inverting it widens every multi-role route.
"""Session CRUD, lifecycle, and data routes for the hosted server app.

Exposes:
  GET    /api/sessions                              -- list
  POST   /api/sessions                              -- create
  DELETE /api/sessions                              -- bulk delete
  GET    /api/sessions/{session_id}                  -- get
  PATCH  /api/sessions/{session_id}                  -- patch
  DELETE /api/sessions/{session_id}                  -- delete
  POST   /api/sessions/{session_id}/connect          -- connect
  POST   /api/sessions/{session_id}/disconnect       -- disconnect
  POST   /api/sessions/{session_id}/restart          -- restart
  POST   /api/sessions/{session_id}/mode             -- set input mode
  POST   /api/sessions/{session_id}/clear            -- clear
  POST   /api/sessions/{session_id}/annotate         -- annotate
  POST   /api/sessions/{session_id}/analyze          -- analyze
  GET    /api/sessions/{session_id}/snapshot          -- snapshot (?wait_ms= polls the worker)
  GET    /api/sessions/{session_id}/events            -- events
  GET    /api/sessions/{session_id}/events/watch      -- watch events
  GET    /api/sessions/{session_id}/recording         -- recording meta
  GET    /api/sessions/{session_id}/recording/entries -- recording entries
  GET    /api/sessions/{session_id}/recording/download -- recording download
"""

from __future__ import annotations

import time
from typing import TYPE_CHECKING, Annotated, Any, cast

from fastapi import APIRouter, Body, HTTPException, Query, Request
from fastapi.responses import FileResponse

from provide.telemetry import get_tracer
from provide.uterm.api_routes import API_ROUTES, RouteDef
from provide.uterm.server.audit import audit_event
from provide.uterm.server.bridge.hub.refusals import refusals_answered
from provide.uterm.server.bridge.identity import only_watches
from provide.uterm.server.models import model_dump
from provide.uterm.server.registry import SessionValidationError
from provide.uterm.server.routes._helpers import (
    SessionId,
    authz,
    bulk_delete_filter,
    finite_number,
    principal,
    refuse_programs,
    refuse_tenant,
    registry,
    session_definition,
    session_record,
    set_span_attrs,
    sid_not_found,
    source_ip,
    watch_pattern,
)
from provide.uterm.server.routes.route_defs import bind_api_routes

if TYPE_CHECKING:
    from collections.abc import Callable


def session_capability_handlers() -> dict[str, Callable[..., object]]:
    """Return the FastAPI handlers for shared session RouteDefs."""

    async def list_sessions(
        request: Request,
        tag: Annotated[list[str] | None, Query()] = None,
        connector_type: Annotated[str | None, Query()] = None,
        visibility: Annotated[str | None, Query()] = None,
        state: Annotated[str | None, Query()] = None,
        q: Annotated[str | None, Query(max_length=200)] = None,
        sort: Annotated[str, Query()] = "created_at",
        order: Annotated[str, Query()] = "desc",
        limit: Annotated[int, Query(ge=1, le=200)] = 50,
        offset: Annotated[int, Query(ge=0)] = 0,
    ) -> list[dict[str, Any]]:
        p = principal(request)
        az = authz(request)
        pairs = await registry(request).list_sessions_with_definitions()
        results = [
            session_record(model_dump(status), within=await az.reaches(p, definition))
            for status, definition in pairs
            if await az.can_read_session(p, definition)
        ]
        if tag:
            results = [s for s in results if set(tag) & set(s.get("tags", []))]
        if connector_type:
            results = [s for s in results if s.get("connector_type") == connector_type]
        if visibility:
            results = [s for s in results if s.get("visibility") == visibility]
        if state:
            results = [s for s in results if s.get("lifecycle_state") == state]
        if q:
            q_lower = q.lower()
            results = [
                s
                for s in results
                if q_lower in str(s.get("session_id", "")).lower()
                or q_lower in str(s.get("display_name", "")).lower()
                or any(q_lower in t.lower() for t in s.get("tags", []))
            ]
        sort_key = sort if sort in {"created_at", "display_name", "session_id"} else "created_at"
        reverse = order != "asc"
        results.sort(key=lambda s: s.get(sort_key, ""), reverse=reverse)
        return results[offset : offset + limit]

    async def bulk_delete_sessions(
        request: Request,
        payload: Annotated[dict[str, Any], Body(...)],
    ) -> dict[str, int]:
        p = principal(request)
        az = authz(request)
        if not await az.is_admin(p):
            raise HTTPException(status_code=403, detail="admin privileges required for bulk delete")
        filt = bulk_delete_filter(payload)
        filter_state = filt.get("state")
        older_than_s = finite_number(filt, "older_than_s")
        reg = registry(request)
        pairs = await reg.list_sessions_with_definitions()

        now = time.time()
        to_delete: dict[str | None, list[str]] = {}
        for status, definition in pairs:
            if not await az.can_mutate_session(p, definition, "session.control.delete"):
                continue  # Another tenant's.
            dumped = model_dump(status)
            if filter_state and dumped.get("lifecycle_state") != filter_state:
                continue
            if older_than_s is not None:
                stopped_at = dumped.get("stopped_at")
                if stopped_at is None or (now - float(stopped_at)) < older_than_s:
                    continue
            to_delete.setdefault(definition.tenant_id, []).append(definition.session_id)
        for tenant_id, session_ids in to_delete.items():
            for sid in session_ids:
                await reg.delete_session(sid)
            audit_event(
                "session.bulk_delete",
                principal=p.subject_id,
                tenant_id=p.tenant_id,
                session_id=",".join(session_ids),
                session_tenant_id=tenant_id,
                source_ip=source_ip(request),
                detail={"count": len(session_ids), "filter": filt},
            )
        return {"deleted": sum(map(len, to_delete.values()))}

    async def create_session(request: Request, payload: Annotated[dict[str, Any], Body(...)]) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        kind = str(payload.get("connector_type"))
        if not await az.can_create_session(p) or not await az.can_use_connector(p, kind):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        await refuse_programs(request, kind)
        refuse_tenant(payload)
        mutable_payload = {**payload, "tenant_id": p.tenant_id}
        requested_owner = mutable_payload.get("owner")
        if not await az.is_admin(p):
            if requested_owner not in {None, p.subject_id}:
                raise HTTPException(status_code=403, detail="owner must match authenticated subject")
            mutable_payload["owner"] = p.subject_id
        with get_tracer(__name__).start_as_current_span("uterm.session.create") as span:
            set_span_attrs(
                span,
                session_id=str(mutable_payload.get("session_id", "")),
                operation="session.create",
                principal=p.subject_id,
                http_method="POST",
                http_path="/api/sessions",
            )
            try:
                session = await registry(request).create_session(mutable_payload)
            except SessionValidationError as exc:
                raise HTTPException(status_code=422, detail=str(exc)) from exc
            except ValueError as exc:
                raise HTTPException(status_code=409, detail=str(exc)) from exc
        audit_event(
            "session.create",
            principal=p.subject_id,
            tenant_id=p.tenant_id,
            session_id=str(mutable_payload.get("session_id", "")),
            session_tenant_id=p.tenant_id,
            source_ip=source_ip(request),
        )
        return model_dump(session)

    async def get_session(request: Request, session_id: SessionId) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_read_session(p, definition):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            session = await registry(request).get_session(session_id)
        except KeyError:
            raise sid_not_found(session_id) from None
        return session_record(model_dump(session), within=not only_watches(request))

    async def patch_session(
        request: Request,
        session_id: SessionId,
        payload: Annotated[dict[str, Any], Body(...)],
    ) -> dict[str, Any]:
        # connector_config is replaced entirely when present in the payload.
        # Callers must send the full desired config, not just changed keys.
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_mutate_session(p, definition, "session.control.update"):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        if "connector_config" in payload:
            await refuse_programs(request, definition.connector_type)
        refuse_tenant(payload)
        owner_change = "owner" in payload
        if owner_change and not await az.is_admin(p):
            raise HTTPException(status_code=403, detail="admin privileges required to reassign owner")
        previous_owner = definition.owner
        try:
            session = await registry(request).update_session(
                session_id,
                payload,
                allow_owner_change=owner_change,
            )
        except SessionValidationError as exc:
            raise HTTPException(status_code=422, detail=str(exc)) from exc
        except KeyError:
            raise sid_not_found(session_id) from None
        finally:
            # Also when something after the change failed: the owner is the new one.
            if definition.owner != previous_owner:
                audit_event(
                    "session.owner_change",
                    principal=p.subject_id,
                    tenant_id=p.tenant_id,
                    session_id=session_id,
                    session_tenant_id=definition.tenant_id,
                    source_ip=source_ip(request),
                    detail={"from": previous_owner, "to": definition.owner},
                )
        return model_dump(session)

    async def delete_session(request: Request, session_id: SessionId) -> dict[str, bool]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_mutate_session(p, definition, "session.control.delete"):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        with get_tracer(__name__).start_as_current_span("uterm.session.delete") as span:
            set_span_attrs(
                span,
                session_id=session_id,
                operation="session.delete",
                principal=p.subject_id,
                http_method="DELETE",
                http_path=f"/api/sessions/{session_id}",
            )
            await registry(request).delete_session(session_id)
        # Revoke any tunnel tokens bound to this session_id -- otherwise an
        # old share_token could authorize a replacement session created later
        # under the same ID.
        tunnel_tokens = cast("dict[str, dict[str, object]]", request.app.state.uterm_tunnel_tokens)
        tunnel_tokens.pop(session_id, None)
        audit_event(
            "session.delete",
            principal=p.subject_id,
            tenant_id=p.tenant_id,
            session_id=session_id,
            session_tenant_id=definition.tenant_id,
            source_ip=source_ip(request),
        )
        return {"ok": True}

    async def connect_session(request: Request, session_id: SessionId) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_mutate_session(p, definition, "session.control.connect"):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            session = await registry(request).start_session(session_id)
        except KeyError:
            raise sid_not_found(session_id) from None
        return model_dump(session)

    async def disconnect_session(request: Request, session_id: SessionId) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        # Disconnect is intentionally gated on "connect" so operators who can
        # start sessions can also stop them (symmetric lifecycle control).
        if not await az.can_mutate_session(p, definition, "session.control.connect"):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            session = await registry(request).stop_session(session_id)
        except KeyError:
            raise sid_not_found(session_id) from None
        return model_dump(session)

    async def restart_session(request: Request, session_id: SessionId) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        # Same lifecycle symmetry as disconnect above.
        if not await az.can_mutate_session(p, definition, "session.control.connect"):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            session = await registry(request).restart_session(session_id)
        except KeyError:
            raise sid_not_found(session_id) from None
        return model_dump(session)

    async def set_mode(
        request: Request,
        session_id: SessionId,
        payload: Annotated[dict[str, str], Body(...)],
    ) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_drive_session(p, definition, "session.control.mode"):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        mode = str(payload.get("input_mode", "")).strip()
        if mode not in {"open", "hijack"}:
            raise HTTPException(status_code=422, detail="input_mode must be 'open' or 'hijack'")
        try:
            session = await registry(request).set_mode(session_id, mode)
        except KeyError:
            raise sid_not_found(session_id) from None
        return model_dump(session)

    async def clear_session(request: Request, session_id: SessionId) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_mutate_session(p, definition, "session.control.clear"):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            session = await registry(request).clear_session(session_id)
        except KeyError:
            raise sid_not_found(session_id) from None
        return model_dump(session)

    async def annotate_session(
        request: Request,
        session_id: SessionId,
        payload: Annotated[dict[str, Any], Body(...)],
    ) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_mutate_session(
            p, definition, "session.control.update"
        ):  # pragma: no cover -- admin always passes in dev mode
            raise HTTPException(status_code=403, detail="insufficient privileges")
        label = str(payload.get("label", "")).strip()
        if not label:
            raise HTTPException(status_code=400, detail="label is required")
        severity = str(payload.get("severity", "info"))
        if severity not in ("info", "warning", "high", "critical"):
            raise HTTPException(status_code=400, detail=f"invalid severity: {severity}")
        runtime = registry(request).get_runtime(session_id)
        annotation_data: dict[str, Any] = {
            "label": label,
            "description": str(payload.get("description", "")),
            "severity": severity,
            "source": "agent",
            "principal": p.subject_id,
        }
        if runtime is not None and runtime._logger is not None:
            await runtime._logger.log_event("annotation", annotation_data)
        # Publish to EventBus so live browser observers see annotations in real-time.
        # The hub redacts annotation events before they enter the ring (the
        # recording above follows recording.redact_sensitive instead), and the
        # audit trail records that redacted copy rather than the raw description.
        hub = request.app.state.uterm_hub
        evt = await hub.append_event(session_id, "annotation", annotation_data)
        audit_event(
            "session.annotate",
            principal=p.subject_id,
            tenant_id=p.tenant_id,
            session_id=session_id,
            session_tenant_id=definition.tenant_id,
            source_ip=source_ip(request),
            detail=evt["data"],
        )
        return {"ts": time.time(), "seq": evt.get("seq", 0)}

    async def analyze_session(request: Request, session_id: SessionId) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        # It gives the session's worker something to do, which is more than watching.
        if not (await az.belongs(p, definition) and await az.can_read_session(p, definition, by_link=False)):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            analysis = await registry(request).analyze_session(session_id)
        except KeyError:
            raise sid_not_found(session_id) from None
        return {"session_id": session_id, "analysis": analysis}

    async def snapshot(
        request: Request,
        session_id: SessionId,
        wait_ms: Annotated[int, Query(ge=0, le=10000)] = 0,
    ) -> dict[str, Any] | None:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_read_session(p, definition):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        # Pass the Request as the redaction recipient so a configured output
        # policy redacts the snapshot to the requester's role (M5) — the same
        # treatment the live broadcast and WS initial-snapshot paths apply.
        #
        # ``wait_ms`` > 0 asks the worker for a new snapshot and waits for it.
        # The default stays 0: this route answers from cache unless asked
        # otherwise, and now says so in ``snapshot_source``/``snapshot_age_ms``
        # rather than leaving a stale screen indistinguishable from an idle one.
        with refusals_answered():
            return await registry(request).last_snapshot(session_id, recipient=request, wait_ms=wait_ms)

    async def events(
        request: Request,
        session_id: SessionId,
        limit: Annotated[int, Query(ge=1, le=500)] = 100,
    ) -> list[dict[str, Any]]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_read_session(p, definition):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        with refusals_answered():
            return await registry(request).events(session_id, limit=limit, recipient=request)

    async def watch_events(
        request: Request,
        session_id: SessionId,
        timeout_ms: Annotated[int, Query(ge=100, le=30000)] = 5000,
        event_types: Annotated[str | None, Query(max_length=500)] = None,
        pattern: Annotated[str | None, Query(max_length=200)] = None,
        max_events: Annotated[int, Query(ge=1, le=200)] = 50,
    ) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_read_session(p, definition):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        with refusals_answered():
            return await registry(request).watch_session_events(
                session_id,
                timeout_ms=timeout_ms,
                event_types=event_types.split(",") if event_types else None,
                pattern=watch_pattern(pattern),
                max_events=max_events,
                recipient=request,
            )

    async def recording(request: Request, session_id: SessionId) -> dict[str, Any]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_read_recording(p, definition):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            return await registry(request).recording_meta(session_id)
        except KeyError:
            raise sid_not_found(session_id) from None

    async def recording_entries(
        request: Request,
        session_id: SessionId,
        limit: Annotated[int, Query(ge=1, le=500)] = 200,
        offset: Annotated[int | None, Query(ge=0)] = None,
        event: Annotated[str | None, Query(max_length=100)] = None,
    ) -> list[dict[str, Any]]:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_read_recording(p, definition):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            return await registry(request).recording_entries(session_id, limit=limit, offset=offset, event=event)
        except KeyError:
            raise sid_not_found(session_id) from None

    async def recording_download(request: Request, session_id: SessionId) -> FileResponse:
        p = principal(request)
        az = authz(request)
        definition = await session_definition(request, session_id)
        if not await az.can_read_recording(p, definition):
            raise HTTPException(status_code=403, detail="insufficient privileges")
        try:
            path = await registry(request).recording_path(session_id)
        except KeyError:
            raise sid_not_found(session_id) from None
        if path is None or not path.exists():
            raise HTTPException(status_code=404, detail="recording not available")
        recording_cfg = getattr(getattr(request.app.state, "uterm_config", None), "recording", None)
        if recording_cfg is None or not path.resolve().is_relative_to(recording_cfg.directory.resolve()):
            raise HTTPException(status_code=404, detail="recording not available")
        return FileResponse(path, filename=path.name, media_type="application/json")

    return {
        "sessions.list": list_sessions,
        "sessions.bulk_delete": bulk_delete_sessions,
        "sessions.create": create_session,
        "sessions.get": get_session,
        "sessions.update": patch_session,
        "sessions.delete": delete_session,
        "sessions.connect": connect_session,
        "sessions.disconnect": disconnect_session,
        "sessions.restart": restart_session,
        "sessions.set_mode": set_mode,
        "sessions.clear": clear_session,
        "sessions.annotate": annotate_session,
        "sessions.analyze": analyze_session,
        "sessions.snapshot": snapshot,
        "sessions.events": events,
        "sessions.events_watch": watch_events,
        "sessions.recording": recording,
        "sessions.recording_entries": recording_entries,
        "sessions.recording_download": recording_download,
    }


async def _unregistered_capability_handler() -> None:
    """Satisfy the adapter's complete-inventory validation for unbound routes."""
    raise RuntimeError("unregistered shared API capability invoked")


async def authorize_session_route_roles(request: Request, required_roles: tuple[str, ...]) -> bool:
    """Authorize RouteDef roles using the configured FastAPI authorization service."""
    p = principal(request)
    az = authz(request)
    for role in required_roles:
        if role == "admin":
            if not await az.is_admin(p):
                return False
        elif role not in p.roles:
            return False
    return True


def register_session_routes(router: APIRouter) -> None:
    """Bind the shared session HTTP family exactly once through RouteDefs."""
    session_handlers = session_capability_handlers()
    handlers: dict[str, Callable[..., object]] = {
        route.capability: _unregistered_capability_handler for route in API_ROUTES
    }
    handlers.update(session_handlers)
    selected: tuple[RouteDef, ...] = tuple(route for route in API_ROUTES if route.capability in session_handlers)
    session_router = APIRouter()
    bind_api_routes(session_router, handlers, selected, role_authorizer=authorize_session_route_roles)
    router.routes.extend(session_router.routes)
