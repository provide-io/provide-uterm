#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The ``egress_proxy_url`` settings: what it may say, and how it is shown."""

from __future__ import annotations

import re
from urllib.parse import urlsplit

from provide.uterm.server._net import addresses_in_host
from provide.uterm.server.egress import is_metadata_address

_CONTROL_SPACE_OR_BACKSLASH = re.compile(r"[\x00-\x20\x7f\\]")


def validate_egress_proxy_url(value: str, *, field: str = "security.egress_proxy_url") -> str:
    """Return *value* if it names an HTTP proxy, else raise ``ValueError``.

    The address is the operator's choice, so it may be private or loopback; a
    cloud-metadata address is never one. No message quotes any part of the
    value: what is wrong with it may be that its password is in the wrong place.
    *field* is what the setting is called in them.
    """
    if _CONTROL_SPACE_OR_BACKSLASH.search(value):
        raise ValueError(f"{field} must not contain spaces, control characters or backslashes")
    try:
        parsed = urlsplit(value)
        port = parsed.port
    except ValueError:
        # Not chained: urllib's message quotes the part it could not read.
        raise ValueError(f"{field} must be http(s)://host:port with a valid port") from None
    if parsed.scheme not in {"http", "https"}:
        raise ValueError(f"{field} must use http or https")
    if not parsed.hostname or parsed.netloc.count("@") > 1:
        raise ValueError(f"{field} must include a host")
    if not port:
        raise ValueError(f"{field} must include a port between 1 and 65535")
    if parsed.path not in {"", "/"} or "?" in value or "#" in value:
        raise ValueError(f"{field} must not have a path, a query or a fragment")
    try:
        addresses = addresses_in_host(parsed.hostname)
    except ValueError:
        raise ValueError(f"{field} host is not allowed") from None
    if any(is_metadata_address(address) for address in addresses):
        raise ValueError(f"{field} host is not allowed")
    return value


def mask_egress_proxy_url(value: str | None) -> str | None:
    """*value* as it may be shown: the credentials, if it has any, are ``***``."""
    if value is None or "@" not in value:
        return value
    scheme, _, rest = value.partition("://")
    return f"{scheme}://***@{rest.rpartition('@')[2]}"
