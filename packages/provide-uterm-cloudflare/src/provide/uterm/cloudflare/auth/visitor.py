#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""What somebody came to a session with, which is written down to judge them by again.

The object may sleep while a terminal is open, so it is kept on the socket, and
with the lease for a lease. The names are those of the TypeScript Worker.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from provide.uterm.cloudflare.auth.jwt import resolve_role

from provide.uterm.server.bridge.identity import Principal


@dataclass(frozen=True, slots=True)
class Link:
    """The link that somebody came with."""

    #: What it lets its holder do.
    role: str
    #: The digest of the token that it was exchanged for.
    digest: str
    #: When that ends, in seconds since 1970, if it does.
    expires_at: float | None = None


@dataclass(frozen=True, slots=True)
class Visitor:
    """Who they signed in as, a link to the session, both or neither.

    An agent has the digest of its tunnel's token instead, unless it came with
    the one for every worker, which nobody takes back.
    """

    principal: Principal | None = None
    link: Link | None = None
    tunnel: str | None = None

    def written(self) -> dict[str, Any]:
        who, link = self.principal, self.link
        return _said(
            principal=who
            and _said(
                subjectId=who.subject_id,
                # The strongest stands for all.
                roles=[resolve_role(who)],
                adminOf=who.admin_session_scope,
                tenantId=who.tenant_id,
                issuer=who.claims.get("iss"),
                signedInUntil=who.signed_in_until,
            ),
            link=link and _said(role=link.role, digest=link.digest, expiresAt=link.expires_at),
            tunnel=self.tunnel,
        )

    @staticmethod
    def read(written: dict[str, Any]) -> Visitor:
        who, link = written.get("principal"), written.get("link")
        return Visitor(
            principal=who
            and Principal(
                subject_id=who["subjectId"],
                roles=frozenset(who["roles"]),
                admin_session_scope=who.get("adminOf"),
                tenant_id=who.get("tenantId"),
                claims={"iss": who["issuer"]} if "issuer" in who else {},
                signed_in_until=who.get("signedInUntil"),
            ),
            link=link and Link(link["role"], link["digest"], link.get("expiresAt")),
            tunnel=written.get("tunnel"),
        )


NOBODY = Visitor()


def _said(**fields: Any) -> dict[str, Any]:
    return {name: value for name, value in fields.items() if value is not None}


@dataclass(frozen=True, slots=True)
class Rights:
    """What somebody may have of a session as it is now."""

    role: str
    #: Whether the session is there for them. If not they are answered as for an id that there is not.
    there: bool
    #: Whether they may see what is in it.
    reads: bool
    #: Whether they are there to watch only: a public session, of a tenant that is not theirs.
    only_watches: bool


@dataclass(frozen=True, slots=True)
class End:
    """How a socket is closed whose right is gone."""

    code: int
    reason: str


#: The link that opened this is good no more, and nothing is gained by coming again. As HTTP's 410.
LINK_ENDED = End(4410, "viewer access revoked")
#: They may do less than what this was opened for. Whoever comes again gets what is left. As HTTP's 403.
CHANGED = End(4403, "your access to this session has changed")
#: The sign-in is over that this was opened with. Come back, and sign in anew. As HTTP's 401.
SIGNED_OUT = End(4401, "your sign-in has ended")
#: The token that an agent runs its tunnel with was taken back.
TUNNEL_ENDED = End(4410, "the token of this tunnel is no longer valid")
#: What a browser does not read is too much, or has waited too long. It is told everything anew when it comes again.
READS_TOO_SLOWLY = End(1013, "reading too slowly")
