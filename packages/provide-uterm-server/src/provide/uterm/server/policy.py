#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Session-scoped policy decisions for the hosted server app."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import TYPE_CHECKING

from provide.uterm.server.authorization import AuthorizationService

if TYPE_CHECKING:
    from provide.uterm.server.auth import Principal
    from provide.uterm.server.models import AuthConfig, SessionDefinition


@dataclass(frozen=True, slots=True)
class BrowserRole:
    """What somebody may be at a terminal."""

    role: str
    # They are not of the session's tenant, and at most watch.
    only_watches: bool


@dataclass(slots=True)
class SessionPolicyResolver:
    """Map principals to browser roles for a given session definition."""

    auth: AuthConfig
    authz: AuthorizationService = field(default_factory=AuthorizationService)

    async def role_for(self, principal: Principal, session: SessionDefinition) -> str:
        return await self.authz.resolve_browser_role(principal, session)

    async def browser_role(self, principal: Principal, session: SessionDefinition | None) -> BrowserRole | None:
        """As what *principal* gets the terminal of *session*, or None if they do not."""
        authz = self.authz
        if session is None:
            # No registered SessionDefinition (worker connected ad-hoc). There
            # is no visibility policy to consult, so fail closed: only a global
            # admin may observe an unregistered worker. Operators/viewers are
            # rejected unless the operator explicitly opts in. It is of no
            # tenant, so whoever has one at most watches it.
            here = principal.tenant_id is None
            if here and await authz.is_admin(principal):
                return BrowserRole("admin", only_watches=False)
            if not self.auth.allow_adhoc_browser_observers:
                return None
            role = "operator" if here and "operator" in principal.roles else "viewer"
            return BrowserRole(role, only_watches=not here)
        if not await authz.can_read_session(principal, session):
            return None
        only_watches = not await authz.reaches(principal, session)
        return BrowserRole(await self.role_for(principal, session), only_watches)
