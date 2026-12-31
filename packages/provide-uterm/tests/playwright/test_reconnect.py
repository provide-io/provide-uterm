#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check real socket recovery without drawing connection status in the terminal."""

from __future__ import annotations

import uuid
from datetime import UTC, datetime, timedelta

import pytest
from playwright.sync_api import Page, expect

from provide.uterm.server.bridge.hub import TermHub

from .ui_routes import open_fixture_page, wait_for_state

pytestmark = pytest.mark.playwright


def _force_close_ws(page: Page) -> None:
    page.evaluate("window._widget._hijackState.ws.close()")


def _wait_ws_open(page: Page) -> None:
    wait_for_state(page, "window._widget._hijackState.ws?.readyState === WebSocket.OPEN", timeout=5000)


@pytest.fixture
def retrying(page: Page, reconnect_server: tuple[str, TermHub | None]) -> Page:
    """Freeze the browser's retry timer while real socket events continue."""
    base_url, _ = reconnect_server
    now = datetime.now(UTC)
    page.clock.install(time=now)
    page.clock.pause_at(now + timedelta(seconds=10))
    open_fixture_page(page, base_url, f"retry-{uuid.uuid4().hex[:8]}", surface="reconnect")
    _wait_ws_open(page)
    page.evaluate("""() => {
        const term = window._widget._ensureTerm();
        term.write('last line before disconnect');
        window._savedWrites = [...window._termWrites];
        window._oldSocket = window._widget._hijackState.ws;
    }""")
    _force_close_ws(page)
    expect(page.locator("#statustext")).to_contain_text("Reconnecting")
    expect(page.get_by_role("button", name="Reconnect now")).to_be_visible()
    expect(page.locator("#resync")).to_be_hidden()
    return page


def test_backoff_preserves_terminal_contents(retrying: Page) -> None:
    retrying.clock.run_for(800)
    expect(retrying.locator("#statustext")).to_contain_text("Reconnecting")
    assert retrying.evaluate("window._termWrites") == retrying.evaluate("window._savedWrites")


@pytest.mark.parametrize("action", ["typing", "button", "timer"])
def test_retry_replaces_socket_and_restores_toolbar(retrying: Page, action: str) -> None:
    if action == "typing":
        retrying.evaluate("window._onDataCb('a')")
    elif action == "button":
        retrying.get_by_role("button", name="Reconnect now").press("Enter")
    else:
        retrying.clock.fast_forward(1000)
    _wait_ws_open(retrying)
    assert retrying.evaluate("window._widget._hijackState.ws !== window._oldSocket")
    assert retrying.evaluate("window._widget._hijackState.reconnectTimer === null")
    expect(retrying.locator("#reconnect")).to_be_hidden()
    expect(retrying.locator("#resync")).to_be_visible()


def test_manual_retry_cancels_the_pending_attempt(retrying: Page) -> None:
    retrying.get_by_role("button", name="Reconnect now").press("Space")
    _wait_ws_open(retrying)
    retrying.evaluate("window._replacement = window._widget._hijackState.ws")
    retrying.clock.run_for(1100)
    assert retrying.evaluate("window._replacement === window._widget._hijackState.ws")
    _wait_ws_open(retrying)
