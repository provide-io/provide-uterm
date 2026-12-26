#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Mutation-enforced at killed==100 ([tool.mutmut]); bound suite: tests/server/test_routes_mutation_killing.py (router-endpoint extraction, mocked Request).
"""Shared helpers for server API route modules."""

from __future__ import annotations

import math
from typing import TYPE_CHECKING, Annotated, Any, cast, get_args

from fastapi import HTTPException, Path, Request

from provide.uterm.bridge.contracts import SessionLifecycle
from provide.uterm.server._patterns import compile_bounded
from provide.uterm.server.bridge.hub.event_bus import DEFAULT_MAX_PATTERN_LENGTH

if TYPE_CHECKING:
    from provide.uterm.server.auth import Principal
    from provide.uterm.server.authorization import AuthorizationService
    from provide.uterm.server.models import SessionDefinition
    from provide.uterm.server.registry import SessionRegistry

# Validated session_id path parameter -- rejects path-unsafe characters.
SessionId = Annotated[str, Path(pattern=r"^[\w\-]+$")]

_LIFECYCLE_STATES = sorted(get_args(SessionLifecycle))


def set_span_attrs(span: Any, **attrs: str | None) -> None:
    """Set uterm.* attributes on a span if it exposes set_attribute."""
    set_attr = getattr(span, "set_attribute", None)
    if not callable(set_attr):
        return
    mapping = {
        "session_id": "uterm.session_id",
        "worker_id": "uterm.worker_id",
        "operation": "uterm.operation",
        "principal": "uterm.principal",
        "http_method": "http.method",
        "http_path": "http.target",
    }
    for key, otel_key in mapping.items():
        val = attrs.get(key)
        if val is not None:
            set_attr(otel_key, val)


def registry(request: Request) -> SessionRegistry:
    return cast("SessionRegistry", request.app.state.uterm_registry)


def authz(request: Request) -> AuthorizationService:
    return cast("AuthorizationService", request.app.state.uterm_authz)


def principal(request: Request) -> Principal:
    p = getattr(request.state, "uterm_principal", None)
    if p is None:
        raise HTTPException(status_code=500, detail="principal was not resolved")
    return cast("Principal", p)


def source_ip(request: Request) -> str:
    return str(getattr(request.client, "host", "unknown")) if request.client else "unknown"


async def session_definition(request: Request, session_id: str) -> SessionDefinition:
    """The session of that id. One that is not there for the caller is answered as one that is not there.

    The request remembers whether its caller is there to watch only, for whatever
    it reads of the session (:func:`~provide.uterm.server.bridge.identity.only_watches`).
    """
    session = await registry(request).get_definition(session_id)
    if session is not None:
        who, az = principal(request), authz(request)
        within = await az.reaches(who, session)
        if within or await az.can_know_of(who, session):
            request.state.uterm_only_watches = not within
            return session
    raise sid_not_found(session_id)


async def refuse_programs(request: Request, connector_type: str) -> None:
    """Whoever is no admin of the server says nothing about what runs on it."""
    if not await authz(request).can_run_programs(principal(request), connector_type):
        raise HTTPException(status_code=403, detail="only an admin of the server may run programs on it")


def session_record(record: dict[str, Any], *, within: bool) -> dict[str, Any]:
    """The record of a session as an answer shows it. Whose it is, is for those *within* its tenant."""
    return record if within else record | {"owner": None, "tenant_id": None}


def refuse_tenant(payload: dict[str, Any]) -> None:
    """Whose something is, the server says, by who makes it."""
    if "tenant_id" in payload:
        raise HTTPException(status_code=422, detail="tenant_id is server-assigned and cannot be supplied")


def sid_not_found(session_id: str) -> HTTPException:
    return HTTPException(status_code=404, detail=f"unknown session: {session_id}")


def whole_number(payload: dict[str, Any], key: str) -> int | None:
    """Read an optional integer body field; anything ``int()`` cannot read is a 422.

    Absent and ``null`` both mean the field was not given. A boolean is an
    ``int`` to Python and never a number the caller meant.
    """
    raw = payload.get(key)
    if raw is None:
        return None
    try:
        if not isinstance(raw, bool):
            return int(raw)
    except (TypeError, ValueError, OverflowError):
        pass
    raise HTTPException(status_code=422, detail=f"{key} must be a whole number")


def finite_number(payload: dict[str, Any], key: str) -> float | None:
    """Read an optional number body field; one that is not finite is a 422.

    ``json`` reads ``NaN`` and ``1e999``, and every comparison with a NaN is
    false, so a filter built on one lets everything through.
    """
    raw = payload.get(key)
    if raw is None:
        return None
    try:
        if not isinstance(raw, bool) and math.isfinite(number := float(raw)):
            return number
    except (TypeError, ValueError, OverflowError):
        pass
    raise HTTPException(status_code=422, detail=f"{key} must be a finite number")


def bulk_delete_filter(payload: dict[str, Any]) -> dict[str, Any]:
    """The filter of a bulk delete; one that is not all understood is a 422.

    Passing over a field, or taking a value that says nothing for no value,
    would delete more than was asked for. An empty filter is every session.
    """
    chosen = payload.get("filter")
    if not isinstance(chosen, dict):
        raise HTTPException(status_code=422, detail="filter must be an object")
    if payload.keys() != {"filter"}:
        raise HTTPException(status_code=422, detail="nothing but filter may be given")
    if not chosen.keys() <= {"state", "older_than_s"}:
        raise HTTPException(status_code=422, detail="sessions can only be filtered by state and older_than_s")
    if "state" in chosen and chosen["state"] not in _LIFECYCLE_STATES:
        raise HTTPException(status_code=422, detail=f"state must be one of {', '.join(_LIFECYCLE_STATES)}")
    if "older_than_s" in chosen and chosen["older_than_s"] is None:
        raise HTTPException(status_code=422, detail="older_than_s must be a finite number")
    return chosen


def watch_pattern(pattern: str | None) -> str | None:
    """Return *pattern* if an event watch can use it; one it cannot is a 422."""
    try:
        if pattern is not None:
            compile_bounded(pattern, DEFAULT_MAX_PATTERN_LENGTH)
    except ValueError as exc:
        raise HTTPException(status_code=422, detail=f"invalid pattern: {exc}") from exc
    return pattern
