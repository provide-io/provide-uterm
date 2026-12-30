#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Playwright coverage for the real interactive example page."""

from __future__ import annotations

import time

import httpx2
from playwright.sync_api import Page, expect


def _example_url(base_url: str) -> str:
    return f"{base_url}/hijack/hijack.html?worker=provide-shell"


def _example_reset(base_url: str, mode: str = "hijack") -> None:
    with httpx2.Client(base_url=base_url, timeout=5.0) as http:
        reset = http.post("/demo/session/provide-shell/reset")
        assert reset.status_code == 200
        switch = http.post("/demo/session/provide-shell/mode", json={"input_mode": mode})
        assert switch.status_code == 200


def _example_state(base_url: str) -> dict[str, object]:
    with httpx2.Client(base_url=base_url, timeout=5.0) as http:
        resp = http.get("/demo/session/provide-shell")
        resp.raise_for_status()
        return resp.json()


def _wait_for_example_state(
    base_url: str,
    predicate: callable,
    *,
    timeout: float = 5.0,
    interval: float = 0.05,
) -> dict[str, object]:
    deadline = time.monotonic() + timeout
    last_state = _example_state(base_url)
    while time.monotonic() < deadline:
        if predicate(last_state):
            return last_state
        time.sleep(interval)
        last_state = _example_state(base_url)
    raise AssertionError(f"example state did not satisfy predicate within {timeout:.1f}s: {last_state}")


def _navigate_example(page: Page, base_url: str) -> None:
    page.goto(_example_url(base_url), wait_until="domcontentloaded")


def _send_text(page: Page, text: str) -> None:
    field = page.locator("#inputfield")
    if not field.is_visible():
        page.locator("#kbdtoggle").click()
    field.fill(text + "\\r")
    page.get_by_role("button", name="Send").click()


class TestExamplePageSingleBrowser:
    def test_hijacked_input_updates_example_state_and_analysis(self, page: Page, example_server: str) -> None:
        _example_reset(example_server, mode="hijack")

        _navigate_example(page, example_server)
        expect(page.locator("#demo-session-status")).to_have_attribute("title", "provide-shell", timeout=5000)
        expect(page.get_by_role("button", name="Take control")).to_be_enabled(timeout=5000)
        page.get_by_role("button", name="Take control").click()
        expect(page.locator("#statustext")).to_have_text("You have control", timeout=5000)

        _send_text(page, "hello from playwright")

        state = _wait_for_example_state(
            example_server,
            lambda state: any(
                "hello from playwright" in str(entry.get("text", ""))
                for entry in state.get("transcript", [])
                if isinstance(entry, dict)
            ),
        )
        transcript = state.get("transcript", [])
        assert isinstance(transcript, list)

        assert any(
            "hello from playwright" in str(entry.get("text", "")) for entry in transcript if isinstance(entry, dict)
        )

        page.get_by_role("button", name="Analyze").click()
        expect(page.locator("#analysistext")).to_contain_text("interactive demo analysis", timeout=5000)

        page.locator("#demo-reset").click()
        expect(page.locator("#demo-session-note")).to_contain_text("Session reset.", timeout=5000)
        state_after = _example_state(example_server)
        transcript_after = state_after["transcript"]
        assert isinstance(transcript_after, list)
        assert len(transcript_after) == 2

    def test_command_flow_from_page_controls(self, page: Page, example_server: str) -> None:
        _example_reset(example_server, mode="hijack")

        _navigate_example(page, example_server)
        page.get_by_role("button", name="Take control").click()
        expect(page.locator("#statustext")).to_have_text("You have control", timeout=5000)

        for command in ("/help", "/mode open", "/mode hijack"):
            _send_text(page, command)
            if command == "/mode open":
                expect(page.locator("#statustext")).to_have_text("Connected (shared)", timeout=5000)

        expect(page.get_by_role("button", name="Take control")).to_be_enabled(timeout=5000)
        page.get_by_role("button", name="Take control").click()
        expect(page.locator("#statustext")).to_have_text("You have control", timeout=5000)
        _send_text(page, "/clear")

        state = _wait_for_example_state(
            example_server,
            lambda state: state.get("pending_banner") == "Transcript cleared.",
        )
        assert state["input_mode"] == "hijack"
        assert state["pending_banner"] == "Transcript cleared."


class TestExamplePageTwoBrowsers:
    def test_two_browser_handoff_in_exclusive_mode(self, page: Page, browser: object, example_server: str) -> None:
        _example_reset(example_server, mode="hijack")

        _navigate_example(page, example_server)
        expect(page.get_by_role("button", name="Take control")).to_be_enabled(timeout=5000)
        page.get_by_role("button", name="Take control").click()
        expect(page.locator("#statustext")).to_have_text("You have control", timeout=5000)

        ctx2 = browser.new_context()  # type: ignore[attr-defined]
        page2 = ctx2.new_page()
        try:
            _navigate_example(page2, example_server)
            expect(page2.locator("#statustext")).to_have_text("Someone else has control", timeout=5000)
            expect(page2.get_by_role("button", name="Take control")).to_be_disabled(timeout=5000)
            expect(page.locator("#demo-session-note")).to_contain_text("Choose Release")
            expect(page2.locator("#demo-session-note")).to_contain_text("You can watch")

            page.get_by_role("button", name="Release").click()
            expect(page2.get_by_role("button", name="Take control")).to_be_enabled(timeout=5000)
            page2.get_by_role("button", name="Take control").click()

            expect(page2.locator("#statustext")).to_have_text("You have control", timeout=5000)
            expect(page.locator("#statustext")).to_have_text("Someone else has control", timeout=5000)
        finally:
            page2.close()
            ctx2.close()

    def test_two_browsers_can_type_in_shared_mode(self, page: Page, browser: object, example_server: str) -> None:
        _example_reset(example_server, mode="hijack")

        _navigate_example(page, example_server)
        page.select_option("#demo-mode", "open")
        page.locator("#demo-apply").click()
        expect(page.locator("#demo-session-status")).to_contain_text("Shared input", timeout=5000)

        ctx2 = browser.new_context()  # type: ignore[attr-defined]
        page2 = ctx2.new_page()
        try:
            _navigate_example(page2, example_server)
            expect(page2.locator("#demo-session-status")).to_contain_text("Shared input", timeout=5000)
            expect(page.locator("#statustext")).to_have_text("Connected (shared)", timeout=5000)
            expect(page2.locator("#statustext")).to_have_text("Connected (shared)", timeout=5000)

            _send_text(page, "from first browser")
            _send_text(page2, "from second browser")

            state = _wait_for_example_state(
                example_server,
                lambda state: (
                    any(
                        "from first browser" in str(entry.get("text", ""))
                        for entry in state.get("transcript", [])
                        if isinstance(entry, dict)
                    )
                    and any(
                        "from second browser" in str(entry.get("text", ""))
                        for entry in state.get("transcript", [])
                        if isinstance(entry, dict)
                    )
                ),
            )
            transcript = state.get("transcript", [])
            assert isinstance(transcript, list)

            assert any(
                "from first browser" in str(entry.get("text", "")) for entry in transcript if isinstance(entry, dict)
            )
            assert any(
                "from second browser" in str(entry.get("text", "")) for entry in transcript if isinstance(entry, dict)
            )
        finally:
            page2.close()
            ctx2.close()
