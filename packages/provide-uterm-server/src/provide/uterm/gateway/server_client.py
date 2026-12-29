#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What an SSH gateway asks of the server, each time with a new pass.

The design is ``docs/decisions/ard-ssh-gateway-login.md``. No proxy of the environment is
used and no redirect is followed: a pass goes to the configured server alone.
"""

from __future__ import annotations

import asyncio
import json
import ssl
import time
from contextlib import asynccontextmanager
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any
from urllib.parse import urlsplit

import websockets
from websockets.exceptions import InvalidStatus, WebSocketException

from provide.telemetry import get_logger
from provide.uterm._http_logging import private_http_request
from provide.uterm.server._http import HTTPError, async_client
from provide.uterm.server.gateway_pass import (
    ACT_KEY,
    ACT_OPEN,
    ACT_SESSIONS,
    KEYS_PAGE,
    is_gateway_id,
    is_safe_origin,
    make_pass,
    pass_audience,
)
from provide.uterm.transports.ws_dial import NoRedirectConnection

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator, Callable
    from pathlib import Path

    from cryptography.hazmat.primitives.asymmetric.ec import EllipticCurvePrivateKey

    from provide.uterm.server._http import AsyncClient

logger = get_logger(__name__)

#: How long the server has to answer, and how much it may say.
ANSWER_TIMEOUT_S = 10.0
MAX_ANSWER_BYTES = 4 * 1024 * 1024
MAX_FRAME_BYTES = 16 * 1024 * 1024

_ENCODING = "Content-Encoding"
_NOT_FOUND = 404


class NoAnswerError(Exception):
    """The server could not be asked, or what it said is no answer."""


class NoSshLoginError(NoAnswerError):
    """The server knows no such doors: a Worker at the edge, or nothing of ours."""


class NotLetInError(Exception):
    """The server does not let this person in, or no longer."""


class NotOpenedError(Exception):
    """The session is not for this person."""


@dataclass(frozen=True, slots=True)
class Visitor:
    """Somebody at the gateway: the key they hold, and where they are."""

    fingerprint: str
    address: str


@dataclass(frozen=True, slots=True)
class Session:
    session_id: str
    display_name: str


@dataclass(frozen=True, slots=True)
class Person:
    """Whom a key stands for, as the server says."""

    subject: str
    role: str
    sessions: tuple[Session, ...]


def _person(answer: dict[str, Any]) -> Person | None:
    try:
        rows = [(row["session_id"], row["display_name"]) for row in answer["sessions"]]
        subject, role = answer["subject"], answer["role"]
    except (KeyError, TypeError):
        return None
    if not all(isinstance(text, str) for text in (subject, role, *(text for row in rows for text in row))):
        return None
    return Person(subject, role, tuple(Session(*row) for row in rows))


def tls_context(ca_file: Path | None) -> ssl.SSLContext:
    """Checks a server's certificate, against *ca_file* alone if there is one."""
    return ssl.create_default_context(cafile=ca_file)


def http_client(tls: ssl.SSLContext) -> AsyncClient:
    """Asks a server and nobody else: no proxy, no ``.netrc``; and no redirect, which is the client's default."""
    return async_client(timeout=ANSWER_TIMEOUT_S, verify=tls, trust_env=False)


async def ask(http: AsyncClient, method: str, url: str, authorization: str, **body: Any) -> tuple[int, Any]:
    """The status and the JSON of an answer; :class:`NoAnswerError` if there is none.

    A page that is not there need not be said to be so in JSON.
    """
    # What is compressed could be short and still fill the memory.
    headers = {"Authorization": authorization, "Accept-Encoding": "identity"}
    content = bytearray()
    try:
        async with (
            private_http_request(),
            asyncio.timeout(ANSWER_TIMEOUT_S),
            http.stream(method, url, headers=headers, **body) as response,
        ):
            if response.headers.get(_ENCODING, "identity") != "identity":
                raise ValueError
            async for chunk in response.aiter_bytes():
                content += chunk
                if len(content) > MAX_ANSWER_BYTES:
                    raise ValueError
        if response.status_code == _NOT_FOUND:
            return _NOT_FOUND, _json_or_none(content)
        return response.status_code, json.loads(bytes(content))
    except (HTTPError, OSError, ValueError, RecursionError) as exc:
        logger.warning("gateway_no_answer error=%s", type(exc).__name__)
        raise NoAnswerError from None


def _json_or_none(content: bytearray) -> Any:
    try:
        return json.loads(bytes(content))
    except (ValueError, RecursionError):
        return None


class ServerClient:
    """The server at *url*, asked in the name of the gateway *gateway_id*."""

    def __init__(
        self,
        url: str,
        gateway_id: str,
        key: EllipticCurvePrivateKey,
        *,
        ca_file: Path | None = None,
        clock: Callable[[], float] = time.time,
    ) -> None:
        if not is_gateway_id(gateway_id):
            raise ValueError("a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -")
        self._audience = pass_audience(url)
        if not is_safe_origin(self._audience):
            raise ValueError("the server's address must be https, unless its host is loopback")
        self._gateway_id, self._key, self._clock = gateway_id, key, clock
        self._base = self._audience + urlsplit(url).path.rstrip("/")
        self._tls = tls_context(ca_file)
        self._http = http_client(self._tls)

    @property
    def url(self) -> str:
        return self._base

    @property
    def keys_page(self) -> str:
        """Where a person registers a key."""
        return f"{self._base}{KEYS_PAGE}"

    async def aclose(self) -> None:
        await self._http.aclose()

    def _pass(self, act: str, visitor: Visitor, session_id: str | None = None) -> str:
        return make_pass(
            self._key,
            gateway=self._gateway_id,
            audience=self._audience,
            act=act,
            fingerprint=visitor.fingerprint,
            address=visitor.address,
            now=self._clock(),
            session_id=session_id,
        )

    async def is_known(self, visitor: Visitor) -> bool:
        """Whether the key opens anything.

        :class:`NoAnswerError` if the server does not say, :class:`NoSshLoginError` if it has no such door.
        """
        status, answer = await self._ask("POST", "/api/gateway/key", self._pass(ACT_KEY, visitor))
        known = answer.get("known") if status == 200 else None
        if not isinstance(known, bool):
            # A 401 here is about this gateway, not about the key.
            logger.warning("gateway_key_not_checked status=%d", status)
            raise NoAnswerError
        return known

    async def person(self, visitor: Visitor) -> Person:
        """Who the holder of the key is, and what they may open; it raises what :meth:`is_known` does."""
        status, answer = await self._ask("GET", "/api/gateway/sessions", self._pass(ACT_SESSIONS, visitor))
        if status == 401:
            raise NotLetInError
        person = _person(answer) if status == 200 else None
        if person is None:
            logger.warning("gateway_sessions_not_told status=%d", status)
            raise NoAnswerError
        return person

    async def _ask(self, method: str, path: str, authorization: str) -> tuple[int, dict[str, Any]]:
        status, answer = await ask(self._http, method, self._base + path, authorization)
        if status == _NOT_FOUND:
            logger.warning("gateway_no_ssh_login")
            raise NoSshLoginError
        return status, answer if isinstance(answer, dict) else {}

    @asynccontextmanager
    async def terminal(self, visitor: Visitor, session_id: str) -> AsyncGenerator[Any]:
        """The terminal socket of *session_id*, opened for the holder of the key."""
        socket = await self._dial(visitor, session_id)
        try:
            yield socket
        finally:
            await socket.close()

    async def _dial(self, visitor: Visitor, session_id: str) -> Any:
        url = f"ws{self._base.removeprefix('http')}/ws/browser/{session_id}/term"
        headers = {"Authorization": self._pass(ACT_OPEN, visitor, session_id)}
        dial = websockets.connect(
            url,
            create_connection=NoRedirectConnection,
            ssl=self._tls if url.startswith("wss:") else None,
            additional_headers=headers,
            proxy=None,
            open_timeout=ANSWER_TIMEOUT_S,
            max_size=MAX_FRAME_BYTES,
        )
        try:
            return await dial
        except InvalidStatus as exc:
            if exc.response.status_code == 401:
                raise NotLetInError from None
            if exc.response.status_code == 403:
                raise NotOpenedError from None
            logger.warning("gateway_terminal_refused status=%d", exc.response.status_code)
            raise NoAnswerError from None
        except (OSError, WebSocketException, TimeoutError) as exc:
            logger.warning("gateway_no_terminal error=%s", type(exc).__name__)
            raise NoAnswerError from None
