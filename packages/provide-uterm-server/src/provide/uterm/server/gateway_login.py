#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Letting a person in who comes through an SSH gateway, and out again.

The gateway's pass says which key was used; who that is, and what they may do,
is looked up here. The design is ``docs/ard-ssh-gateway-login.md``. Nothing here
knows a web framework: ``server.app.gateways`` puts it in front of the routes.
"""

from __future__ import annotations

import asyncio
import re
import time
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.server.audit import audit_event
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.ratelimit import TokenBucket
from provide.uterm.server.gateway_pass import (
    ACT_KEY,
    ACT_OPEN,
    ACT_SESSIONS,
    GatewayPass,
    PassRateError,
    PassRefusedError,
    PassVerifier,
    load_gateway_key,
    pass_audience,
)
from provide.uterm.server.ssh_keys import EXPIRED_KEY, IDLE_KEY, UNKNOWN_KEY, SshKeys, lower_role
from provide.uterm.server.withdrawal import CHANGED_CLOSE_CODE, End, Patience

if TYPE_CHECKING:
    from collections.abc import Callable, Iterable, Sequence

    from provide.uterm.control.plane.ssh_key import SshKeyRecord
    from provide.uterm.server.config_schema import AuthConfig
    from provide.uterm.server.withdrawal import Visit

logger = get_logger(__name__)

#: An application close code: the key that opened this socket opens it no more.
#: 4403 echoes HTTP 403, and tells a gateway not to connect again.
KEY_ENDED_CLOSE_CODE = CHANGED_CLOSE_CODE
#: How many times a second each gateway may ask.
LOOKUPS_PER_S = 100
#: How often the keys of the open sockets are looked up again.
RECHECK_EVERY_S = 0.5

ROLE_CHANGED = "role_changed"
UNCHECKED = "unchecked"
# What the person at the other end is told when their connection ends.
_ENDED = {
    UNKNOWN_KEY: "this SSH key was removed",
    EXPIRED_KEY: "this SSH key has expired",
    IDLE_KEY: "sign in to the web page to use this SSH key again",
    ROLE_CHANGED: "your role has changed: connect again",
    UNCHECKED: "this SSH key cannot be checked at the moment",
}

_OPEN_DOOR = re.compile(r"/ws/browser/([\w\-]+)/term")


@dataclass(frozen=True, slots=True)
class Knock:
    """A request that carries a pass."""

    authorization: Sequence[str]
    # Whether a cookie or an API key came with it.
    other_credentials: bool
    # The door it knocks at and, where there is one, the session behind it.
    door: tuple[str, str | None] | None
    # Who sent it: the gateway, or whatever is in front of this server.
    peer: str


class KnockRefusedError(Exception):
    """Nothing is opened. Whoever asked is told no more than the status."""

    def __init__(self, status: int) -> None:
        super().__init__(status)
        self.status = status


@dataclass(eq=False, slots=True)
class GatewayLogin:
    """A person who came in through a gateway."""

    said: GatewayPass
    record: SshKeyRecord
    role: str

    @property
    def principal(self) -> Principal:
        return Principal(
            subject_id=self.record.subject_id,
            tenant_id=self.record.tenant_id,
            roles=frozenset({self.role}),
            scopes=frozenset({"*"}),
            claims={"gateway": self.said.gateway, "ssh_key": self.record.fingerprint},
            gateway=self.said.gateway,
        )


def door_of(kind: str, method: str, path: str) -> tuple[str, str | None] | None:
    """The door a request is at, if it is at one. *kind* is ``http`` or ``websocket``."""
    if kind == "websocket":
        match = _OPEN_DOOR.fullmatch(path)
        return None if match is None else (ACT_OPEN, match[1])
    return {
        ("POST", "/api/gateway/key"): (ACT_KEY, None),
        ("GET", "/api/gateway/sessions"): (ACT_SESSIONS, None),
    }.get((method, path))


class GatewayLogins:
    """The people who come through the configured gateways."""

    def __init__(
        self,
        auth: AuthConfig,
        public_base_url: str,
        keys: SshKeys,
        *,
        clock: Callable[[], float] = time.time,
        allow: Callable[[str], bool] | None = None,
        session_tenant: Callable[[str], str | None] = lambda _session_id: None,
    ) -> None:
        self.keys = keys
        self._session_tenant = session_tenant
        self.clock = clock
        self._may_bring_admins = {gateway.id: gateway.allow_admin for gateway in auth.gateways}
        buckets = {gateway.id: TokenBucket(LOOKUPS_PER_S) for gateway in auth.gateways}
        self._verifier = PassVerifier(
            {gateway.id: load_gateway_key(gateway.public_key) for gateway in auth.gateways},
            pass_audience(public_base_url),
            clock_skew_s=auth.clock_skew_seconds,
            started_at=clock(),
            allow=allow or (lambda gateway: buckets[gateway].allow()),
        )
        self._open: dict[GatewayLogin, Visit] = {}

    async def admit(self, knock: Knock) -> GatewayLogin | None:
        """Who knocks; None at the door ``key`` for a key that opens nothing.

        Anything else that is refused raises :class:`KnockRefusedError`, after it
        was written to the audit trail why.
        """
        said = self._verified(knock)
        record, refused = await self.keys.look_up(said.fingerprint, use=said.act == ACT_OPEN)
        if record is None or refused is not None:
            self._audit("gateway.refused", said, record, peer=knock.peer, reason=refused)
            if said.act == ACT_KEY:
                return None
            raise KnockRefusedError(401)
        login = GatewayLogin(said, record, self._role(said.gateway, record))
        if said.act != ACT_KEY:
            self._audit("gateway.login", said, record, peer=knock.peer, role=login.role)
        return login

    def _verified(self, knock: Knock) -> GatewayPass:
        try:
            if knock.door is None:
                # Not even read: whatever it says, it opens nothing here.
                raise PassRefusedError("no_door")
            act, session_id = knock.door
            return self._verifier.verify(
                knock.authorization,
                other_credentials=knock.other_credentials,
                act=act,
                session_id=session_id,
                now=self.clock(),
            )
        except PassRefusedError as exc:
            self._audit("gateway.refused", exc.refused, None, peer=knock.peer, reason=exc.reason)
            raise KnockRefusedError(429 if isinstance(exc, PassRateError) else 401) from None

    def _role(self, gateway: str, record: SshKeyRecord) -> str:
        return record.role if self._may_bring_admins[gateway] else lower_role(record.role, "operator")

    def _audit(
        self, action: str, said: GatewayPass | None, record: SshKeyRecord | None, *, peer: str, **detail: Any
    ) -> None:
        """Write *action* down. What *said* holds was signed by its gateway, or it is None."""
        if said is not None:
            detail |= {
                "gateway": said.gateway,
                "fingerprint": said.fingerprint,
                "address": said.address,
                "act": said.act,
            }
        session_id = (said.session_id or "") if said is not None else ""
        audit_event(
            action,
            principal=record.subject_id if record is not None else "",
            tenant_id=record.tenant_id if record is not None else None,
            session_id=session_id,
            session_tenant_id=self._session_tenant(session_id),
            source_ip=peer,
            detail=detail,
        )

    # -- the sockets that were opened ----------------------------------

    def opened(self, login: GatewayLogin, visit: Visit) -> None:
        """Watch the key of *login*, with which *visit* was opened, until that is over."""
        self._open[login] = visit
        visit.when_over.append(lambda: self._closed(login))

    def _closed(self, login: GatewayLogin) -> None:
        self._open.pop(login, None)

    async def recheck(self, fingerprints: Iterable[str] | None = None) -> int:
        """End what was opened with keys that would not open it now; how many ended."""
        only = None if fingerprints is None else set(fingerprints)
        logins = [login for login in self._open if only is None or login.record.fingerprint in only]
        if not logins:
            return 0
        records = await self.keys.look_up_all({login.record.fingerprint for login in logins})
        ended = 0
        for login in logins:
            why = self._why_ended(login, records[login.record.fingerprint])
            if why is None or login not in self._open:
                continue
            self._end(login, why)
            ended += 1
        return ended

    def _end(self, login: GatewayLogin, why: str) -> None:
        self._open.pop(login).finish(End(KEY_ENDED_CLOSE_CODE, _ENDED[why]))
        self._audit("gateway.closed", login.said, login.record, peer="", reason=why)

    def _why_ended(self, login: GatewayLogin, record: SshKeyRecord | None) -> str | None:
        was = login.record
        if record is not None and (record.created_at, record.tenant_id, record.subject_id) != (
            was.created_at,
            was.tenant_id,
            was.subject_id,
        ):
            # Removed, and registered again.
            record = None
        why = self.keys.why_refused(record)
        if why is None and record is not None and self._role(login.said.gateway, record) != login.role:
            why = ROLE_CHANGED
        return why

    async def keep_rechecking(self) -> None:
        """Look the keys of the open sockets up again and again, until cancelled.

        Keys that cannot be looked up have not ended, but not for ever.
        """
        patience, pause = Patience(), RECHECK_EVERY_S
        while True:
            await asyncio.sleep(pause)
            try:
                await self.recheck()
            except Exception:
                left = patience.pause()
                logger.error("gateway_recheck_failed again_in_s=%s", left, exc_info=True)
                if left is None:
                    for login in list(self._open):
                        self._end(login, UNCHECKED)
                pause = left or RECHECK_EVERY_S
            else:
                patience.answered()
                pause = RECHECK_EVERY_S
