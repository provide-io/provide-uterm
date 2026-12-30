#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Playwright coverage for the hosted reference server pages."""

from __future__ import annotations

import time

from playwright.sync_api import Page, expect

_ADMIN = {"X-Uterm-Principal": "admin", "X-Uterm-Role": "admin"}


def _operator_url(base_url: str, session_id: str = "provide-shell") -> str:
    return f"{base_url}/app/operator/{session_id}"


def _user_url(base_url: str, session_id: str = "provide-shell") -> str:
    return f"{base_url}/app/session/{session_id}"


class TestReferenceServerPages:
    def test_dashboard_links_to_operator_replay_and_quick_connect(self, page: Page, reference_server: str) -> None:
        page.goto(f"{reference_server}/app/", wait_until="domcontentloaded")

        expect(page.get_by_role("link", name="uTerm home")).to_be_visible(timeout=5000)
        expect(page.get_by_role("link", name="Manage").first).to_be_visible(timeout=5000)
        expect(page.get_by_role("link", name="Replay").first).to_be_visible(timeout=5000)
        expect(page.get_by_role("link", name="Quick connect")).to_be_visible(timeout=5000)
        expect(page.get_by_role("button", name="Refresh")).to_be_visible(timeout=5000)

    def test_quick_connect_page_renders_form_and_toggles_fields(self, page: Page, reference_server: str) -> None:
        page.goto(f"{reference_server}/app/connect", wait_until="domcontentloaded")

        expect(page.get_by_text("Quick connect")).to_be_visible(timeout=5000)
        expect(page.get_by_role("link", name="Dashboard")).to_be_visible(timeout=5000)

        # SSH is the default. Telnet hides the SSH credentials and warns about plain text.
        host_input = page.get_by_role("textbox", name="Host")
        expect(host_input).to_be_visible(timeout=5000)

        expect(page.get_by_role("textbox", name="Username")).to_be_visible(timeout=2000)
        page.get_by_role("combobox", name="Transport").select_option("telnet")
        expect(page.get_by_role("textbox", name="Username")).to_be_hidden(timeout=2000)
        expect(page.get_by_text("Telnet sends data", exact=False)).to_be_visible(timeout=2000)

        # Switch back to SSH.
        page.get_by_role("combobox", name="Transport").select_option("ssh")
        expect(host_input).to_be_visible(timeout=2000)
        expect(page.get_by_role("textbox", name="Username")).to_be_visible(timeout=2000)

        # Switch to the built-in demo shell.
        page.get_by_role("combobox", name="Transport").select_option("shell")
        expect(page.get_by_role("textbox", name="Username")).to_be_hidden(timeout=2000)

        expect(host_input).to_be_disabled()

        # Connect button present
        expect(page.get_by_role("button", name="Connect")).to_be_visible(timeout=2000)

    def test_quick_connect_shell_submits_and_redirects_to_session(self, page: Page, reference_server: str) -> None:
        page.goto(f"{reference_server}/app/connect", wait_until="domcontentloaded")

        page.get_by_role("combobox", name="Transport").select_option("shell")

        with page.expect_navigation(url=f"{reference_server}/app/session/**", timeout=8000):
            page.get_by_role("button", name="Connect").click()

        # Session page for the ephemeral shell session should be connected
        expect(page.locator("#statustext")).to_have_text("Connected (shared)", timeout=5000)

    def test_user_page_is_shared_and_not_operator_console(self, page: Page, reference_server: str) -> None:
        page.goto(_user_url(reference_server), wait_until="domcontentloaded")

        expect(page.get_by_text("uTerm Shell").first).to_be_visible(timeout=5000)
        expect(page.locator("#statustext")).to_have_text("Connected (shared)", timeout=5000)
        expect(page.get_by_role("button", name="Take control")).to_have_count(0)
        editor = page.get_by_role("textbox", name="Demo command")
        expect(editor).to_be_visible()
        editor.fill("/status")
        editor.press("Enter")
        expect(page.locator(".xterm-rows")).to_contain_text("Session status printed below.")
        expect(editor).to_be_focused()

    def test_session_menu_on_a_narrow_screen(self, page: Page, reference_server: str) -> None:
        page.set_viewport_size({"width": 320, "height": 740})
        page.goto(_user_url(reference_server), wait_until="domcontentloaded")
        opener = page.get_by_role("button", name="Session options for uTerm Shell")
        opener.click()
        expect(page.get_by_role("link", name="Manage session")).to_be_visible()
        expect(page.get_by_role("link", name="Open in Panels")).to_be_in_viewport()
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        page.keyboard.press("Escape")
        expect(opener).to_be_focused()
        expect(opener).to_have_attribute("aria-expanded", "false")

    def test_session_page_stays_on_the_socket_it_opened(self, page: Page, reference_server: str) -> None:
        sockets: list[str] = []
        page.on("websocket", lambda socket: sockets.append(socket.url))
        page.goto(_user_url(reference_server), wait_until="domcontentloaded")

        expect(page.locator("#statustext")).to_have_text("Connected (shared)", timeout=5000)
        # Presence is what the first socket used to be closed over.
        expect(page.get_by_text("1 online")).to_be_visible(timeout=5000)
        # Longer than the page's first reconnect delay.
        page.wait_for_timeout(1500)
        assert len(sockets) == 1

    def test_operator_page_can_switch_modes_and_hijack(self, page: Page, reference_server: str) -> None:
        page.goto(_operator_url(reference_server), wait_until="domcontentloaded")

        expect(page.get_by_role("button", name="One at a time")).to_be_visible(timeout=5000)
        page.get_by_role("button", name="One at a time").click()
        expect(page.get_by_role("button", name="Take control")).to_be_visible(timeout=5000)
        expect(page.locator("#statustext")).to_have_text("Connected (watching)", timeout=5000)

        page.get_by_role("button", name="Take control").click()
        expect(page.locator("#statustext")).to_have_text("You have control", timeout=5000)

        page.get_by_role("button", name="Everyone").click()
        expect(page.locator("#statustext")).to_have_text("Connected (shared)", timeout=5000)

    def test_replay_page_loads_events_and_navigation_works(self, page: Page, reference_server: str) -> None:
        # The page reads the recording once. A server that has just started has recorded little.
        entries = f"{reference_server}/api/sessions/provide-shell/recording/entries"
        deadline = time.monotonic() + 10
        while len(page.request.get(entries, headers=_ADMIN).json()) < 2 and time.monotonic() < deadline:
            page.wait_for_timeout(50)
        page.goto(f"{reference_server}/app/replay/provide-shell", wait_until="domcontentloaded")

        # Breadcrumb shows session name and "Replay"
        expect(page.get_by_text("Replay")).to_be_visible(timeout=5000)
        expect(page.get_by_role("link", name="uTerm Shell")).to_be_visible(timeout=5000)

        # Playback controls visible
        expect(page.get_by_role("button", name="First event")).to_be_visible(timeout=5000)

        # Wait for entries to load (count goes non-zero)
        import re as _re

        expect(page.get_by_text(_re.compile(r"Event [1-9]\d* of \d+"))).to_be_visible(timeout=10000)

        # Navigate to first event and verify counter shows 1
        page.get_by_role("button", name="First event").click()
        expect(page.get_by_text("Event 1 of")).to_be_visible(timeout=5000)

        # Reload should return to the saved event without starting playback.
        page.reload(wait_until="domcontentloaded")
        expect(page.get_by_text("Event 1 of")).to_be_visible(timeout=5000)
        expect(page.get_by_role("button", name="Play", exact=True)).to_be_visible(timeout=5000)

        # Navigate forward
        page.get_by_role("button", name="Next event").click()
        expect(page.get_by_text("Event 2 of")).to_be_visible(timeout=5000)
