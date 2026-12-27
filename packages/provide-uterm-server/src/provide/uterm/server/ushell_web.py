#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``security.ushell_block_private_addresses``: where the commands of ``ushell`` may go.

The shell makes its requests itself, with the server's own reach. With the
setting on, each one, that of a redirect too, passes the guard of the webhooks
instead (``conformance/EGRESS_GUARD.md``): it goes to the addresses that were
checked, or through ``security.egress_proxy_url``.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

from provide.uterm._http_logging import private_http_request
from provide.uterm.server import _http
from provide.uterm.server.webhooks import route_to_public
from provide.uterm.shell._http import USER_AGENT, Answer, RequestError

if TYPE_CHECKING:
    from provide.uterm.server.config_schema_security import SecurityConfig
    from provide.uterm.shell._http import Send


def ushell_send(security: SecurityConfig) -> Send | None:
    """What makes the requests of ``ushell``; ``None`` when the shell goes wherever it is told."""
    if not security.ushell_block_private_addresses:
        return None
    proxy = security.egress_proxy_url

    async def send(method: str, url: str, body: str | None, max_bytes: int, timeout_s: float) -> Answer:
        route = await route_to_public(url, egress_proxy_url=proxy, allow_loopback_destinations=False)
        if route is None:
            raise RequestError("the address is internal or cannot be found (security.ushell_block_private_addresses)")
        headers = {"User-Agent": USER_AGENT, "Accept-Encoding": "identity"}
        content = None if body is None else body.encode("utf-8")
        try:
            async with (
                private_http_request(),
                _http.async_client(timeout=timeout_s, route=route) as client,
                client.stream(method, url, headers=headers, content=content, follow_redirects=False) as response,
            ):
                read = bytearray()
                async for part in response.aiter_raw():
                    read += part
                    if len(read) > max_bytes:
                        break
                location = response.headers.get("Location")
                return Answer(response.status_code, bytes(read[:max_bytes]), len(read) > max_bytes, location)
        except _http.HTTPError as exc:
            raise RequestError(_http.error_text(exc) or type(exc).__name__) from None

    return send
