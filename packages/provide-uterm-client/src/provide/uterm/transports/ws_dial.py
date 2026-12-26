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

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator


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


class NoRedirectConnection(ClientConnection):
    """Stop redirects at the handshake, before the opener can follow them."""

    async def handshake(self, *args: Any, **kwargs: Any) -> None:
        try:
            await super().handshake(*args, **kwargs)
        except InvalidStatus as exc:
            if 300 <= exc.response.status_code < 400:
                raise SecurityError("WebSocket upgrade redirect refused") from exc
            raise
