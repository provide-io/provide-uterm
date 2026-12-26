#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Refuses what a web page asks that has no business with the manager.

The manager starts and ends processes. A page of another site needs no answer
to do harm with a request, and a browser sends one to this machine for any page
there is. CORS only keeps the answer from the page, and a WebSocket not even
that, so such a request is refused before anything happens.
"""

from __future__ import annotations

import re
from typing import TYPE_CHECKING

from fastapi.responses import JSONResponse
from provide.telemetry import get_logger

from provide.uterm.manager.auth import _is_loopback_bind

if TYPE_CHECKING:
    from collections.abc import Iterable

    from starlette.types import ASGIApp, Receive, Scope, Send

logger = get_logger(__name__)

_HTTPS_SCHEMES = frozenset({"https", "wss"})
#: ``name``, ``name:port``, ``[address]`` or ``[address]:port``.
_HOST_RE = re.compile(r"(?:\[(?P<address>[^\]]*)\]|(?P<name>[^:]*))(?::\d*)?")


def _normalized(origin: str) -> str:
    """An origin as two are compared: no slash at its end, and no case."""
    return origin.rstrip("/").lower()


def _is_this_machine(host: str) -> bool:
    """Whether a ``Host`` header names this machine, and no name that is only pointed at it."""
    match = _HOST_RE.fullmatch(host)
    return match is not None and _is_loopback_bind(match["address"] or match["name"])


class ForeignPageGate:
    """ASGI middleware that lets through what no page of a foreign site sent.

    Parameters
    ----------
    app:
        The inner ASGI application.
    allowed_origins:
        The sites whose pages may use the manager, besides its own.
    only_this_machine:
        Whether a request has to be for a name of this machine. Without a token,
        being on this machine is all that lets somebody in, and a site whose name
        is pointed at this machine has its pages ask from it.
    """

    def __init__(self, app: ASGIApp, *, allowed_origins: Iterable[str], only_this_machine: bool) -> None:
        self._app = app
        self._allowed = frozenset(_normalized(origin) for origin in allowed_origins)
        self._only_this_machine = only_this_machine

    def _refusal(self, scope: Scope) -> str | None:
        """What is wrong with a request, or ``None``."""
        origins = [value.decode("latin-1") for name, value in scope["headers"] if name == b"origin"]
        host = next((value.decode("latin-1").strip() for name, value in scope["headers"] if name == b"host"), "")
        own = f"{'https' if scope.get('scheme') in _HTTPS_SCHEMES else 'http'}://{_normalized(host)}"
        if any(_normalized(origin) not in {own, *self._allowed} for origin in origins):
            return "origin not allowed"
        if self._only_this_machine and not _is_this_machine(host):
            return "host not allowed"
        return None

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        refusal = self._refusal(scope) if scope["type"] in ("http", "websocket") else None
        if refusal is None:
            await self._app(scope, receive, send)
            return
        logger.warning("foreign_page_refused", reason=refusal, path=scope["path"])
        if scope["type"] == "websocket":
            # Not accepted yet: the peer sees the 403 of a failed handshake.
            await send({"type": "websocket.close", "code": 4403, "reason": refusal})
        else:
            await JSONResponse({"error": refusal}, status_code=403)(scope, receive, send)
