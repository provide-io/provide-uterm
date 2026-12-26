#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""Authentication mixin for SessionRuntime.

Provides JWT decode, share-token validation, and per-request role/subject
resolution helpers used by the Durable Object's ``fetch`` and route
handlers.
"""

from __future__ import annotations

import json
import logging
import time
from typing import TYPE_CHECKING, Any

from provide.uterm.cloudflare._session_ids import is_a_shell
from provide.uterm.cloudflare.auth import access

from provide.uterm.identity import identity_of

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.cloudflare.auth.jwt import (
        JwtValidationError,
        decode_jwt,
        extract_bearer_or_cookie,
    )
    from provide.uterm.cloudflare.cf_types import Response
else:
    try:
        from provide.uterm.cloudflare.auth.jwt import (
            JwtValidationError,
            decode_jwt,
            extract_bearer_or_cookie,
        )
        from provide.uterm.cloudflare.cf_types import Response
    except Exception:  # pragma: no cover
        from auth.jwt import (  # type: ignore[import-not-found,no-redef]
            JwtValidationError,
            decode_jwt,
            extract_bearer_or_cookie,
        )
        from cf_types import Response  # type: ignore[import-not-found]

logger = logging.getLogger(__name__)


class _AuthMixin:
    """Mixin providing JWT/share-token authentication helpers for SessionRuntime."""

    def _share_role_for_request(self, request: object) -> str | None:
        if is_a_shell(self.worker_id):  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return None
        token = None
        try:
            from http.cookies import SimpleCookie

            cookie_header = str(request.headers.get("cookie") or request.headers.get("Cookie") or "")  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            cookies = SimpleCookie(cookie_header)
            cookie_key = f"uterm_tunnel_{self.worker_id}"  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            if cookie_key in cookies:
                token = cookies[cookie_key].value
        except Exception:
            # Cookie header missing or malformed: fall through to the no-token rejection below.
            pass
        if not token:
            return None

        # Constant-time hash compare; the DO holds digests, not plain tokens.
        from provide.uterm.tunnel.token_hash import verify_token

        role: str | None = None
        if self._control_token_hash and verify_token(token, self._control_token_hash):  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            role = "admin"
        elif self._share_token_hash and verify_token(token, self._share_token_hash):  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            role = "viewer"

        return role if role is not None and self._takes_tokens_from(request) else None

    def is_the_agent(self, token: str, request: object) -> bool:
        """Whether whoever comes with *token* is the agent of this tunnel."""
        # Constant-time hash compare against the stored BLAKE2b digest.
        from provide.uterm.tunnel.token_hash import verify_token

        known = self._tunnel_worker_token_hash  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        return bool(known) and verify_token(token, known) and self._takes_tokens_from(request)

    def _takes_tokens_from(self, request: object) -> bool:
        """Whether the tunnel's tokens are good for this caller, whichever of them it is.

        They run out all at once, ``ttl_s`` after they were issued. Where
        ``TUNNEL_IP_BINDING`` is on, they are good only from the address that
        asked for them.
        """
        expires_at = self._session_expires_at  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        if expires_at is not None and time.time() > expires_at:
            return False
        issued_ip = self._issued_ip  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        if not issued_ip or not self.config.tunnel_ip_binding:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return True
        try:
            client_ip = request.headers.get("CF-Connecting-IP")  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        except Exception:
            # Nobody knows where they are, which is not where the tokens are for.
            return False
        return bool(str(client_ip or "") == issued_ip)

    # ------------------------------------------------------------------
    # Auth helpers
    # ------------------------------------------------------------------

    def _extract_token(self, request: object) -> str | None:
        """Extract a token from Authorization header or CF_Authorization cookie."""
        token = extract_bearer_or_cookie(request)
        if token:
            return token
        return None

    async def resolve_principal(self, request: object) -> tuple[Any, Response | None]:
        """Validate JWT auth.

        Returns ``(principal, None)`` when auth succeeds or is not required
        (``none``/``dev`` mode), or ``(None, error_response)`` on failure.
        """
        if self.config.jwt.mode in {"none", "dev"}:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return None, None
        share_role = self._share_role_for_request(request)
        if share_role is not None:
            return None, None
        token = self._extract_token(request)
        if not token:
            return None, Response(
                json.dumps({"error": "authentication required"}, ensure_ascii=True),
                status=401,
                headers={"content-type": "application/json"},
            )
        try:
            principal = await decode_jwt(token, self.config.jwt)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return principal, None
        except JwtValidationError as exc:
            return None, Response(
                json.dumps({"error": "invalid token", "detail": str(exc)}, ensure_ascii=True),
                status=401,
                headers={"content-type": "application/json"},
            )

    async def _resolve_principal(self, request: object) -> tuple[Any, Response | None]:
        """Backward-compatible alias for older tests/callers."""
        return await self.resolve_principal(request)

    async def browser_role_for_request(self, request: object) -> str:
        """Return the caller's role string based on JWT, ownership, or auth mode.

        Returns ``"admin"`` in ``none``/``dev`` mode (open access). In ``jwt`` mode,
        decodes the token and returns ``"admin"``, ``"operator"``, or ``"viewer"``.
        Owners of a private session are elevated to ``"operator"`` when their
        JWT role is lower — matching the hosted FastAPI server's
        ``resolve_browser_role``.  Without this elevation an owner with a
        ``viewer``-role JWT could read their session via the visibility check
        but would get 403 on every mutation route (mode/hijack/…).
        Falls back to ``"viewer"`` if the token is missing or invalid (the token
        was already validated in ``fetch()``; this is only for role extraction).
        Who holds a tunnel's link besides has the higher role of the two, as on the
        hosted server. Whoever is not of the session's tenant is a viewer.
        """
        if self.config.jwt.mode in {"none", "dev"}:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return "admin"
        by_link = self._share_role_for_request(request)
        if by_link == "admin":
            return by_link
        try:
            by_sign_in = self._role_of(await self._who_signed_in(request))
        except Exception as exc:
            if by_link is None:
                raise
            # The link was good before he signed in, and is no worse now.
            logger.warning("sign-in beside a link not verified worker_id=%s: %s", self.worker_id, exc)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return by_link
        # What is left is the link of a viewer, and everybody is one at least.
        return by_sign_in

    def _role_of(self, principal: Any) -> str:
        """The role on this session of whoever signed in, or of nobody."""
        if principal is None:
            return "viewer"
        return access.role_on(principal, self.meta, self.worker_id)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]

    async def is_there_for(self, request: object) -> bool:
        """Whether to answer the caller as somebody whom the session is there for.

        Everybody else gets the answer for an id that there is not: people of
        another tenant, and whoever asks for one that nobody described.
        """
        return await self._may_by_link_or(access.is_there_for, request)

    async def is_of_the_tenant(self, request: object) -> bool:
        """Whether the caller is of the session's tenant or holds a link to it, and does not only watch a public one."""
        return await self._may_by_link_or(access.belongs, request)

    async def _may_by_link_or(self, may: Callable[[Any, access.Thing, str], bool], request: object) -> bool:
        if self.config.jwt.mode in {"none", "dev"} or self._share_role_for_request(request) is not None:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return True
        principal = await self._who_signed_in(request)
        return principal is not None and may(principal, self.meta, self.worker_id)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]

    async def may_read_session(self, request: object, role: str) -> bool:
        """Whether somebody with this role on the session may watch it.

        Everybody may a public one. Otherwise it takes an admin, the owner, a
        guest with a link to this very session, or an operator where the
        session is open to them. One that nobody described is private and has
        no owner.
        """
        visibility = str(self.meta.get("visibility") or "private")  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        if visibility == "public" or role == "admin" or (visibility == "operator" and role == "operator"):
            return True
        if self._share_role_for_request(request) is not None:
            return True
        principal = await self._who_signed_in(request)
        return principal is not None and access.owns(principal, self.meta)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]

    async def may_manage_session(self, request: object) -> bool:
        """Whether the caller may say what becomes of the session and its output.

        Its owner may and an admin of it, by who they are. A link
        to the session counts for nothing here, neither for its holder nor
        against him: a control link is for the terminal.
        """
        principal = await self._who_signed_in(request)
        return principal is not None and access.may_manage(principal, self.meta, self.worker_id)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]

    async def may_use_a_shell(self, request: object) -> bool:
        """Whether the caller is an admin of the whole deployment, which is what a shell reaches."""
        if self.config.jwt.mode in {"none", "dev"}:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return True
        principal = await self._who_signed_in(request)
        return principal is not None and access.runs_the_deployment(principal)

    async def _who_signed_in(self, request: object) -> Any:
        """The principal of the caller's own token, or ``None``.

        That the keys cannot be fetched is raised, so that the caller gets a
        5xx and is not taken for somebody who did not sign in.
        """
        token = self._extract_token(request)
        if not token:
            return None
        try:
            return await decode_jwt(token, self.config.jwt)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        except JwtValidationError:
            return None

    async def identity_for_request(self, request: object) -> str | None:
        """Who the caller is among the people of every tenant, or ``None`` in open-access modes.

        It is whom a hijack is held by.
        """
        if self.config.jwt.mode in {"none", "dev"}:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            return None
        return identity_of(await self._who_signed_in(request))
