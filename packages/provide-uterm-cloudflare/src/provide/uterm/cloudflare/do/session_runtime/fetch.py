#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""HTTP/WebSocket dispatch for SessionRuntime.

Houses ``fetch()``, ``_fetch_impl()``, and the ``_lazy_init_worker_id`` helper.
The fetch path resolves auth, performs WS upgrades, and routes HTTP requests
into the API layer.
"""

from __future__ import annotations

import json
import logging
import time
from typing import TYPE_CHECKING, Any, cast

from provide.telemetry import get_tracer
from provide.uterm.cloudflare._invitations import unseal
from provide.uterm.cloudflare._session_ids import is_a_shell, path_of
from provide.uterm.cloudflare.auth.visitor import NOBODY, SIGNED_OUT, Visitor
from provide.uterm.same_secret import same_secret

from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from provide.uterm.cloudflare.api._cross_site import is_cross_site
    from provide.uterm.cloudflare.api.http_routes import route_http
    from provide.uterm.cloudflare.api.http_routes._session import delete_session, make_room
    from provide.uterm.cloudflare.auth.jwt import extract_bearer_or_cookie
    from provide.uterm.cloudflare.auth.visitor import End, Rights
    from provide.uterm.cloudflare.cf_types import Response
    from provide.uterm.cloudflare.contracts import RuntimeProtocol
    from provide.uterm.cloudflare.state.registry import is_described, is_of_another
else:
    try:
        from provide.uterm.cloudflare.api._cross_site import is_cross_site
        from provide.uterm.cloudflare.api.http_routes import route_http
        from provide.uterm.cloudflare.api.http_routes._session import delete_session, make_room
        from provide.uterm.cloudflare.auth.jwt import extract_bearer_or_cookie
        from provide.uterm.cloudflare.cf_types import Response
        from provide.uterm.cloudflare.state.registry import is_described, is_of_another
    except Exception:  # pragma: no cover
        from api._cross_site import is_cross_site  # type: ignore[import-not-found,no-redef]
        from api.http_routes import route_http  # type: ignore[import-not-found,no-redef]
        from api.http_routes._session import delete_session, make_room  # type: ignore[import-not-found,no-redef]
        from auth.jwt import extract_bearer_or_cookie  # type: ignore[import-not-found,no-redef]
        from cf_types import Response  # type: ignore[import-not-found]
        from state.registry import is_described, is_of_another  # type: ignore[import-not-found,no-redef]

logger = logging.getLogger(__name__)
tracer = get_tracer(__name__)

_INVITE_REDEEM_PREFIX = "/_internal/tunnel-invite/"
_INVITE_REDEEM_HEADER = "X-Provide-Uterm-Internal"
_INVITE_REDEEM_PROVENANCE = "worker-invite-redemption-v1"
_INTERNAL_REQUESTS = frozenset({"redeem", "credentials", "delete", "login"})


class _FetchMixin:
    """Mixin providing the DO fetch dispatch and WS upgrade for SessionRuntime."""

    if TYPE_CHECKING:
        worker_id: str
        config: Any
        env: Any
        ctx: Any
        store: Any
        _deleted_at: float | None
        _tunnel_worker_token_hash: str | None
        _entry_lock: Any
        _credentials_at: float
        _registry_unreadable: bool
        _entry_due_at: float
        _meta_stored: bool
        _runtime_activation_recorded: bool
        meta: dict[str, Any]

        # Methods from other mixins
        async def _ensure_entry(self) -> None: ...
        async def _read_entry(self) -> dict[str, Any] | None: ...
        def _learn_credentials(self, entry: dict[str, Any]) -> None: ...
        def report_later(self) -> None: ...
        def _learn_what_it_is(self, entry: dict[str, Any]) -> None: ...
        def _store_what_it_is(self) -> None: ...
        def _admit(self) -> None: ...
        async def catch_up_shell(self) -> None: ...
        async def join(
            self,
            ws: Any,
            role: str,
            browser_role: str,
            visitor: Visitor = NOBODY,
            *,
            is_tunnel: bool = False,
            only_watches: bool = False,
        ) -> bool: ...
        async def visitor_of(self, request: Any) -> Visitor: ...
        def rights_of(self, visitor: Visitor) -> Rights: ...
        def end_of(self, visitor: Visitor | None, role: str, *, only_watches: bool = False) -> End | None: ...
        async def end_without_right(self) -> None: ...
        async def resolve_principal(self, request: Any) -> tuple[Any, Response | None]: ...
        def is_the_agent(self, token: str, request: Any) -> bool: ...
        async def may_use_a_shell(self, request: Any) -> bool: ...
        def _restore_state(self) -> None: ...

    async def _redeem_tunnel_invite(self, request: Any) -> Response:
        """Atomically consume an invite from this session's Durable Object."""
        try:
            raw_body = await request.text()
            invite = loads(str(raw_body)).get("invite")
        except Exception:
            invite = None
        if not isinstance(invite, str) or not invite:
            return Response.json({"error": "not_found"}, status=404)

        async with self._entry_lock:
            persisted = self.store.load_tunnel_invite_state(self.worker_id) or {}
            consumed = persisted.get("_consumed_invite_hashes", {})
            consumed_hashes = consumed if isinstance(consumed, dict) else {}
            # KV remains the current session source for revokes and rotations;
            # SQLite only remembers consumed invite digests, so an eventually
            # consistent KV read cannot resurrect a redeemed invite.
            session = await self._read_entry()
            if not session:
                return Response.json({"error": "not_found"}, status=404)

            now = time.time()
            if session.get("revoked"):
                return Response.json({"error": "not_found"}, status=404)
            expires_at = session.get("expires_at")
            if isinstance(expires_at, (int, float)) and now > float(expires_at):
                return Response.json({"error": "not_found"}, status=404)

            matched: tuple[str, str, str] | None = None
            from provide.uterm.tunnel.token_hash import verify_token

            for role, name in (("operator", "control"), ("viewer", "share")):
                invite_hash = str(session.get(f"{name}_invite_hash") or "")
                invite_expires = session.get(f"{name}_invite_expires_at")
                if consumed_hashes.get(role) == invite_hash or not verify_token(invite, invite_hash):
                    continue
                if isinstance(invite_expires, (int, float)) and now > float(invite_expires):
                    continue
                token = unseal(str(session.get(f"{name}_invite_token") or ""), invite)
                if verify_token(token, str(session.get(f"{name}_token_hash") or "")):
                    page = "operator" if role == "operator" else str(session.get("share_page") or "session")
                    matched = (page, role, token)
                    consumed_hashes[role] = invite_hash
                    break

            if matched is None:
                return Response.json({"error": "not_found"}, status=404)
            # SQLite is authoritative and must be updated before returning
            # a capability. Do not write this older KV snapshot back: a
            # concurrent revoke/rotate may have changed KV after our read.
            self.store.save_tunnel_invite_state(
                self.worker_id,
                {**persisted, "_consumed_invite_hashes": consumed_hashes},
            )
            page, role, token = matched
            return Response.json({"page": page, "role": role, "token": token})

    async def _take_other_credentials(self, request: Any) -> Response:
        """Forget the tunnel's tokens, and end what they opened: the Worker is about to write others, or none.

        The registry may go on for a minute to show what was there before. An
        entry from before this moment is worth nothing from now on, neither to
        this runtime nor to one that is started later. What the runtime itself is
        writing there arrives before the answer does, and so before what the
        Worker writes. That may say of the session what is not so any more, which
        the alarm puts right.
        """
        try:
            credentials_at = float(loads(str(await request.text()))["credentials_at"])
        except (KeyError, TypeError, ValueError):
            return Response.json({"error": "not_found"}, status=404)
        async with self._entry_lock:
            persisted = self.store.load_tunnel_invite_state(self.worker_id) or {}
            self._credentials_at = max(self._credentials_at, credentials_at)
            self.store.save_tunnel_invite_state(self.worker_id, {**persisted, "_credentials_at": self._credentials_at})
        self._learn_credentials({})
        self._registry_unreadable = False
        await self.end_without_right()
        self._entry_due_at = 0.0
        self.report_later()
        return Response.json({"ok": True})

    async def _take_login(self, request: Any) -> Response:
        """Learn from the Worker what the login is that is about to have this id.

        The id says who logged in and where, so a login of another tenant may
        have had it, or one whose session somebody deleted. That one ended, and
        nothing of it is left for the next. The registry would tell of it too
        late: whoever still watches the old one would see the new. Nothing but a
        login brings a session back that was deleted.
        """
        entry = loads(str(await request.text()))
        ended = self._deleted_at is not None or is_of_another(entry, self.meta)
        if ended:
            await make_room(cast("RuntimeProtocol", self))
        if ended or not is_described(self.meta):
            self._learn_what_it_is(entry)
            self._deleted_at = None
            self._meta_stored = self._runtime_activation_recorded = False
            self._store_what_it_is()
        return Response.json({"ok": True})

    def _lazy_init_worker_id(self, request: Any) -> None:
        """Update worker_id from the request URL when ctx.id.name() returned 'default'.

        Called at the start of fetch() so KV writes and state operations use
        the real worker_id extracted from the URL path.
        """
        if self.worker_id != "default":
            return
        try:
            path = path_of(request)
        except Exception:
            return
        if path.startswith(_INVITE_REDEEM_PREFIX):
            parts = path.split("/")
            if len(parts) == 5 and parts[4] in _INTERNAL_REQUESTS:
                session_id = parts[3]
                if session_id:
                    self.worker_id = session_id
                    self._restore_state()
                    return
        for prefix in ("/ws/worker/", "/ws/browser/", "/ws/raw/", "/tunnel/", "/worker/", "/api/sessions/"):
            if path.startswith(prefix):
                segment = path[len(prefix) :].split("/")[0]
                if segment:
                    self.worker_id = segment
                    self._restore_state()
                    return

    @staticmethod
    def _gone(path: str) -> Response:
        """The answer about a session that was deleted, or that is not there for the caller."""
        return Response.json({"error": "not_found", "path": path}, status=404)

    def _is_known(self) -> bool:
        """Whether there is this session, as far as its own object can say."""
        return self._deleted_at is None and self.store.stored_worker_id() is not None

    async def fetch(self, request: Any) -> Response:
        with tracer.start_as_current_span("uterm.cloudflare.fetch"):
            return await self._fetch_impl(request)

    async def _fetch_impl(self, request: Any) -> Response:
        # Resolve worker_id from URL when ctx.id.name() is unavailable (CF Python runtime bug).
        self._lazy_init_worker_id(request)
        path = path_of(request)
        headers = getattr(request, "headers", {})
        try:
            internal_provenance = headers.get(_INVITE_REDEEM_HEADER) or headers.get(_INVITE_REDEEM_HEADER.lower())
        except Exception:
            internal_provenance = None
        if path.startswith(_INVITE_REDEEM_PREFIX):
            # Only the Worker itself asks for these, when it proxies /s/{id},
            # changes a tunnel's tokens, reports a login or deletes many sessions. They are not in
            # the public route table.
            parts = path.split("/")
            session_id = parts[3] if len(parts) == 5 and parts[4] in _INTERNAL_REQUESTS else ""
            if internal_provenance != _INVITE_REDEEM_PROVENANCE or not session_id or session_id != self.worker_id:
                return Response.json({"error": "not_found"}, status=404)
            if parts[4] == "credentials":
                return await self._take_other_credentials(request)
            if parts[4] == "login":
                return await self._take_login(request)
            if parts[4] == "delete":
                if not loads(str(await request.text()))["listed"] and not self._is_known():
                    return self._gone(path)
                await delete_session(cast("RuntimeProtocol", self))
                return Response.json({"ok": True})
            return await self._redeem_tunnel_invite(request)
        if self._deleted_at is not None:
            return self._gone(path)
        await self._ensure_entry()

        # Parse URL once — reused for worker WS check and socket role routing.
        upgrade_header = str(request.headers.get("Upgrade") or "").lower()

        # Worker WS connections authenticate with a bearer token, not JWT.
        # When worker_bearer_token is None (dev/none mode), this block is
        # skipped entirely and the request falls through to _resolve_principal()
        # which permits all callers in those modes.  In JWT mode, from_env()
        # guarantees worker_bearer_token is set (ValueError otherwise).
        visitor = NOBODY
        _is_worker_ws = upgrade_header == "websocket" and path.startswith(("/ws/worker/", "/tunnel/", "/ws/raw/"))
        if _is_worker_ws and self.config.worker_bearer_token:
            token = extract_bearer_or_cookie(request)
            valid_worker_token = False
            auth_type = "none"
            if token and same_secret(token, self.config.worker_bearer_token):
                valid_worker_token = True
                auth_type = "global_bearer"
            elif token and self.is_the_agent(token, request):
                valid_worker_token = True
                auth_type = "tunnel_session"
                # Only this one can be taken back.
                visitor = Visitor(tunnel=self._tunnel_worker_token_hash)
            if not valid_worker_token:
                logger.info("tunnel_token_validated worker_id=%s valid=false", self.worker_id)
                return Response(
                    json.dumps({"error": "worker authentication required"}),
                    status=403,
                    headers={"content-type": "application/json"},
                )
            logger.info(
                "tunnel_token_validated worker_id=%s auth_type=%s",
                self.worker_id,
                auth_type,
            )
        else:
            _principal, auth_error = await self.resolve_principal(request)
            if auth_error is not None:
                return auth_error
        # Whoever connects as a worker or types raw did not say who he is.
        if is_a_shell(self.worker_id) and (_is_worker_ws or not await self.may_use_a_shell(request)):
            return Response.json({"error": "forbidden"}, status=403)
        if not _is_worker_ws:
            visitor = await self.visitor_of(request)
            if self.end_of(visitor, "viewer") is SIGNED_OUT:
                # That happened just now.
                return Response.json({"error": "authentication required"}, status=401)
            if not self.rights_of(visitor).there:
                return self._gone(path)
        await self.catch_up_shell()
        if upgrade_header == "websocket":
            from js import WebSocketPair  # type: ignore[import-not-found]  # ty:ignore[unresolved-import]

            socket_role = "browser"
            if path.startswith(("/ws/worker/", "/tunnel/")):
                socket_role = "worker"
            elif path.startswith("/ws/raw/"):
                socket_role = "raw"

            # Workers and raw sockets authenticate via bearer token, not JWT —
            # they are unconditionally admitted and assigned "admin" role.
            if socket_role in ("worker", "raw"):
                browser_role, only_watches = "admin", False
            else:
                # CSWSH defense-in-depth: the browser socket authenticates via the
                # ambient CF_Authorization cookie, and a WS upgrade is a GET that
                # bypasses the HTTP CSRF guard. Reject a cross-site WebSocket
                # handshake (see api/_cross_site.py).
                # Worker/raw sockets (bearer-auth, no Origin) take the branch above.
                if is_cross_site(request, str(request.url)):
                    return Response(
                        json.dumps({"error": "cross_site_blocked"}),
                        status=403,
                        headers={"content-type": "application/json"},
                    )
                # Nobody has waited for anything since they were judged, nor does anybody from here on.
                rights = self.rights_of(visitor)
                if not rights.reads:
                    return Response.json({"error": "forbidden"}, status=403)
                browser_role, only_watches = rights.role, rights.only_watches

            # Meanwhile the registry and the keys of the sign-in were asked.
            if self._deleted_at is not None:
                return self._gone(path)
            self._admit()
            client, server = WebSocketPair.new().object_values()
            self.ctx.acceptWebSocket(server)
            if not await self.join(
                server,
                socket_role,
                browser_role,
                visitor,
                is_tunnel=path.startswith("/tunnel/"),
                only_watches=only_watches,
            ):
                return Response(
                    json.dumps({"error": "worker replacement rejected"}),
                    status=409,
                    headers={"content-type": "application/json"},
                )
            return Response(None, status=101, web_socket=client)
        result = cast("Response", await route_http(cast("RuntimeProtocol", self), request))
        if result.status < 400:
            self._admit()
        return result
