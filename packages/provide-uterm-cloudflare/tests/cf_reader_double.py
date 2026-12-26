#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The part of a runtime's double that decides who may watch, which is the real one."""

from __future__ import annotations

from provide.uterm.cloudflare.auth.visitor import Visitor
from provide.uterm.cloudflare.do.session_runtime.auth import _AuthMixin

from provide.uterm.server.bridge.identity import Principal


class Comer:
    """Somebody whose right to what they have open nobody takes back, in a session that is no shell."""

    _ushell = None
    _worker_generation: str | None = None

    async def visitor_of(self, request: object) -> Visitor:
        who = getattr(self, "_who_signed_in", None)
        return Visitor(None if who is None else await who(request))

    def end_of(self, _visitor: Visitor, _role: str) -> None:
        return None

    def remember_holder(self, _hijack_id: str, _visitor: Visitor) -> None:
        return None

    def carry_over(self, _visitor: Visitor) -> None:
        return None

    async def end_without_right(self) -> None:
        return None


class Reader(Comer):
    """Somebody without a name and without a link, unless the double says otherwise."""

    meta: dict[str, object]
    may_read_session = _AuthMixin.may_read_session

    async def browser_role_for_request(self, _request: object) -> str:
        return "viewer"

    def _share_role_for_request(self, _request: object) -> str | None:
        return None

    async def _who_signed_in(self, request: object) -> Principal | None:
        subject = await self.identity_for_request(request)
        return None if subject is None else Principal(subject)

    async def is_of_the_tenant(self, _request: object) -> bool:
        return True

    async def may_manage_session(self, request: object) -> bool:
        """As the real one, for a caller who has no link."""
        subject = await self.identity_for_request(request)
        owns = subject is not None and subject == self.meta.get("owner")
        return owns or await self.browser_role_for_request(request) == "admin"

    async def identity_for_request(self, _request: object) -> str | None:
        return None
