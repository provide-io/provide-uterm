#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The single place this package constructs outbound HTTP clients.

Every outbound call in provide-uterm-server -- webhook delivery, delegated IdP
resolution, policy decisions, node discovery, recording upload, PAM
integration -- goes through :func:`async_client` rather than instantiating a
client inline. Two reasons, one practical and one structural:

**Configuration has one home.** Timeouts, connection limits, proxy and TLS
settings, and any future retry/egress policy are set here instead of being
re-derived at a dozen call sites.

**Tests get a seam.** Client construction used to happen inside the methods
under test (``async with httpx2.AsyncClient(...)`` in the middle of
``resolve_principal``), which left no way to substitute a transport. That is
why the suite reached for respx, which patches the HTTP stack process-wide.
Routing through this factory lets a test swap in a mock transport by patching
one function -- see ``tests/helpers/http_mock.py`` -- with no global patching
and no dependency on respx's internals.

Callers should not import the underlying HTTP library directly.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

import httpx2

if TYPE_CHECKING:
    from provide.uterm.server._net import EgressRoute

__all__ = ["AsyncClient", "HTTPError", "Response", "async_client", "via"]

# Re-exported so call sites can annotate and catch without importing the HTTP
# library themselves. Keeping the import in one module is what makes swapping
# the implementation a single-file change rather than a repo-wide rename.
AsyncClient = httpx2.AsyncClient
Response = httpx2.Response
HTTPError = httpx2.HTTPError


# Request extension naming the route of that one request.
_ROUTE = "uterm_egress_route"


def via(route: EgressRoute) -> dict[str, Any]:
    """The request ``extensions`` that send one request of a pooled client along *route*."""
    return {_ROUTE: route}


class _PinnedTransport(httpx2.AsyncHTTPTransport):
    """Dials fixed addresses, whatever the request's host name resolves to now.

    Only the socket goes to the address. The ``Host`` header keeps the name, and
    so do TLS server name indication and certificate verification.

    The addresses are the request's own (see :func:`via`), else the client's.
    """

    def __init__(self, route: EgressRoute) -> None:
        super().__init__()
        self._route = route

    async def handle_async_request(self, request: httpx2.Request) -> httpx2.Response:
        """Send *request* to the first of the addresses that accepts a connection."""
        refused: httpx2.ConnectError | httpx2.ConnectTimeout = httpx2.ConnectError("no address to dial")
        route: EgressRoute = request.extensions.get(_ROUTE, self._route)
        for address in route.addresses:
            pinned = httpx2.Request(
                request.method,
                request.url.copy_with(host=address),
                headers=request.headers,
                stream=request.stream,
                extensions={**request.extensions, "sni_hostname": request.url.host},
            )
            try:
                return await super().handle_async_request(pinned)
            except (httpx2.ConnectError, httpx2.ConnectTimeout) as exc:
                refused = exc
        raise refused


def async_client(
    *, timeout: float | None = None, route: EgressRoute | None = None, **kwargs: Any
) -> httpx2.AsyncClient:
    """Build the package's outbound async HTTP client.

    Args:
        timeout: Total request timeout in seconds. ``None`` uses the library
            default rather than blocking forever.
        route: The only addresses the client may connect to, from the egress
            guard that checked the URL's host: resolving it again to connect
            could answer differently. A pooled client, whose URL is checked
            before every request, takes an empty route -- it then dials nothing
            on its own -- and each request names its route with :func:`via`.
            Such a client connects directly, never through an environment
            proxy, which would resolve the name itself.
        **kwargs: Passed through to the underlying client unchanged. Callers
            needing per-request headers pass them to the request method; this
            factory deliberately exposes no header defaults, because nothing
            in the package wants them and an unused knob is one more thing to
            keep covered.

    Returns:
        An unopened async client. Construction opens no sockets -- the
        connection is established lazily on the first request -- so callers may
        build one per call or hold a long-lived instance and ``aclose()`` it.
    """
    if timeout is not None:
        kwargs["timeout"] = timeout
    if route is not None:
        kwargs["transport"] = _PinnedTransport(route)
        # No proxy, and no credentials for the host from ``~/.netrc`` either.
        kwargs["trust_env"] = False
    return httpx2.AsyncClient(**kwargs)
