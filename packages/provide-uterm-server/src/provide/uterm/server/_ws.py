#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Opens the WebSocket to an endpoint another server named; the counterpart of ``_http.send_checked``."""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any
from urllib.parse import urlsplit

import websockets

from provide.uterm.server.egress import assert_webhook_target_allowed
from provide.uterm.transports.ws_dial import NoRedirectConnection, unquoted

if TYPE_CHECKING:
    from websockets.asyncio.client import ClientConnection

# From the name lookup to the end of the handshake.
_CONNECT_TIMEOUT_S = 10.0


def _proxy_at(proxy: str, address: str) -> str:
    """The URL of *proxy*, dialled at *address* rather than at what its name resolves to now."""
    parts = urlsplit(proxy)
    userinfo, at, _host = parts.netloc.rpartition("@")
    if at and ":" not in userinfo:
        userinfo += ":"  # websockets wants a password, if an empty one
    host = f"[{address}]" if ":" in address else address
    return f"{parts.scheme}://{userinfo}{at}{host}:{parts.port}"


async def connect_checked(url: str, *, egress_proxy_url: str | None = None, **kwargs: Any) -> ClientConnection:
    """Open a WebSocket to *url* at the addresses the egress guard checked, or through the operator's proxy.

    No proxy is taken from the environment, and a redirect is refused: it leads
    to an address nobody checked. Raises ``EgressBlockedError`` for a target
    that is not allowed, and ``OSError`` if none of the addresses accepts.
    """
    async with asyncio.timeout(_CONNECT_TIMEOUT_S), unquoted(url):
        route = await assert_webhook_target_allowed(url, egress_proxy_url=egress_proxy_url)
        kwargs["create_connection"] = NoRedirectConnection
        refused = OSError("no address to dial")
        for address in route.addresses:
            way: dict[str, Any] = {}
            if route.proxy is None:
                way.update(host=address, proxy=None)
            else:
                way.update(proxy=_proxy_at(route.proxy, address))
                if route.proxy.startswith("https:"):
                    way.update(proxy_server_hostname=urlsplit(route.proxy).hostname)
            try:
                return await websockets.connect(url, **way, **kwargs)
            except OSError as exc:
                refused = exc
        raise refused
