#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""REST hijack-release lease ownership (acquirer / session-owner / admin).

A non-acquirer operator who reaches the release route via a shared session's
can_mutate_session must not be able to drop a lease they did not acquire. The
acquiring principal is recorded on the lease (HijackSession.acquired_by) and
verified by _may_release_lease at release time.
"""

from __future__ import annotations

from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest
from fastapi import APIRouter

from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.routes.rest import _may_release_lease, register_rest_routes
from provide.uterm.server.models import SessionDefinition


def _http_req(who: str, *, role: str = "operator", owner: str | None = None) -> SimpleNamespace:
    """A request of *who* (``tenant/subject``) for a session of *owner*, or for one nobody described."""
    tenant, _, subject = who.partition("/")
    principal = Principal(subject, tenant_id=tenant or None, roles=frozenset({role}))
    session = None
    if owner is not None:
        tenant, _, subject = owner.partition("/")
        session = SessionDefinition(session_id="w1", owner=subject, tenant_id=tenant or None)
    return SimpleNamespace(
        state=SimpleNamespace(uterm_principal=principal),
        app=SimpleNamespace(
            state=SimpleNamespace(
                uterm_registry=SimpleNamespace(get_definition=AsyncMock(return_value=session)),
                uterm_authz=AuthorizationService(),
            )
        ),
    )


# -- _may_release_lease ------------------------------------------------------


@pytest.mark.parametrize(
    ("who", "role", "owner", "acquired_by", "released"),
    [
        # A lease of nobody goes by its unguessable id.
        ("/bob", "operator", "/owner", None, True),
        ("/alice", "operator", "/owner", "/alice", True),
        ("acme/alice", "operator", "acme/owner", "acme/alice", True),
        ("/owner", "operator", "/owner", "/someone-else", True),
        ("acme/owner", "operator", "acme/owner", "acme/someone-else", True),
        ("/root", "admin", "/owner", "/someone-else", True),
        ("/root", "admin", "acme/owner", "acme/someone-else", True),
        ("acme/boss", "admin", "acme/owner", "acme/someone-else", True),
        ("/root", "admin", None, "/someone-else", True),
        ("/intruder", "operator", "/owner", "/someone-else", False),
        # The same name in another tenant is somebody else.
        ("globex/alice", "operator", "acme/owner", "acme/alice", False),
        ("globex/owner", "operator", "acme/owner", "acme/alice", False),
        ("globex/boss", "admin", "acme/owner", "acme/alice", False),
        ("globex/boss", "admin", "/owner", "/alice", False),
        ("/owner", "operator", "acme/owner", "acme/alice", False),
    ],
)
async def test_who_may_release_a_lease(
    who: str, role: str, owner: str | None, acquired_by: str | None, released: bool
) -> None:
    lease = SimpleNamespace(acquired_by=acquired_by)
    assert await _may_release_lease(_http_req(who, role=role, owner=owner), "w1", lease) is released


# -- release route: 403 branch -----------------------------------------------


def _release_endpoint(hub: Any):
    router = APIRouter()
    register_rest_routes(hub, router)
    for route in router.routes:
        if getattr(route, "path", "") == "/worker/{worker_id}/hijack/{hijack_id}/release":
            return route.endpoint  # type: ignore[attr-defined]
    raise AssertionError("release route not found")


async def test_release_route_denies_non_owner() -> None:
    """The route returns 403 when _may_release_lease denies (non-acquirer operator)."""
    hub = MagicMock()
    hub.get_rest_session = AsyncMock(return_value=SimpleNamespace(acquired_by="/alice", owner="alice"))
    hub.release_rest_hijack = AsyncMock()
    release = _release_endpoint(hub)
    req = _http_req("/intruder", owner="/other")
    resp = await release(req, "w1", "00000000-0000-0000-0000-000000000000")
    assert resp.status_code == 403
    hub.release_rest_hijack.assert_not_awaited()  # denied before the actual release
