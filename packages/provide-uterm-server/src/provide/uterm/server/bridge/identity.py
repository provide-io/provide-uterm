#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Identity models and provider protocol."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Protocol, runtime_checkable

if TYPE_CHECKING:
    from starlette.requests import Request
    from starlette.websockets import WebSocket


@dataclass(slots=True)
class Principal:
    """Resolved browser or API principal."""

    subject_id: str
    # Multi-tenancy scope resolved from the authenticated identity (header,
    # JWT claim, or API-key record). ``None`` means no tenant (anonymous, or an
    # identity that carried no valid tenant). It is NEVER taken from
    # client-supplied request bodies.
    tenant_id: str | None = None
    roles: frozenset[str] = frozenset()
    scopes: frozenset[str] = frozenset()
    claims: dict[str, Any] = field(default_factory=dict)
    display_name: str | None = None
    # When set, the principal's ``admin`` role is confined to this single
    # session id: it grants admin capabilities on the named session only and
    # is NOT a global administrator.
    admin_session_scope: str | None = None
    # True for the principal a tunnel share cookie resolves to. Tunnel shares
    # are revoked by rotating their tokens, so the share-viewer cutoff (which
    # is for embedder-minted share JWTs) never applies to them.
    tunnel_share: bool = False
    # The principal of the tunnel link the caller holds besides, for the
    # session that the request is about. It is good for the terminal: reading
    # it and, for a control link, driving it. Everything else is judged by who
    # the caller is, so whatever does not ask about a link does not honour one.
    link: Principal | None = None
    # The SSH gateway this person came through, by its configured id. What such
    # a request carries is the gateway's pass, which was judged when it came and
    # is nothing to ask an identity provider about.
    gateway: str | None = None
    # When the sign-in runs out that this came with, in seconds since 1970, and
    # opens nothing more; ``None`` where the server does not know of an end.
    signed_in_until: float | None = None

    @property
    def name(self) -> str:
        return self.display_name or self.subject_id

    @property
    def person(self) -> tuple[str | None, str | None, str]:
        """Who this is, whichever sign-in they came with: who vouches for the name, the tenant and the name."""
        return self.claims.get("iss"), self.tenant_id, self.subject_id

    def outlasts(self, other: Principal) -> bool:
        """Whether this is a sign-in of the same person that ends later than *other*.

        One whose end is not known is not compared: it is of another kind.
        """
        ends, before = self.signed_in_until, other.signed_in_until
        return self.person == other.person and ends is not None and before is not None and ends > before

    @classmethod
    def with_only(cls, link: Principal) -> Principal:
        """Whoever holds *link* and did not sign in: they go by its name, and have no role of their own."""
        return cls(subject_id=link.subject_id, link=link)

    @property
    def is_only_a_link(self) -> bool:
        """Whether the caller holds a tunnel link and did not sign in."""
        return self.link is not None and self.link.subject_id == self.subject_id

    def names_session(self, session_id: str) -> bool:
        """Whether this is a grant for that one session: a share or control link, or an admin of it alone."""
        return self.admin_session_scope == session_id or self.subject_id.startswith(f"share:{session_id}:")


def only_watches(ws: Any) -> bool:
    """Whether the browser is there to watch a public session of a tenant that its person is not of.

    Set when its role is resolved. It gets the terminal, and neither meets the
    people in the session nor hears what they are about to do.
    """
    return getattr(getattr(ws, "state", None), "uterm_only_watches", False) is True


@runtime_checkable
class IdentityProvider(Protocol):
    async def resolve_principal(self, connection: Request | WebSocket) -> Principal | None:
        """Extract credentials and return a resolved Principal."""
        ...
