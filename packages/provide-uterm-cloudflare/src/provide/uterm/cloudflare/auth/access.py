#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who reaches a session or a profile, and as what.

The rule is the one of the hosted server's ``AuthorizationService``, which
cannot be loaded here: it brings pydantic and an HTTP client. Who somebody is,
both take from ``Principal``, and both are held to
``packages/provide-uterm-ts/testdata/tenantaccess_golden.json``.

A *thing* is what is stored of a session or a profile: its ``owner``, its
``tenant_id`` and its ``visibility``.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any

from provide.uterm.cloudflare.auth.jwt import resolve_role
from provide.uterm.cloudflare.state.registry import is_described

if TYPE_CHECKING:
    from provide.uterm.server.bridge.identity import Principal

Thing = Mapping[str, Any]


def runs_the_deployment(principal: Principal) -> bool:
    """Whether this is an admin of everything there is, and not of one tenant or one session."""
    return "admin" in principal.roles and principal.tenant_id is None


def may_make_sessions(principal: Principal) -> bool:
    """Whether somebody may make sessions, and what they are made from. A viewer only watches.

    An admin of one session may, though ``roles`` does not say that they are one.
    """
    return resolve_role(principal) != "viewer" or principal.admin_session_scope is not None


def is_admin_of(principal: Principal, session_id: str) -> bool:
    return "admin" in principal.roles or principal.admin_session_scope == session_id


def belongs(principal: Principal, thing: Thing, session_id: str | None = None) -> bool:
    """Whether a session or a profile is of the tenant of *principal*, who reaches nothing of another.

    Without a tenant, an admin is one of the whole deployment, and a grant that
    names one session is good for it, whichever tenant that is of.
    """
    of = thing.get("tenant_id")
    if principal.tenant_id is not None or of is None:
        return principal.tenant_id == of
    return (session_id is not None and principal.names_session(session_id)) or runs_the_deployment(principal)


def owns(principal: Principal, thing: Thing) -> bool:
    """An owner is somebody of the thing's tenant. The same name in another is somebody else."""
    owner = thing.get("owner")
    return owner is not None and owner == principal.subject_id and thing.get("tenant_id") == principal.tenant_id


def role_on(principal: Principal, session: Thing, session_id: str) -> str:
    """What somebody is on a session by who they are.

    Whoever may not read it, or is not of its tenant, can at most watch: that is
    all that a link to watch gives them.
    """
    if not belongs(principal, session, session_id):
        return "viewer"
    if is_admin_of(principal, session_id):
        return "admin"
    if owns(principal, session):
        return "operator"
    return resolve_role(principal) if session.get("visibility") in {"public", "operator"} else "viewer"


def may_read(principal: Principal, session: Thing, session_id: str) -> bool:
    """Everybody may read a public session; otherwise its admins and owner, and operators where it is open to them."""
    return session.get("visibility") == "public" or role_on(principal, session, session_id) != "viewer"


def may_manage(principal: Principal, session: Thing, session_id: str) -> bool:
    """Whether somebody may say what becomes of a session and its output, which is its owner or an admin of it."""
    return belongs(principal, session, session_id) and (is_admin_of(principal, session_id) or owns(principal, session))


def is_there_for(principal: Principal, session: Thing, session_id: str) -> bool:
    """Whether to answer *principal* about a session, and not as for an id that there is not.

    One that nobody described is as good as none, except to an admin of it.
    """
    if session.get("visibility") == "public":
        return True
    described = is_described(session) or is_admin_of(principal, session_id)
    return described and belongs(principal, session, session_id)


def session_record(record: dict[str, Any], *, within: bool) -> dict[str, Any]:
    """The record of a session as an answer shows it. Whose it is, is for those *within* its tenant."""
    return record if within else record | {"owner": None, "tenant_id": None}


# What waits for somebody's decision, and what became of it.
_EVENTS_OF_THE_PEOPLE = frozenset({"terminal.fanout.hold", "approval_resolved"})
# Where an event says who did it, or whose the session is.
_WHO = frozenset({"owner", "principal", "tenant_id"})


def without_people(event: dict[str, Any]) -> dict[str, Any] | None:
    """*event* for somebody who only watches the session, or ``None`` if it is not for them.

    It says neither who did it nor whose the session is.
    """
    if event["type"] in _EVENTS_OF_THE_PEOPLE:
        return None
    return {**event, "data": {name: value for name, value in event["data"].items() if name not in _WHO}}
