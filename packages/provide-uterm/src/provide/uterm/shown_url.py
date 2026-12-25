#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How a URL may be shown: in an error, in a log, to a viewer."""

from __future__ import annotations

from urllib.parse import urlsplit, urlunsplit

MASK = "***"


def shown_url(url: str, *, mask: str = "") -> str:
    """Return *url* with its user info, query and fragment replaced by *mask*.

    Those are where an endpoint's credentials live; scheme, host, port and path
    stay readable. ``***`` stands for a URL of which that cannot be said: one
    that cannot be read, and one with an ``@`` after the host. There, a user
    name or a password with a ``/``, ``?`` or ``#`` in it ended the host early,
    and what looks like host, port and path is part of it.
    """
    try:
        parts = urlsplit(url)
        _ = parts.port
    except ValueError:
        return MASK
    if "@" in f"{parts.path}?{parts.query}#{parts.fragment}":
        return MASK
    _userinfo, at, host = parts.netloc.rpartition("@")
    netloc = f"{mask}@{host}" if at and mask else host
    return urlunsplit((parts.scheme, netloc, parts.path, mask if parts.query else "", mask if parts.fragment else ""))
