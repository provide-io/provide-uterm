#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The styles that reach the terminal of every page that shows one.

A page's stylesheet ends at the shadow root of ``<uterm-session>``. Without
xterm.css in there the terminal shows what it only works with, the box it types
into and the letters it measures, and they push the screen down.
"""

from __future__ import annotations

import pytest
from playwright.sync_api import Page, expect

#: Pages with a terminal, by the server that has them. The first three show it in a shadow root.
_PAGES = [
    ("reference_server", "/app/session/provide-shell"),
    ("reference_server", "/app/operator/provide-shell"),
    ("example_server", "/hijack/hijack.html?worker=provide-shell"),
    ("example_server", "/hijack/terminal.html"),
    ("example_server", "/hijack/panels.html?term=provide-shell"),
]


@pytest.mark.parametrize(("server", "path"), _PAGES)
def test_a_terminal_hides_what_it_only_works_with(
    page: Page, request: pytest.FixtureRequest, server: str, path: str
) -> None:
    page.goto(request.getfixturevalue(server) + path, wait_until="domcontentloaded")

    terminal = page.locator(".xterm").first
    expect(terminal.locator(".xterm-helper-textarea")).to_have_css("opacity", "0", timeout=10000)
    expect(terminal.locator(".xterm-char-measure-element").first).to_have_css("visibility", "hidden")
    expect(terminal.locator(".xterm-viewport")).to_have_css("position", "absolute")
    # The first row is at the top. Both read at once: the page may still move the terminal.
    top = "getBoundingClientRect().top"
    assert terminal.evaluate(f"(t) => t.querySelector('.xterm-rows').{top} - t.{top}") == 0


@pytest.mark.parametrize("width", [1280, 390])
def test_the_toast_over_a_terminal_has_its_style(page: Page, reference_server: str, width: int) -> None:
    page.set_viewport_size({"width": width, "height": 720})
    page.goto(f"{reference_server}/app/session/provide-shell", wait_until="domcontentloaded")

    page.locator("uterm-presence-bar .dm-avatar").first.click(timeout=10000)
    page.get_by_role("button", name="Take turn").click(timeout=4000)

    toast = page.locator(".dm-toast")
    expect(toast).to_have_css("background-color", "rgb(12, 28, 23)", timeout=5000)
    expect(toast).to_have_css("border-top-color", "rgb(146, 255, 191)")
    expect(page.locator(".dm-toast-container")).to_have_css("position", "absolute")
    # Nobody's keys wait, so no label for them.
    expect(page.locator(".dm-keystroke-queue")).to_have_count(0)
    # Over the terminal's corner, and all of it to be seen.
    box = toast.bounding_box()
    terminal = page.locator(".hijack-terminal").bounding_box()
    assert box is not None and terminal is not None
    assert box["x"] >= 0 and box["x"] + box["width"] <= width
    assert terminal["y"] < box["y"] < terminal["y"] + 20


@pytest.mark.parametrize(("server", "path"), _PAGES)
def test_keyboard_can_leave_terminal_and_toggle_screen_reader(
    page: Page, request: pytest.FixtureRequest, server: str, path: str
) -> None:
    page.goto(request.getfixturevalue(server) + path, wait_until="domcontentloaded")
    entry = page.locator(".xterm-helper-textarea").first
    expect(entry).to_have_attribute("aria-keyshortcuts", "Control+Shift+F6")
    entry.focus()
    page.keyboard.press("Escape")
    expect(entry).to_be_focused()
    page.keyboard.press("Tab")
    # The built-in demo edits whole lines in a separate native field.
    demo = page.locator(".ut-demo-input").first
    if demo.is_visible():
        expect(demo).to_be_focused()
        entry.focus()
    else:
        expect(entry).to_be_focused()
    page.keyboard.press("Control+Shift+F6")
    toggle = page.locator(".ut-terminal-access button").first
    expect(toggle).to_be_focused()
    page.keyboard.press("Enter")
    expect(toggle).to_have_attribute("aria-pressed", "true")
    expect(page.locator(".xterm-accessibility").first).to_be_attached()
    page.keyboard.press("Space")
    expect(toggle).to_have_attribute("aria-pressed", "false")
    page.keyboard.press("Escape")
    expect(entry).to_be_focused()
    for key in ("Shift+Tab", "Tab"):
        entry.focus()
        page.keyboard.press("Control+Shift+F6")
        expect(toggle).to_be_focused()
        page.keyboard.press(key)
        expect(toggle).not_to_be_focused()
        expect(entry).not_to_be_focused()
