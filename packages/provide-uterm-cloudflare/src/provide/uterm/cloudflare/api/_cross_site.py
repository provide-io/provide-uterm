#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Requests that another site has somebody's browser send."""

from __future__ import annotations

from urllib.parse import urlparse

# Methods that mutate state and therefore must be protected from cross-site
# request forgery (CSRF). GET/HEAD are safe by convention.
STATE_CHANGING_METHODS = frozenset({"POST", "PUT", "PATCH", "DELETE"})


def changes_state(method: str) -> bool:
    """Whether a request with this method is one that another site must not send."""
    return method.upper() in STATE_CHANGING_METHODS


def is_cross_site(request: object, url: str) -> bool:
    """Best-effort detection of a cross-site *browser* request (CSRF risk).

    State-changing routes accept the ``CF_Authorization`` cookie as a credential,
    and that cookie's ``SameSite`` attribute is set by Cloudflare Access — outside
    this app's control (see ``docs/cloudflare-security.md``). Rather than trust it,
    reject cross-site browser requests here using ``Sec-Fetch-Site`` (sent by every
    modern browser) with an ``Origin``-vs-host fallback for older agents.

    Non-browser clients (CLI, worker, server-to-server) send neither header and are
    treated as same-site — CSRF needs an *ambient* browser cookie, which those
    callers do not carry; they must present an explicit ``Authorization`` bearer.
    """
    headers = getattr(request, "headers", None)
    if headers is None:
        return False
    sec_fetch_site = str(headers.get("Sec-Fetch-Site") or "").lower()
    if sec_fetch_site:
        return sec_fetch_site == "cross-site"
    origin = str(headers.get("Origin") or "")
    if not origin:
        return False
    if origin.lower() == "null":
        return True
    return urlparse(origin).netloc != urlparse(url).netloc
