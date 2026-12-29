#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""M4: CF Worker SPA shell must ship SRI for CDN xterm CSS."""

from __future__ import annotations

import re
from pathlib import Path

import pytest
from provide.uterm.cloudflare.entry.spa import _spa_response

pytestmark = pytest.mark.usefixtures("frontend_is_built")


def _from_the_cdn(page: str) -> dict[str, str]:
    """The digest that a page names for each file of the CDN."""
    tags = re.findall(r"<(?:link|script)[^>]*cdn\.jsdelivr\.net[^>]*>", page)
    named = [re.search(r"""(?:href|src)=["']([^"']+)["'].*?integrity=["']([^"']+)["']""", tag) for tag in tags]
    assert all(named), tags
    return {found[1]: found[2] for found in named if found}


def test_whatever_the_cdn_has_is_held_to_the_digest_of_the_frontends_own_page() -> None:
    frontend = Path(__file__).parents[2] / "provide-uterm-frontend" / "hijack.html"
    loaded = _from_the_cdn(str(_spa_response("session", session_id="s1").body))
    assert sorted(url.rpartition("/")[2] for url in loaded) == ["addon-fit.js", "xterm.css", "xterm.js"]
    known = _from_the_cdn(frontend.read_text("utf-8"))
    assert loaded == {url: known[url] for url in loaded}


def test_spa_response_includes_xterm_css_sri() -> None:
    resp = _spa_response("dashboard")
    body = resp.body if isinstance(resp.body, str) else resp.body.decode("utf-8")  # type: ignore[union-attr]
    assert "integrity=" in body
    assert "crossorigin='anonymous'" in body
    assert "xterm.css" in body
    assert "sha384-" in body


def test_spa_response_scripts_use_crossorigin() -> None:
    resp = _spa_response("session", session_id="s1")
    body = resp.body if isinstance(resp.body, str) else resp.body.decode("utf-8")  # type: ignore[union-attr]
    assert "xterm.js" in body
    assert "crossorigin='anonymous'" in body
