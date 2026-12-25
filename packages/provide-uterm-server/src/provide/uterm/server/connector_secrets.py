#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How a connector config, or any URL from the configuration, may be shown.

A session definition holds the credentials its connector signs in with, so
anything that prints one goes through :func:`masked_connector_config`. The
connector itself is given the config as it is.
"""

from __future__ import annotations

from typing import Any
from urllib.parse import urlsplit, urlunsplit

MASK = "***"

_SECRET_KEYS = frozenset({"password", "passphrase", "secret", "token"})


def display_url(url: str) -> str:
    """Return *url* as viewers and logs may see it.

    The user info, query and fragment are where an endpoint's credentials live,
    so each is masked when present; scheme, host, port and path stay readable.
    One that cannot be read is masked whole: a password with a ``/`` in it, for
    instance, ends up where the port is looked for.
    """
    try:
        parts = urlsplit(url)
        _ = parts.port
    except ValueError:
        return MASK
    _userinfo, at, host = parts.netloc.rpartition("@")
    netloc = f"{MASK}@{host}" if at else host
    return urlunsplit((parts.scheme, netloc, parts.path, MASK if parts.query else "", MASK if parts.fragment else ""))


def _masked(key: str, value: Any) -> Any:
    if key in _SECRET_KEYS or key.startswith("client_key"):
        return MASK
    if key == "url":
        return display_url(value) if isinstance(value, str) else MASK
    return value


def masked_connector_config(config: dict[str, Any]) -> dict[str, Any]:
    """Return a copy of *config* with every credential replaced by ``***``.

    Replaced rather than removed, so a reader can still see that one was given.
    """
    return {key: _masked(key, value) for key, value in config.items()}
