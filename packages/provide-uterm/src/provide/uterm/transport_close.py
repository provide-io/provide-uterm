#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How a transport connection ended.

Every :class:`~provide.uterm.transports.base.ConnectionTransport` reports the end
of its connection as a :class:`TransportClosedError` carrying a
:class:`TransportClose`: which side ended it, plus the protocol's close code and
reason when it has them. :class:`~provide.uterm.transport_session.TransportSession`
keeps the close it observed, so a caller can tell a client-side keepalive
timeout from a server closing the socket.

The other end of a connection's life is :class:`TransportConnectInfo`: what the
opening handshake said about where the connection landed (for a WebSocket behind
Cloudflare, the ``cf-ray`` of the upgrade response and the data center in it).
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from enum import StrEnum
from typing import TYPE_CHECKING, Protocol, runtime_checkable

if TYPE_CHECKING:
    from collections.abc import Mapping

# A Cloudflare ray: an alphanumeric id, a dash, then the IATA-style colo code.
_CF_RAY = re.compile(r"[0-9A-Za-z]+-([A-Z]+)")
_CF_RAY_HEADER = "cf-ray"


@runtime_checkable
class _MultiValueHeaders(Protocol):
    """Headers that can repeat a name, such as ``websockets.datastructures.Headers``."""

    def get_all(self, key: str) -> list[str]: ...


class CloseInitiator(StrEnum):
    """Which side ended a connection."""

    LOCAL = "local"
    REMOTE = "remote"
    UNKNOWN = "unknown"


@dataclass(frozen=True, slots=True)
class TransportClose:
    """Why a transport connection ended.

    Attributes:
        initiator: The side that ended the connection.
        code: Protocol close code, when the protocol has one (WebSocket).
        reason: Protocol close reason, when one was given.
        detail: Transport-specific description, such as the underlying error.
    """

    initiator: CloseInitiator
    code: int | None = None
    reason: str = ""
    detail: str = ""

    def summary(self) -> str:
        """One line: the initiator, then code and reason, then any detail."""
        parts = [f"{self.initiator.value} close"]
        if self.code is not None:
            parts.append(str(self.code))
        if self.reason:
            parts.append(self.reason)
        text = " ".join(parts)
        return f"{text} ({self.detail})" if self.detail else text


@dataclass(frozen=True, slots=True)
class TransportConnectInfo:
    """Where a transport connection landed, as its opening handshake reported.

    Attributes:
        cf_ray: The ``cf-ray`` header of the upgrade response, e.g.
            ``8f2a1b3c4d5e6f70-PDX``; ``None`` when it was absent or malformed.
        colo: The Cloudflare data center from ``cf_ray`` (``PDX``); ``None``
            whenever ``cf_ray`` is.
    """

    cf_ray: str | None = None
    colo: str | None = None

    @classmethod
    def from_headers(cls, headers: Mapping[str, str]) -> TransportConnectInfo:
        """Read ``cf-ray`` from *headers*, matching the name case-insensitively.

        A missing, repeated or malformed header yields both fields ``None``:
        the colo is never guessed from a value that does not parse.
        """
        if isinstance(headers, _MultiValueHeaders):
            # Indexing a websockets header sent twice raises; get_all does not.
            values = headers.get_all(_CF_RAY_HEADER)
        else:
            values = [value for name, value in headers.items() if name.lower() == _CF_RAY_HEADER]
        if len(values) != 1:
            return cls()
        ray = values[0].strip()
        match = _CF_RAY.fullmatch(ray)
        if match is None:
            return cls()
        return cls(cf_ray=ray, colo=match.group(1))


class TransportClosedError(ConnectionError):
    """Raised by a transport when its connection has ended."""

    def __init__(self, message: str, close: TransportClose) -> None:
        super().__init__(f"{message} ({close.summary()})")
        self.close = close


def close_from_exception(exc: BaseException, initiator: CloseInitiator = CloseInitiator.UNKNOWN) -> TransportClose:
    """Describe a connection that ended with *exc*, attributing it to *initiator*."""
    return TransportClose(initiator, detail=f"{type(exc).__name__}: {exc}")


__all__ = [
    "CloseInitiator",
    "TransportClose",
    "TransportClosedError",
    "TransportConnectInfo",
    "close_from_exception",
]
