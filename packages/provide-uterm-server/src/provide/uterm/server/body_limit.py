#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Refuses a request whose body is too long, before anything is made of it."""

from __future__ import annotations

import asyncio
import contextlib
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from starlette.types import ASGIApp, Message, Receive, Scope, Send

#: The longest body of a request, in bytes. No route takes more; one that has to
#: is let through here by its name.
MAX_BODY_BYTES = 2 * 1024 * 1024

#: How long whoever sends a longer one may go on, in seconds. A connection that
#: is closed with something unread in it may take the answer with it.
LINGER_S = 1.0

_REFUSAL = b'{"detail":"request body too large"}'


class RequestBodyLimit:
    """Hands on a request once all of its body is here, if that is no longer than ``MAX_BODY_BYTES``.

    ASGI middleware and not a check in the routes, which read their bodies in
    several ways. The body is waited for and not only counted on its way: a
    route that has it cut off may take what it got for the whole, or for none.
    """

    def __init__(self, app: ASGIApp) -> None:
        self._app = app

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope["type"] != "http":
            await self._app(scope, receive, send)
            return
        whole = None if _declared(scope) > MAX_BODY_BYTES else await _read(receive)
        if whole is None:
            await _refuse(receive, send)
            return
        waiting = [whole]

        async def receive_whole() -> Message:
            return waiting.pop() if waiting else await receive()

        await self._app(scope, receive_whole, send)


async def _refuse(receive: Receive, send: Send) -> None:
    headers = [
        (b"content-type", b"application/json"),
        (b"content-length", str(len(_REFUSAL)).encode()),
        (b"connection", b"close"),
    ]
    await send({"type": "http.response.start", "status": 413, "headers": headers})
    await send({"type": "http.response.body", "body": _REFUSAL, "more_body": True})
    with contextlib.suppress(TimeoutError):
        async with asyncio.timeout(LINGER_S):
            while (await receive()).get("more_body", False):
                pass
    await send({"type": "http.response.body"})


def _declared(scope: Scope) -> int:
    """How long the request says its body is, or 0."""
    lengths = [int(value) for name, value in scope["headers"] if name == b"content-length" and value.isdigit()]
    return max(lengths, default=0)


async def _read(receive: Receive) -> Message | None:
    """The body in one message, ``None`` if it is too long, or that the client went before its end."""
    body = bytearray()
    while True:
        message = await receive()
        if message["type"] != "http.request":
            return message
        body += message.get("body", b"")
        if len(body) > MAX_BODY_BYTES:
            return None
        if not message.get("more_body", False):
            return {"type": "http.request", "body": bytes(body), "more_body": False}
