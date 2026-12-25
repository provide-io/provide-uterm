#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Lightweight network utilities shared by egress validation and webhook checks.

Kept in a module with only stdlib + asyncio deps so that egress.py — which is
imported by TelnetSessionConnector at connection time — does NOT pull in the
hub/bridge stack (and transitively fastapi) just to validate an outbound IP.
"""

from __future__ import annotations

import asyncio
import ipaddress
import re
import socket
from dataclasses import dataclass, field

# Cloud-metadata service IPs that outbound connections should never reach.
# Used by assert_ip_allowed (egress.py) and webhook URL validation (webhooks.py).
_METADATA_IPS = frozenset(
    {
        ipaddress.ip_address("169.254.169.254"),
        ipaddress.ip_address("100.100.100.200"),
        ipaddress.ip_address("fd00:ec2::254"),
    }
)

# RFC 6598 carrier-grade NAT space.  Named explicitly because CPython does NOT
# classify it as private:
#
#     >>> ipaddress.ip_address("100.64.0.1").is_private
#     False
#
# Every deny list derived from ``is_private`` / ``is_reserved`` / ``is_link_local``
# — which is how both guards below build theirs — therefore has a hole exactly
# here unless the range is added on top.  That hole is worth closing rather than
# inheriting: CGNAT is where carrier and container networks park real
# infrastructure, reachable from the server and unreachable from the internet,
# which is precisely the shape an SSRF pivot is looking for.
#
# Shared by the two derivation sites (``webhooks._address_allowed`` and
# ``egress._check_resolved_ip``) for the same reason ``_METADATA_IPS`` is: two
# hand-maintained copies of a security CIDR drift, and a drift here is silent.
# The two guards still apply it differently — see each call site — because they
# have different policies about internal destinations.
#
# Required across all four ports by ``conformance/EGRESS_GUARD.md`` §1.
_CGNAT_V4 = ipaddress.ip_network("100.64.0.0/10")


@dataclass(frozen=True)
class EgressRoute:
    """How one outbound webhook request may leave: the addresses that passed the guard.

    They are tried in order. The host name is never resolved again to connect,
    because a second DNS answer is one nobody checked.

    With ``proxy`` (a URL, which may hold credentials) the request goes through
    that proxy instead, and the addresses are the proxy's own.
    """

    addresses: tuple[str, ...] = ()
    proxy: str | None = field(default=None, repr=False)


# The one name that means cloud metadata without being resolved.
_METADATA_HOST = "metadata.google.internal"
_HOST_NAME = re.compile(r"[a-z0-9_-]+(\.[a-z0-9_-]+)*")
_NUMBER = re.compile(r"\d+|0x[0-9a-f]*")


def addresses_in_host(host: str) -> tuple[str, ...]:
    """The addresses *host* means without asking DNS; empty for any other name.

    For a request whose name somebody else will resolve. ``localhost`` and
    ``*.localhost`` are loopback. Raises ``ValueError`` for the metadata host
    name, and for a host that others could read as an address this function does
    not see: the numeric spellings of IPv4 (``127.1``, ``0x7f.1``), and
    non-ASCII or percent-encoded digits and dots.
    """
    name = host.removesuffix(".").lower()
    if name == "localhost" or name.endswith(".localhost"):
        return ("127.0.0.1", "::1")
    try:
        return (str(ipaddress.ip_address(name)),)
    except ValueError:
        pass
    if name == _METADATA_HOST or not _HOST_NAME.fullmatch(name) or _NUMBER.fullmatch(name.rpartition(".")[2]):
        raise ValueError("host is not allowed")
    return ()


async def _resolve_host(hostname: str) -> tuple[str, ...]:
    """Resolve *hostname* to a tuple of IP address strings (async, via thread)."""
    infos = await asyncio.to_thread(socket.getaddrinfo, hostname, None, type=socket.SOCK_STREAM)
    return tuple({str(info[4][0]) for info in infos})
