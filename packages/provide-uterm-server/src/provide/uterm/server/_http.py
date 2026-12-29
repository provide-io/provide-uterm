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

import asyncio
import logging
from contextlib import nullcontext
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any

import httpcore2
import httpx2

from provide.uterm._http_logging import private_http_request
from provide.uterm.json_nesting import loads
from provide.uterm.server.connector_secrets import display_url
from provide.uterm.server.egress import assert_webhook_target_allowed

if TYPE_CHECKING:
    from types import TracebackType

    from provide.uterm.server._net import EgressRoute

__all__ = ["Answer", "AsyncClient", "HTTPError", "Response", "async_client", "error_text", "send_checked", "via"]

# Re-exported so call sites can annotate and catch without importing the HTTP
# library themselves. Keeping the import in one module is what makes swapping
# the implementation a single-file change rather than a repo-wide rename.
AsyncClient = httpx2.AsyncClient
Response = httpx2.Response
HTTPError = httpx2.HTTPError


class _WithoutCredentials(logging.Filter):
    """The library logs every request it sends, by its whole URL."""

    def filter(self, record: logging.LogRecord) -> bool:
        """Keep *record*, with each URL in it as :func:`display_url` shows it."""
        record.args = tuple(display_url(str(arg)) if isinstance(arg, httpx2.URL) else arg for arg in record.args or ())
        return True


logging.getLogger("httpx2").addFilter(_WithoutCredentials())


def error_text(exc: Exception) -> str:
    """What *exc* says, for a log: without the URL one of the library's errors quotes."""
    if isinstance(exc, TimeoutError):
        return "timed out"
    if isinstance(exc, httpx2.InvalidURL):
        return type(exc).__name__
    return str(exc)


# Request extension naming the route of that one request.
_ROUTE = "uterm_egress_route"


def via(route: EgressRoute) -> dict[str, Any]:
    """The request ``extensions`` that send one request of a pooled client along *route*."""
    return {_ROUTE: route}


class _ProxyDialler(httpcore2.AsyncNetworkBackend):
    """Opens connections to the proxy's checked addresses, and to nothing else."""

    def __init__(self, inner: Any) -> None:
        self._inner = inner
        self.addresses: tuple[str, ...] = ()

    async def connect_tcp(self, host: str, *args: Any, **kwargs: Any) -> httpcore2.AsyncNetworkStream:
        """Connect to the first of the addresses that accepts, whatever *host* says."""
        del host
        refused: Exception = httpcore2.ConnectError("no address to dial")
        for address in self.addresses:
            try:
                stream: httpcore2.AsyncNetworkStream = await self._inner.connect_tcp(address, *args, **kwargs)
                return stream
            except (httpcore2.ConnectError, httpcore2.ConnectTimeout) as exc:
                refused = exc
        raise refused


class _ProxyPool(httpcore2.AsyncHTTPProxy):
    """httpcore's proxy client, naming an IPv6 target the way a request must."""

    async def handle_async_request(self, request: httpcore2.Request) -> httpcore2.Response:
        """Bracket an IPv6 host, which httpcore writes bare into the request line."""
        host = request.url.host
        if b":" in host:
            request.url.host = b"[" + host + b"]"
            # The certificate names the address, without brackets.
            request.extensions = {**request.extensions, "sni_hostname": host.decode("ascii")}
        return await super().handle_async_request(request)


class _ProxyTransport(httpx2.AsyncHTTPTransport):
    """Reaches every target through one proxy.

    An ``https`` target gets a CONNECT tunnel, with TLS verified end to end
    against the target's name; an ``http`` one is requested from the proxy.
    """

    def __init__(self, proxy: str) -> None:
        super().__init__()
        parsed = httpx2.Proxy(proxy)
        self.dialler = _ProxyDialler(httpcore2.AnyIOBackend())
        self._pool = _ProxyPool(
            proxy_url=httpcore2.URL(str(parsed.url)),
            proxy_auth=parsed.raw_auth,
            proxy_ssl_context=httpx2.create_ssl_context() if parsed.url.scheme == "https" else None,
            ssl_context=httpx2.create_ssl_context(),
            network_backend=self.dialler,
        )


class _PinnedTransport(httpx2.AsyncHTTPTransport):
    """Dials fixed addresses, whatever the request's host name resolves to now.

    Only the socket goes to the address. The ``Host`` header keeps the name, and
    so do TLS server name indication and certificate verification.

    The route is the request's own (see :func:`via`), else the client's. One that
    names a proxy goes through it, and never around it.
    """

    def __init__(self, route: EgressRoute) -> None:
        super().__init__()
        self._route = route
        self._proxied: _ProxyTransport | None = None

    async def aclose(self) -> None:
        """Close the direct connections and the proxy's."""
        await super().aclose()
        if self._proxied is not None:
            await self._proxied.aclose()

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None = None,
        exc_value: BaseException | None = None,
        traceback: TracebackType | None = None,
    ) -> None:
        """Leave the client's context: the same as closing it."""
        await self.aclose()

    async def handle_async_request(self, request: httpx2.Request) -> httpx2.Response:
        """Send *request* to the first of the addresses that accepts a connection."""
        refused: httpx2.ConnectError | httpx2.ConnectTimeout = httpx2.ConnectError("no address to dial")
        route: EgressRoute = request.extensions.get(_ROUTE, self._route)
        if route.proxy is not None:
            if self._proxied is None:
                self._proxied = _ProxyTransport(route.proxy)
            self._proxied.dialler.addresses = route.addresses
            return await self._proxied.handle_async_request(request)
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
            Such a client never uses a proxy from the environment; only the
            route can name one.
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
        # No ambient proxy, and no credentials for the host from ``~/.netrc`` either.
        kwargs["trust_env"] = False
    return httpx2.AsyncClient(**kwargs)


MAX_ANSWER_BYTES = 1 << 20


@dataclass(frozen=True)
class Answer:
    """What :func:`send_checked` got back."""

    status_code: int
    content: bytes = b""
    headers: httpx2.Headers = field(default_factory=httpx2.Headers)

    @property
    def ok(self) -> bool:
        """Whether the request was carried out."""
        return 200 <= self.status_code < 300

    def json(self) -> Any:
        """The answer's body, read as JSON."""
        return loads(self.content)


async def send_checked(
    method: str,
    url: str,
    *,
    timeout: float,
    egress_proxy_url: str | None = None,
    route: EgressRoute | None = None,
    client: httpx2.AsyncClient | None = None,
    read: bool = True,
    **kwargs: Any,
) -> Answer:
    """Send one request to a URL the operator configured, and read a small answer.

    It goes to the addresses the egress guard checked, or through the operator's
    proxy; a redirect is an answer, not an instruction. *timeout* covers all of
    it, from the name lookup to the last byte: ``TimeoutError`` when it is over.
    An answer longer than ``MAX_ANSWER_BYTES``, or a compressed one, which could
    be short and still fill the memory, is a ``ValueError``.

    *route* is one the guard gave the caller for this URL already. A *client* is
    a pooled one, which stays open. Without *read* the status is all of the
    answer: whatever follows it is left with the sender.
    """
    headers = {**kwargs.pop("headers", {}), "Accept-Encoding": "identity"}
    async with asyncio.timeout(timeout):
        if route is None:
            route = await assert_webhook_target_allowed(url, egress_proxy_url=egress_proxy_url)
        async with (
            private_http_request(),
            nullcontext(client) if client is not None else async_client(timeout=timeout, route=route) as used,
            used.stream(method, url, headers=headers, follow_redirects=False, extensions=via(route), **kwargs) as resp,
        ):
            if not read:
                return Answer(resp.status_code, headers=resp.headers)
            if resp.headers.get("Content-Encoding", "identity") != "identity":
                raise ValueError("the answer is compressed, which was not asked for")
            content = bytearray()
            async for chunk in resp.aiter_bytes():
                content += chunk
                if len(content) > MAX_ANSWER_BYTES:
                    raise ValueError(f"the answer is longer than {MAX_ANSWER_BYTES} bytes")
            return Answer(resp.status_code, bytes(content), resp.headers)
