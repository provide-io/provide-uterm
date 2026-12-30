#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise built uTerm screens in Chromium with a local axe-core distribution."""

from __future__ import annotations

import argparse
import sys
from pathlib import Path
from typing import TYPE_CHECKING

from playwright.sync_api import expect, sync_playwright

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from scripts.check_panels_servers import new_page, server

if TYPE_CHECKING:
    from playwright.sync_api import Page

VIEWS = {
    "dashboard": "/app/",
    "connect": "/app/connect",
    "operator": "/app/operator/check",
    "session": "/app/session/check",
    "replay": "/app/replay/check",
    "panels": "/_terminal/panels.html?term=check&fill=terminal",
    "terminal": "/_terminal/terminal.html?worker_id=check&role=browser",
    "shared": "/_terminal/hijack.html?worker=check",
    "desktop": "/_terminal/vnc.html",
}


def scan(page: Page, view: str, errors: list[str]) -> None:
    """Report violations without treating untested criteria as passes."""
    result = page.evaluate("""async () => {
      const report = await axe.run({runOnly:{type:'tag', values:[
        'wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa','best-practice'
      ]}});
      return {
        problems: report.violations.map(r=>[r.id,r.nodes.map(n=>[n.target,n.failureSummary])]),
        review: report.incomplete.map(r=>r.id)
      };
    }""")
    print(view, "violations", len(result["problems"]), "manual review", result["review"], flush=True)
    if result["problems"]:
        errors.append(f"{view} {result['problems']}")


def keyboard(page: Page) -> None:
    terminal = page.locator(".xterm-helper-textarea").first
    expect(terminal).to_have_attribute("aria-keyshortcuts", "Control+Shift+F6")
    terminal.focus()
    for key in ("Tab", "Escape"):
        page.keyboard.press(key)
        expect(terminal).to_be_focused()
    for key in ("Escape", "Shift+Tab", "Tab"):
        terminal.focus()
        page.keyboard.press("Control+Shift+F6")
        reader = page.get_by_role("button", name="Screen reader off")
        expect(reader).to_be_focused()
        page.keyboard.press("Enter")
        expect(page.locator(".xterm-accessibility").first).to_be_attached()
        page.keyboard.press("Space")
        page.keyboard.press(key)
        if key == "Escape":
            expect(terminal).to_be_focused()
        else:
            expect(terminal).not_to_be_focused()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axe", type=Path, help="Path to a local axe.min.js")
    args = parser.parse_args()
    engine = args.axe.read_text(encoding="utf-8")
    errors: list[str] = []
    with sync_playwright() as pw, server("python") as base:
        browser = pw.chromium.launch()
        page = new_page(browser, "Jules", errors)
        peer = new_page(browser, "Mina", errors)
        peer.goto(base + "/app/session/check")
        for width, theme in ((1320, "dark"), (390, "light"), (320, "contrast")):
            page.set_viewport_size({"width": width, "height": 850})
            for name, path in VIEWS.items():
                page.goto(base + path)
                expect(page.get_by_role("button", name="Find an action")).to_be_visible()
                page.evaluate("theme=>document.documentElement.dataset.utTheme=theme", theme)
                page.evaluate(engine + ";void 0")
                if name in {"operator", "session"}:
                    expect(page.locator(".dm-avatar-wrap")).to_have_count(2)
                if name == "panels":
                    expect(page.locator('.pane[data-state="connected"]')).to_have_count(2)
                scan(page, f"{width} {name}", errors)
                if name in {"operator", "session", "panels", "terminal"}:
                    keyboard(page)
                if name == "dashboard":
                    page.keyboard.press("Control+k")
                    search = page.get_by_role("combobox", name="Search actions")
                    expect(search).to_be_focused()
                    page.keyboard.press("ArrowDown")
                    expect(search).to_have_attribute("aria-activedescendant", "ut-option-1")
                    scan(page, f"{width} commands", errors)
                    page.keyboard.press("Escape")
                    expect(page.get_by_test_id("command-palette")).to_be_hidden()
                if name == "panels":
                    page.get_by_role("button", name="Layouts", exact=True).press("Enter")
                    expect(page.get_by_role("dialog", name="Workspace layouts")).to_be_visible()
                    scan(page, f"{width} layouts", errors)
                    page.keyboard.press("Escape")
                    expect(page.locator("#layouts")).to_be_focused()
        browser.close()
    if errors:
        raise SystemExit("\n".join(errors))


if __name__ == "__main__":
    main()
