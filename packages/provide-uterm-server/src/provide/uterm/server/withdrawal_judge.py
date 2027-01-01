#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Judges once more whoever has something open, as if they came now.

What they came with is not sent again: it is looked up what became of it. A link
is good as long as the session has the token it was made of, and an API key as
long as it was not revoked; both until they expire. The token of a tunnel's agent
lets nobody in once it has expired, and whoever is in stays until it is taken back.
Whoever is left is asked the same as at the door. The end of a sign-in ends whatever
it opened, for there may be a new one, and only whoever comes back can say so.
"""

from __future__ import annotations

import asyncio
import math
import time
from dataclasses import dataclass, replace
from enum import Enum
from typing import TYPE_CHECKING

from provide.uterm.server.authorization_webhook import unanswered
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.routes.rest_gui import CAP_ATTACH, CAP_DRIVE
from provide.uterm.server.withdrawal import (
    CHANGED,
    LINK_ENDED,
    SIGNED_OUT,
    TUNNEL_ENDED,
    UNANSWERED,
    End,
    NoAnswerError,
)
from provide.uterm.tunnel.token_hash import verify_token

if TYPE_CHECKING:
    from collections.abc import Callable, Mapping

    from provide.uterm.server.api_keys import ApiKeyStore
    from provide.uterm.server.models import SessionDefinition
    from provide.uterm.server.policy import SessionPolicyResolver
    from provide.uterm.server.withdrawal import Visit

#: The doors that somebody comes through; whatever else is open drives the session.
TERMINAL, CONSOLE, READER = "terminal", "console", "reader"
#: The door of the program that runs a tunnel. It has the tunnel's own token and no other
#: right to it, whoever a proxy says that it is.
AGENT = "agent"
#: Where that token is kept. Whoever came with the token for every worker has none.
AGENT_TOKEN = "uterm_agent_token"  # noqa: S105  # pragma: allowlist secret

#: How many are judged at once: a policy engine is asked about each.
_AT_ONCE = 32
_ROLES = ("viewer", "operator", "admin")
_SUBJECT_OF_KEY = "apikey:"

#: Where a connection says as what its terminal was opened; ``None`` for a session without a definition.
ADMITTED_ROLE = "uterm_admitted_role"
ADMITTED_ADHOC = "uterm_admitted_adhoc"


def good_until(token: object, kind: str, tokens: Mapping[str, object]) -> float:
    """When *token* ends as the *kind* of token of a session that has *tokens*; long ago if it is not that."""
    if not _is_the(token, kind, tokens):
        return -math.inf
    expires_at = tokens.get("expires_at")
    return float(expires_at) if isinstance(expires_at, int | float) else math.inf


def _is_the(token: object, kind: str, tokens: Mapping[str, object]) -> bool:
    token_hash = tokens.get(f"{kind}_token_hash")
    return isinstance(token, str) and isinstance(token_hash, str) and verify_token(token, token_hash)


class _May(Enum):
    """How much somebody may of what they have open."""

    ALL = "all"
    LESS = "less"
    NOTHING = "nothing"


@dataclass(frozen=True, slots=True)
class _Left:
    """What became of what somebody came with."""

    principal: Principal | None
    link_gone: bool = False
    key_gone: bool = False


class SessionJudge:
    """The :class:`~provide.uterm.server.withdrawal.Judge` of a server."""

    def __init__(
        self,
        policy: SessionPolicyResolver,
        *,
        definition: Callable[[str], SessionDefinition | None],
        tunnel_tokens: Mapping[str, Mapping[str, object]],
        api_keys: ApiKeyStore,
        clock: Callable[[], float] = time.time,
    ) -> None:
        self._policy, self._authz = policy, policy.authz
        self._definition = definition
        self._tunnel_tokens = tunnel_tokens
        self._api_keys = api_keys
        self._clock = clock
        self._room = asyncio.Semaphore(_AT_ONCE)

    # -- what is known here ------------------------------------------------

    def wall_time(self) -> float:
        """Use the same clock for decisions and their expiry checks."""
        return self._clock()

    def let_in(self, visit: Visit) -> bool:
        needed = {TERMINAL: ADMITTED_ROLE, AGENT: AGENT_TOKEN}.get(visit.door, "uterm_principal")
        return self._principal(visit) is not None and needed in visit.state

    def lost(self, visit: Visit) -> bool:
        if visit.door == AGENT:
            return not _is_the(visit.state[AGENT_TOKEN], "worker", self._tunnel_tokens.get(visit.session_id, {}))
        left = self._left(visit)
        return left.link_gone or left.key_gone or self._sign_in_expiry(visit) <= self.wall_time()

    def cut_off(self, visit: Visit) -> bool:
        principal = None if visit.door == AGENT else self._principal(visit)
        return principal is not None and self._authz.share_viewer_revoked(principal, visit.session_id)

    def good_for_s(self, visit: Visit, since_s: float | None = None) -> float:
        """Only deadlines past at the start of the check have already been considered."""
        if visit.door == AGENT:
            return math.inf
        now = self.wall_time()
        ends = (math.inf, self._link_expiry(visit), self._key_expiry(visit), self._sign_in_expiry(visit))
        checked_through = now if since_s is None else since_s
        return max(0.0, min(end for end in ends if end > checked_through) - now)

    @staticmethod
    def _principal(visit: Visit) -> Principal | None:
        principal: Principal | None = visit.state.get("uterm_principal")
        return principal

    def _sign_in_expiry(self, visit: Visit) -> float:
        principal = self._principal(visit)
        return math.inf if principal is None or principal.signed_in_until is None else principal.signed_in_until

    def _link_expiry(self, visit: Visit) -> float:
        """When the link ends that *visit* was opened with: never without one, long ago if it was taken back."""
        principal = self._principal(visit)
        if principal is None or principal.link is None:
            return math.inf
        kind = "share" if principal.link.tunnel_share else "control"
        tokens = self._tunnel_tokens.get(visit.session_id, {})
        return good_until(visit.state.get("uterm_share_token"), kind, tokens)

    def _key_expiry(self, visit: Visit) -> float:
        principal = self._principal(visit)
        if principal is None or not principal.subject_id.startswith(_SUBJECT_OF_KEY):
            return math.inf
        # A key is never forgotten here: one that is not known is a name that
        # an identity provider gave somebody.
        key = self._api_keys.find(principal.subject_id.removeprefix(_SUBJECT_OF_KEY))
        if key is None:
            return math.inf
        if key.revoked:
            return -math.inf
        return math.inf if key.expires_at is None else key.expires_at

    def _left(self, visit: Visit) -> _Left:
        principal, now = self._principal(visit), self.wall_time()
        if principal is None:
            return _Left(None)
        link_gone, key_gone = self._link_expiry(visit) <= now, self._key_expiry(visit) <= now
        link = None if link_gone else principal.link
        if key_gone:
            left = None if link is None else Principal.with_only(link)
        elif link_gone and principal.is_only_a_link:
            left = None
        else:
            left = replace(principal, link=link)
        return _Left(left, link_gone, key_gone)

    # -- judging -------------------------------------------------------------

    async def judge(self, visit: Visit) -> End | None:
        if visit.door == AGENT:
            return TUNNEL_ENDED if self.lost(visit) else None
        left = self._left(visit)
        if self.cut_off(visit):
            return LINK_ENDED
        if self._sign_in_expiry(visit) <= self.wall_time():
            return SIGNED_OUT
        ended = LINK_ENDED if left.link_gone else CHANGED
        if left.principal is None:
            return replace(ended, status=401, detail="authentication required")
        async with self._room:
            return await self._ask(visit, left.principal, ended, less=left.link_gone or left.key_gone)

    async def _ask(self, visit: Visit, principal: Principal, ended: End, *, less: bool) -> End | None:
        session = self._definition(visit.session_id)
        if session is None and not visit.state.get(ADMITTED_ADHOC):
            # The session was deleted. Nothing more comes of it, and one that is
            # made with its id ends what is still open.
            return ended if less else None
        try:
            with unanswered() as questions:
                may = await self._may(visit, principal, session)
            if may is not _May.ALL and questions:
                raise NoAnswerError(questions[0])
        except Exception:
            if not less:
                raise
            # Something is gone for certain, and nobody says that the rest is enough.
            # Whoever has a right of their own comes back once there is an answer.
            return UNANSWERED
        if may is _May.ALL:
            return None
        if may is _May.LESS:
            # Whoever comes back gets that, also when it was a link that gave more.
            return CHANGED
        if session is None or await self._authz.can_know_of(principal, session):
            return ended
        # What a request is answered now is what the next one will be.
        return replace(ended, status=404, detail=f"unknown session: {session.session_id}")

    async def _may(self, visit: Visit, principal: Principal, session: SessionDefinition | None) -> _May:
        """How much of what *visit* has *principal* may have."""
        authz = self._authz
        if visit.door == TERMINAL:
            now = await self._policy.browser_role(principal, session)
            if now is None:
                return _May.NOTHING
            lower = _ROLES.index(now.role) < _ROLES.index(visit.state[ADMITTED_ROLE])
            return _May.LESS if lower or (now.only_watches and _was_among_them(visit)) else _May.ALL
        if session is None:
            # Only a terminal is opened of a session that has no definition.
            return _May.NOTHING
        if visit.door == READER:
            if not await authz.can_read_session(principal, session):
                return _May.NOTHING
            as_before = not _was_among_them(visit) or await authz.reaches(principal, session)
            return _May.ALL if as_before else _May.LESS
        if visit.door == CONSOLE and not await authz.has_capability(principal, CAP_ATTACH):
            return _May.NOTHING
        return _May.ALL if await authz.can_drive_session(principal, session, CAP_DRIVE) else _May.NOTHING


def _was_among_them(visit: Visit) -> bool:
    """Whether they were told of the people in the session, as nobody is who only watches a public one."""
    return visit.state.get("uterm_only_watches") is False
