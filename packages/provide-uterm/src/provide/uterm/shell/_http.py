#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the shell's commands ask of the web. Every request of `fetch`, `render` and `cast` is made here.

:func:`_allowed` sees every address before it is asked, that of a redirect too.
Where the shell may go beyond that is for whoever runs it: a :data:`Send` of his
own makes each of the requests, and refuses the one that may not be made.

The whole of a request has one time limit, however slowly the answer comes, and
nobody else waits for it: outside a Worker it runs on a thread of its own, and
that thread ends with the command.
"""

from __future__ import annotations

import asyncio
import http.client
import re
import socket
import string
import threading
from contextlib import suppress
from dataclasses import dataclass
from http import HTTPStatus
from typing import TYPE_CHECKING, Any
from urllib.parse import quote, urljoin, urlsplit

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

    #: Makes one request: its method, URL and body, the most of an answer's body
    #: to read, and the seconds it may take. A redirect is an answer.
    Send = Callable[[str, str, str | None, int, float], Awaitable["Answer"]]

USER_AGENT = "provide-uterm/1.0"
#: The longest that `fetch` may take, redirects and all.
FETCH_TIMEOUT_S = 10.0
#: The longest that `render` and `cast` may take to get their file.
MEDIA_TIMEOUT_S = 30.0
#: The longest picture or recording that is read: an hour of a busy terminal, or
#: an animation of the most frames that `render` draws.
MAX_DOWNLOAD_BYTES = 32 << 20
MAX_REDIRECTS = 10

_REDIRECTS = {301, 302, 303, 307, 308}
#: The redirects after which the same request is made again, body and all.
_SAME_REQUEST = {307, 308}
_METHOD = re.compile(r"[A-Z0-9!#$%&'*+.^_`|~-]+")


class RequestError(Exception):
    """A request that is not made, or whose answer is of no use."""


@dataclass(frozen=True)
class Answer:
    """What came back: at most as much of the body as was asked for."""

    status: int
    body: bytes
    #: Whether the body goes on after what was read.
    more: bool = False
    location: str | None = None


def _allowed(url: str) -> str:
    """*url*, if the shell may ask it."""
    try:
        parts = urlsplit(url)
        host = parts.hostname
        _ = parts.port  # raises if it is no number
    except ValueError as exc:
        raise RequestError(f"invalid URL: {exc}") from None
    if parts.scheme not in {"http", "https"}:
        raise RequestError("unsupported URL scheme (use http:// or https://)")
    if not host:
        raise RequestError("invalid URL: it names no host")
    return url


async def request(
    method: str,
    url: str,
    *,
    body: str | None = None,
    max_bytes: int,
    timeout_s: float,
    send: Send | None = None,
) -> Answer:
    """Ask *url*, and whatever it redirects to, for at most *max_bytes*, each time by *send*."""
    if not _METHOD.fullmatch(method):
        raise RequestError(f"invalid method: {method}")
    try:
        async with asyncio.timeout(timeout_s):
            for _ in range(MAX_REDIRECTS + 1):
                answer = await (send or _send)(method, _allowed(url), body, max_bytes, timeout_s)
                if answer.status not in _REDIRECTS or not answer.location:
                    return answer
                url = urljoin(url, answer.location)
                if answer.status not in _SAME_REQUEST:
                    method, body = "HEAD" if method == "HEAD" else "GET", None
    except TimeoutError:
        raise RequestError("timed out") from None
    raise RequestError("too many redirects")


async def download(url: str, *, send: Send | None = None) -> bytes:
    """The whole of a picture or a recording."""
    answer = await request("GET", url, max_bytes=MAX_DOWNLOAD_BYTES, timeout_s=MEDIA_TIMEOUT_S, send=send)
    if not 200 <= answer.status < 300:
        phrase = f": {HTTPStatus(answer.status).phrase}" if answer.status in set(HTTPStatus) else ""
        raise RequestError(f"HTTP Error {answer.status}{phrase}")
    if answer.more:
        raise RequestError(f"longer than {MAX_DOWNLOAD_BYTES >> 20} MiB")
    return answer.body


async def _send(method: str, url: str, body: str | None, max_bytes: int, timeout_s: float) -> Answer:
    try:
        import js  # type: ignore[import-not-found]  # ty:ignore[unresolved-import]
    except ImportError:
        sockets = _Sockets()
        try:
            return await asyncio.to_thread(_send_with_urllib, sockets, method, url, body, max_bytes, timeout_s)
        finally:
            sockets.end()
    return await _send_with_js(js, method, url, body, max_bytes, timeout_s)


async def _send_with_js(js: Any, method: str, url: str, body: str | None, max_bytes: int, timeout_s: float) -> Answer:
    # By name, for a Python dict is not one that fetch can read.
    options: dict[str, Any] = {"method": method, "redirect": "manual"}
    if body is not None:
        options["body"] = body
    response = await js.fetch(url, signal=js.AbortSignal.timeout(int(timeout_s * 1000)), **options)
    read = b""
    if response.body is not None:
        reader = response.body.getReader()
        while len(read) <= max_bytes and not (part := await reader.read()).done:
            read += bytes(part.value.to_py())
        if len(read) > max_bytes:
            await reader.cancel()
    # Without one, `get` answers JavaScript's null and not None.
    location = response.headers.get("location") or None
    return Answer(int(response.status), read[:max_bytes], len(read) > max_bytes, location)


class _Sockets:
    """The connections of one request, which another thread can end whatever they wait for."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._held: list[socket.socket] = []
        self._over = False

    def hold(self, made: socket.socket) -> None:
        """Take note of a connection just *made*, unless nobody waits for it any more."""
        with self._lock:
            if self._over:
                made.close()
                raise TimeoutError
            # A copy: the original goes into the TLS connection and is closed with it.
            self._held.append(made.dup())

    def end(self) -> None:
        with self._lock:
            self._over = True
            for held in self._held:
                with suppress(OSError):  # it has ended by itself
                    held.shutdown(socket.SHUT_RDWR)
                held.close()


def _send_with_urllib(
    sockets: _Sockets, method: str, url: str, body: str | None, max_bytes: int, timeout_s: float
) -> Answer:
    import urllib.request  # here, for a Worker has no use for it

    class Plain(http.client.HTTPConnection):
        def connect(self) -> None:
            super().connect()
            sockets.hold(self.sock)

    class Secure(http.client.HTTPSConnection, Plain):
        """Its own connect() calls that of Plain before it speaks TLS."""

    class PlainHandler(urllib.request.HTTPHandler):
        def http_open(self, req: urllib.request.Request) -> http.client.HTTPResponse:
            return self.do_open(Plain, req)

    class SecureHandler(urllib.request.HTTPSHandler):
        def https_open(self, req: urllib.request.Request) -> http.client.HTTPResponse:
            return self.do_open(Secure, req)

    # Not build_opener(), whose handlers open files, follow redirects and raise
    # an error for an answer that is one.
    opener = urllib.request.OpenerDirector()
    opener.addheaders = [("User-Agent", USER_AGENT)]
    for handler in (
        urllib.request.ProxyHandler(),
        PlainHandler(),
        SecureHandler(),
        urllib.request.UnknownHandler(),
    ):
        opener.add_handler(handler)
    data = None if body is None else body.encode("utf-8")
    asked = urllib.request.Request(url, data=data, method=method)  # noqa: S310  # the scheme is checked by the caller
    with opener.open(asked, timeout=timeout_s) as response:
        read = response.read(max_bytes + 1)
        location = response.headers.get("Location")
        if location is not None:
            location = quote(location, encoding="iso-8859-1", safe=string.punctuation)
        return Answer(response.status, read[:max_bytes], len(read) > max_bytes, location)
