#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""One-time loopback login tickets for browser authentication.

Provides a bounded, short-TTL, single-use in-memory ticket store and
loopback-only exchange endpoints (``GET /app/?ticket=<t>`` and
``GET /auth/ticket?ticket=<t>``) that swap a ticket for an ``HttpOnly;
SameSite=Strict; Path=/`` auth cookie and redirect ``303`` to ``/app/``
so the ticket never lingers in browser history.
"""

from __future__ import annotations

import hmac
import ipaddress
import secrets
import threading
import time
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any
from urllib.parse import parse_qs

from fastapi import HTTPException, Request, status
from fastapi.responses import JSONResponse, RedirectResponse

from provide.uterm.server.auth import extract_bearer_token, resolve_http_principal
from provide.uterm.server.config_schema import mount_prefix

if TYPE_CHECKING:
    from collections.abc import Callable

    from fastapi import FastAPI
    from starlette.types import ASGIApp, Receive, Scope, Send

    from provide.uterm.server.models import ServerConfig

DEFAULT_TICKET_TTL_S: float = 120.0
DEFAULT_MAX_TICKETS: int = 256


@dataclass(slots=True)
class _TicketEntry:
    token: str
    expires_at: float


class LoginTicketStore:
    """Thread-safe, bounded, single-use in-memory login ticket store."""

    def __init__(
        self,
        *,
        ttl_s: float = DEFAULT_TICKET_TTL_S,
        max_entries: int = DEFAULT_MAX_TICKETS,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        if ttl_s <= 0:
            raise ValueError("ttl_s must be positive")
        if max_entries < 1:
            raise ValueError("max_entries must be >= 1")
        self._ttl_s = float(ttl_s)
        self._max_entries = int(max_entries)
        self._clock = clock
        self._lock = threading.Lock()
        self._entries: dict[str, _TicketEntry] = {}

    @property
    def ttl_s(self) -> float:
        return self._ttl_s

    def __len__(self) -> int:
        with self._lock:
            self._purge_expired_locked(self._clock())
            return len(self._entries)

    def _purge_expired_locked(self, now: float) -> None:
        expired = [key for key, entry in self._entries.items() if entry.expires_at <= now]
        for key in expired:
            del self._entries[key]

    def issue(self, token: str) -> str:
        """Issue a fresh single-use ticket bound to ``token``."""
        clean = str(token).strip()
        if not clean:
            raise ValueError("token must be non-empty")
        now = self._clock()
        ticket = secrets.token_urlsafe(32)
        with self._lock:
            self._purge_expired_locked(now)
            while len(self._entries) >= self._max_entries:
                oldest = next(iter(self._entries))
                del self._entries[oldest]
            self._entries[ticket] = _TicketEntry(token=clean, expires_at=now + self._ttl_s)
        return ticket

    def consume(self, candidate: str) -> str | None:
        """Atomically validate (constant-time) and consume ``candidate``."""
        clean = str(candidate or "").strip()
        if not clean:
            return None
        now = self._clock()
        with self._lock:
            self._purge_expired_locked(now)
            matched_key: str | None = None
            for stored_key in self._entries:
                if hmac.compare_digest(stored_key, clean):
                    matched_key = stored_key
            if matched_key is None:
                return None
            entry = self._entries.pop(matched_key)
            return entry.token


def is_loopback_peer(host: str | None) -> bool:
    """Return True iff ``host`` is a loopback IP address (or ``localhost``)."""
    text = str(host or "").strip().lower()
    if not text:
        return False
    if text == "localhost":
        return True
    try:
        addr = ipaddress.ip_address(text)
    except ValueError:
        return False
    if addr.is_loopback:
        return True
    mapped = getattr(addr, "ipv4_mapped", None)
    return bool(mapped is not None and mapped.is_loopback)


def is_loopback_request(request: Request) -> bool:
    """True iff the direct TCP peer is loopback and no forwarding headers are set."""
    if request.headers.get("x-forwarded-for") or request.headers.get("forwarded"):
        return False
    client = request.client
    host = client.host if client is not None else None
    return is_loopback_peer(host)


def _exchange_ticket_response(
    request: Request,
    ticket: str,
    *,
    store: LoginTicketStore,
    config: ServerConfig,
) -> RedirectResponse | JSONResponse:
    if not is_loopback_request(request):
        return JSONResponse({"detail": "forbidden"}, status_code=status.HTTP_403_FORBIDDEN)
    token = store.consume(ticket)
    if token is None:
        return JSONResponse({"detail": "invalid or expired ticket"}, status_code=status.HTTP_401_UNAUTHORIZED)
    prefix = mount_prefix(config.ui.app_path)
    target = f"{prefix}/" if prefix else "/"
    response = RedirectResponse(url=target, status_code=status.HTTP_303_SEE_OTHER)
    response.set_cookie(
        key=config.auth.token_cookie,
        value=token,
        httponly=True,
        samesite="strict",
        path="/",
        secure=request.url.scheme == "https",
    )
    return response


class _LoopbackTicketMiddleware:
    """Intercept ``GET {app_path}/?ticket=...`` before route auth runs."""

    def __init__(self, app: ASGIApp, *, store: LoginTicketStore, config: ServerConfig) -> None:
        self._app = app
        self._store = store
        self._config = config
        prefix = mount_prefix(config.ui.app_path)
        self._match_paths = frozenset({prefix or "/", f"{prefix}/"})

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope.get("type") == "http" and scope.get("method") == "GET":
            path = str(scope.get("path", ""))
            raw_qs = bytes(scope.get("query_string", b"")).decode("latin-1")
            if path in self._match_paths and "ticket=" in raw_qs:
                query = parse_qs(raw_qs, keep_blank_values=True)
                if "ticket" in query:
                    ticket = query["ticket"][0]
                    request = Request(scope, receive=receive)
                    response = _exchange_ticket_response(
                        request,
                        ticket,
                        store=self._store,
                        config=self._config,
                    )
                    await response(scope, receive, send)
                    return
        await self._app(scope, receive, send)


def install_login_ticket_support(app: FastAPI, *, config: ServerConfig) -> LoginTicketStore:
    """Attach the ticket store, ``/app/?ticket=...`` middleware, and ``/auth/ticket`` routes."""
    store = LoginTicketStore()
    app.state.uterm_login_tickets = store

    app.add_middleware(_LoopbackTicketMiddleware, store=store, config=config)

    @app.get("/auth/ticket", include_in_schema=False)
    async def exchange_login_ticket(request: Request, ticket: str = "") -> Any:
        return _exchange_ticket_response(request, ticket, store=store, config=config)

    @app.post("/auth/ticket", include_in_schema=False)
    async def mint_login_ticket(request: Request) -> dict[str, Any]:
        if not is_loopback_request(request):
            raise HTTPException(status_code=status.HTTP_403_FORBIDDEN, detail="forbidden")
        token = extract_bearer_token(request.headers)
        if not token:
            raise HTTPException(status_code=status.HTTP_401_UNAUTHORIZED, detail="authentication required")
        principal = await resolve_http_principal(request, config.auth)
        if principal.subject_id == "anonymous":
            raise HTTPException(status_code=status.HTTP_401_UNAUTHORIZED, detail="authentication required")
        ticket = store.issue(token)
        prefix = mount_prefix(config.ui.app_path)
        login_path = f"{prefix}/?ticket={ticket}" if prefix else f"/?ticket={ticket}"
        return {"ticket": ticket, "url": login_path, "expires_in": int(store.ttl_s)}

    return store
