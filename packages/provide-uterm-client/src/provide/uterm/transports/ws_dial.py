#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What every WebSocket of the package is opened with: errors that keep credentials to themselves, and no redirects."""

from __future__ import annotations

from contextlib import asynccontextmanager
from typing import TYPE_CHECKING, Any
from urllib.parse import urlsplit

from provide.uterm.shown_url import MASK, shown_url
from websockets.asyncio.client import ClientConnection
from websockets.exceptions import InvalidProxy, InvalidStatus, InvalidURI, SecurityError
from websockets.sync.client import ClientConnection as SyncClientConnection

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator


DEFAULT_WS_MESSAGE_BYTES = 1 << 20
MAX_WS_MESSAGE_BYTES = 1 << 24


def message_limit(value: int) -> int:
    """Validate the receive bound before opening a socket."""
    if type(value) is not int or not 1 <= value <= MAX_WS_MESSAGE_BYTES:
        raise ValueError(f"max_message_bytes must be an integer between 1 and {MAX_WS_MESSAGE_BYTES}")
    return value


@asynccontextmanager
async def unquoted(url: str) -> AsyncGenerator[None]:
    """Open a WebSocket to *url* in here: what is wrong with it is said without quoting it.

    websockets begins such a message with the URL, or with that of the proxy the
    environment names, and Python's own names what stands in place of the port.
    """
    if not _readable(url):
        raise InvalidURI(MASK, "it cannot be read")
    try:
        yield
    except InvalidURI as exc:
        exc.uri = shown_url(exc.uri)
        exc.args = (exc.uri, exc.msg)
        raise
    except InvalidProxy as exc:
        exc.proxy = shown_url(exc.proxy)
        exc.args = (exc.proxy, exc.msg)
        raise


def _readable(url: str) -> bool:
    try:
        _ = urlsplit(url).port
    except ValueError:
        return False
    return True


def upgrade_refusal(error: Exception) -> str | None:
    """Describe an upgrade refusal using only the numeric HTTP status."""
    cause = error.__cause__ if isinstance(error, SecurityError) else error
    if not isinstance(cause, InvalidStatus):
        return None
    status = cause.response.status_code
    if type(status) is not int or not 100 <= status <= 599:
        return None
    if 300 <= status < 400:
        return f"WebSocket upgrade redirect refused: HTTP {status}"
    return f"HTTP {status}"


def _refuse_redirect(exc: InvalidStatus) -> None:
    """Say which status it was, and not where it leads: that is the other side's to choose."""
    status = exc.response.status_code
    if 300 <= status < 400:
        raise SecurityError(f"WebSocket upgrade redirect refused: HTTP {status}") from exc


class NoRedirectConnection(ClientConnection):
    """Stop redirects at the handshake, before the opener can follow them.

    websockets takes the headers along to whatever host is named, and what a
    client carries is for the one it was given.
    """

    async def handshake(self, *args: Any, **kwargs: Any) -> None:
        try:
            await super().handshake(*args, **kwargs)
        except InvalidStatus as exc:
            _refuse_redirect(exc)
            raise


class NoRedirectSyncConnection(SyncClientConnection):
    """The same for the client that runs in a thread."""

    def handshake(self, *args: Any, **kwargs: Any) -> None:
        try:
            super().handshake(*args, **kwargs)
        except InvalidStatus as exc:
            _refuse_redirect(exc)
            raise
