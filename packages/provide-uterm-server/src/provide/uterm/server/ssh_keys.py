#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whom a registered SSH key stands for, and for how long.

The rules are those of ``docs/ard-ssh-gateway-login.md``: a person's own key
follows their role and is good while they keep signing in; one that an admin
gave them is good until it expires, and never does more than the admin said.
Nothing here knows a web framework.
"""

from __future__ import annotations

import asyncio
import time
from collections import OrderedDict
from contextlib import asynccontextmanager
from dataclasses import replace
from typing import TYPE_CHECKING, Any

from provide.uterm.control.plane.ssh_key import SshKeyRecord, SshKeyStore

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator, Callable, Iterable

    from provide.uterm.server.bridge.identity import Principal
    from provide.uterm.server.ssh_key_text import PublicKey

MAX_KEYS_PER_SUBJECT = 20
MAX_KEYS = 100_000
#: How long a key that an admin gives somebody may be good for.
MIN_KEY_LIFETIME_S = 60
MAX_KEY_LIFETIME_S = 365 * 86_400

#: Why a key opens nothing.
UNKNOWN_KEY = "unknown_key"
EXPIRED_KEY = "expired_key"
IDLE_KEY = "idle_key"

_DAY_S = 86_400
_RANK = {"viewer": 0, "operator": 1, "admin": 2}
# A sign-in is written down at most this often while the role stays the same,
# and for so many people at once is it remembered that it was.
_SEEN_EVERY_S = 60
_SEEN_MAX = 10_000


class SshKeyTakenError(Exception):
    """The key is registered already. Whose it is, is not said."""


class TooManySshKeysError(Exception):
    """There is no room for another key."""


def highest_role(roles: Iterable[str]) -> str:
    """The one role that says most about what *roles* may do."""
    return max((role for role in roles if role in _RANK), key=_RANK.__getitem__, default="viewer")


def lower_role(one: str, other: str) -> str:
    return min(one, other, key=_RANK.__getitem__)


def is_ordinary_sign_in(principal: Principal) -> bool:
    """Whether a person stands behind *principal*, with all that they may do.

    Not a link, an API key, an admin of one session alone, nor a token that was
    narrowed: what any of them was given must not outlive it as a key.
    """
    return (
        principal.subject_id not in ("", "anonymous")
        and not principal.subject_id.startswith(("share:", "apikey:"))
        and not principal.is_only_a_link
        and not principal.tunnel_share
        and principal.admin_session_scope is None
        and (not principal.scopes or "*" in principal.scopes)
    )


class SshKeys:
    """The registered keys of one server."""

    def __init__(self, plane: Any, *, max_idle_days: int, clock: Callable[[], float] = time.time) -> None:
        self._plane = plane
        self._max_idle_s = max_idle_days * _DAY_S
        self.clock = clock
        # One change at a time, or two that count the same keys would both fit.
        self._lock = asyncio.Lock()
        self._seen: OrderedDict[tuple[str | None, str], tuple[str, float]] = OrderedDict()

    @asynccontextmanager
    async def _store(self, *, change: bool) -> AsyncGenerator[SshKeyStore]:
        async with self._lock:
            tx = await self._plane.begin()
            try:
                yield self._plane.ssh_key_store(tx)
            except BaseException:
                await tx.rollback()
                raise
            if change:
                await tx.commit()
            else:
                await tx.rollback()

    def why_refused(self, record: SshKeyRecord | None) -> str | None:
        """Why the key opens nothing now; None if it does."""
        if record is None:
            return UNKNOWN_KEY
        now = self.clock()
        if record.expires_at is not None:
            return EXPIRED_KEY if now >= record.expires_at else None
        return IDLE_KEY if now >= record.last_seen_at + self._max_idle_s else None

    async def add_own(self, principal: Principal, key: PublicKey, name: str) -> SshKeyRecord:
        """Register *key* for whoever signed in as *principal*."""
        return await self._add(
            key,
            name,
            subject_id=principal.subject_id,
            tenant_id=principal.tenant_id,
            role=highest_role(principal.roles),
            created_by=principal.subject_id,
            expires_at=None,
        )

    async def add_for(
        self, admin: Principal, key: PublicKey, name: str, *, subject_id: str, role: str, expires_in_s: int
    ) -> SshKeyRecord:
        """Register *key* for *subject_id* in the tenant of *admin*."""
        return await self._add(
            key,
            name,
            subject_id=subject_id,
            tenant_id=admin.tenant_id,
            role=lower_role(role, highest_role(admin.roles)),
            created_by=admin.subject_id,
            expires_at=self.clock() + expires_in_s,
        )

    async def _add(self, key: PublicKey, name: str, *, expires_at: float | None, **owner: Any) -> SshKeyRecord:
        now = self.clock()
        record = SshKeyRecord(
            fingerprint=key.fingerprint,
            public_key=key.text,
            key_type=key.key_type,
            name=name,
            created_at=now,
            last_seen_at=now,
            expires_at=expires_at,
            **owner,
        )
        async with self._store(change=True) as store:
            if await store.get_ssh_key(record.fingerprint) is not None:
                raise SshKeyTakenError
            if len(await store.list_ssh_keys(record.tenant_id, record.subject_id)) >= MAX_KEYS_PER_SUBJECT:
                raise TooManySshKeysError(f"at most {MAX_KEYS_PER_SUBJECT} keys for one person")
            if await store.count_ssh_keys() >= MAX_KEYS:
                raise TooManySshKeysError("this server has no room for another key")
            await store.add_ssh_key(record)
        return record

    async def list_for(self, principal: Principal, *, as_admin: bool = False) -> list[SshKeyRecord]:
        """The person's own keys or, *as_admin*, all that they answer for: their tenant's, or everybody's."""
        async with self._store(change=False) as store:
            if not as_admin:
                return await store.list_ssh_keys(principal.tenant_id, principal.subject_id)
            if principal.tenant_id is None:
                return await store.list_every_ssh_key()
            return await store.list_ssh_keys(principal.tenant_id)

    async def remove(self, fingerprint: str, principal: Principal, *, as_admin: bool) -> SshKeyRecord | None:
        """Remove a key that is *principal*'s own or, *as_admin*, one that they answer for; None if there is none."""
        async with self._store(change=True) as store:
            record = await store.get_ssh_key(fingerprint)
            if record is None:
                return None
            own = (record.tenant_id, record.subject_id) == (principal.tenant_id, principal.subject_id)
            if not own and not (as_admin and principal.tenant_id in (None, record.tenant_id)):
                return None
            await store.delete_ssh_key(fingerprint)
            return record

    async def look_up(self, fingerprint: str, *, use: bool = False) -> tuple[SshKeyRecord | None, str | None]:
        """The key, and why it opens nothing if so. With *use* it is written down that it was used."""
        async with self._store(change=use) as store:
            record = await store.get_ssh_key(fingerprint)
            refused = self.why_refused(record)
            if use and record is not None and refused is None:
                record = replace(record, last_used_at=self.clock())
                await store.update_ssh_key(record)
            return record, refused

    async def look_up_all(self, fingerprints: Iterable[str]) -> dict[str, SshKeyRecord | None]:
        async with self._store(change=False) as store:
            return {fingerprint: await store.get_ssh_key(fingerprint) for fingerprint in fingerprints}

    async def signed_in(self, principal: Principal) -> None:
        """Let the keys of *principal* follow the person.

        A key that an admin gave somebody is only ever lowered to their role: it
        says what the admin allowed, and the person's rise does not widen it.
        """
        if not is_ordinary_sign_in(principal):
            return
        who = (principal.tenant_id, principal.subject_id)
        role, now = highest_role(principal.roles), self.clock()
        last = self._seen.get(who)
        if last is not None and last[0] == role and now < last[1] + _SEEN_EVERY_S:
            return
        async with self._store(change=True) as store:
            for record in await store.list_ssh_keys(*who):
                own = record.expires_at is None
                updated = role if own else lower_role(role, record.role)
                await store.update_ssh_key(replace(record, role=updated, last_seen_at=now))
        self._seen[who] = (role, now)
        self._seen.move_to_end(who)
        if len(self._seen) > _SEEN_MAX:
            self._seen.popitem(last=False)
