#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Playwright test for hostile client disconnect recovery."""

from __future__ import annotations

import uuid

import pytest
from playwright.sync_api import Page

from .ui_routes import open_fixture_page, wait_for_state


def _uid() -> str:
    return uuid.uuid4().hex[:8]


def _navigate(page: Page, base_url: str, worker_id: str) -> None:
    open_fixture_page(page, base_url, worker_id, surface="spinner")


def _wait_connected(page: Page, timeout: int = 5000) -> None:
    wait_for_state(
        page,
        "() => window.__deepQuery('#statustext')?.textContent === 'Connected (watching)'",
        timeout=timeout,
    )


from .test_reconnect_spinner import _force_close_ws


@pytest.mark.playwright
class TestClientRecovery:
    def test_hostile_client_disconnect_recovers(
        self,
        page: Page,
        spinner_server: tuple[str, object],
    ) -> None:
        """Browser WS drops abruptly; UI displays reconnecting state and successfully recovers."""
        base_url, _ = spinner_server
        wid = f"recover-{_uid()}"
        # We navigate and force init term
        _navigate(page, base_url, wid)
        wait_for_state(
            page,
            "window.__deepQuery('#statustext')?.textContent !== 'Connecting…'",
            timeout=5000,
        )
        page.evaluate("window._widget._ensureTerm()")

        # Force a simulated hostile disconnect of the browser's WebSocket
        _force_close_ws(page)

        # Assert the UI gracefully displays the disconnected telemetry state
        wait_for_state(
            page,
            "() => {"
            "  const st = window.__deepQuery('#statustext')?.textContent || '';"
            "  return st.includes('Reconnecting') || st === 'Connecting…' || st.includes('Offline');"
            "}",
            timeout=5000,
        )

        # Wait for the reconnect
        wait_for_state(
            page,
            "window._widget && window._widget._hijackState.ws !== null && window._widget._hijackState.ws.readyState === 1",
            timeout=10000,
        )
