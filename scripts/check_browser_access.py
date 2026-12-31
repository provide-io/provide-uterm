#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise built uTerm screens in Playwright with a local axe-core distribution."""

from __future__ import annotations

import argparse
import sys
from pathlib import Path
from typing import TYPE_CHECKING

from playwright.sync_api import Error as PlaywrightError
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
        expect(reader).to_be_in_viewport(timeout=1000)
        page.keyboard.press("Enter")
        expect(page.locator(".xterm-accessibility").first).to_be_attached()
        expect(page.get_by_role("button", name="Screen reader on")).to_have_attribute("aria-pressed", "true")
        page.keyboard.press("Space")
        expect(reader).to_have_attribute("aria-pressed", "false")
        page.keyboard.press(key)
        if key == "Escape":
            expect(terminal).to_be_focused()
        else:
            expect(reader).to_be_hidden(timeout=1000)
            expect(terminal).not_to_be_focused()


def rendering(page: Page, view: str, reduced: bool, errors: list[str]) -> None:
    """Check reflow outside two-dimensional content and respect reduced motion."""
    result = page.evaluate("""() => {
      const root = document.documentElement;
      const dialogs = [...document.querySelectorAll('dialog[open]')];
      return {
        overflow: [root, ...dialogs].filter(el => el.scrollWidth > el.clientWidth + 1)
          .map(el => [el.tagName, el.scrollWidth, el.clientWidth]),
        reduced: matchMedia('(prefers-reduced-motion: reduce)').matches,
        motion: document.getAnimations().filter(a => a.playState === 'running' &&
          a.effect?.getTiming().duration > 1 && a.animationName)
          .map(a => a.animationName)
      };
    }""")
    if result["overflow"]:
        errors.append(f"{view} horizontal overflow {result['overflow']}")
    if reduced and (not result["reduced"] or result["motion"]):
        errors.append(f"{view} reduced motion {result}")


def check_view(page: Page, name: str, label: str, reduced: bool, errors: list[str]) -> None:
    expect(page.get_by_role("button", name="Find an action")).to_be_visible()
    if name in {"operator", "session"}:
        expect(page.locator(".dm-avatar-wrap")).to_have_count(2)
    if name == "panels":
        expect(page.locator('.pane[data-state="connected"]')).to_have_count(2)
    rendering(page, label, reduced, errors)
    scan(page, label, errors)
    if name in {"operator", "session", "panels", "terminal", "shared"}:
        keyboard(page)
    if name == "dashboard":
        page.keyboard.press("Control+k")
        search = page.get_by_role("combobox", name="Search actions")
        expect(search).to_be_focused()
        expect(search).to_be_in_viewport(timeout=1000)
        page.keyboard.press("ArrowDown")
        expect(search).to_have_attribute("aria-activedescendant", "ut-option-1")
        rendering(page, f"{label} commands", reduced, errors)
        scan(page, f"{label} commands", errors)
        page.keyboard.press("Escape")
        expect(page.get_by_test_id("command-palette")).to_be_hidden()
    if name == "panels":
        page.get_by_role("button", name="Layouts", exact=True).press("Enter")
        expect(page.get_by_role("dialog", name="Workspace layouts")).to_be_visible()
        rendering(page, f"{label} layouts", reduced, errors)
        scan(page, f"{label} layouts", errors)
        page.keyboard.press("Escape")
        expect(page.locator("#layouts")).to_be_focused()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axe", type=Path, help="Path to a local axe.min.js")
    parser.add_argument("--browser", choices=("chromium", "firefox", "webkit"), default="chromium")
    parser.add_argument("--executable", type=Path, help="Optional compatible Playwright browser executable")
    parser.add_argument("--reduced-motion", action="store_true", help="Check the reduced-motion preference")
    parser.add_argument(
        "--zoom",
        action="store_true",
        help="Add 200%% and 400%% layout viewport equivalents of 1280x1024 (reflow, not native browser zoom)",
    )
    args = parser.parse_args()
    engine = args.axe.read_text(encoding="utf-8")
    errors: list[str] = []
    profiles = [(1320, 850, "dark"), (390, 850, "light"), (320, 850, "contrast")]
    if args.zoom:
        profiles.extend([(640, 512, "light"), (320, 256, "dark")])
    with sync_playwright() as pw, server("python") as base:
        for width, height, theme in profiles:
            # Start fresh to avoid carrying WebKit accessibility trees across profiles.
            browser = getattr(pw, args.browser).launch(executable_path=args.executable)
            print(args.browser, browser.version, "reduced motion", args.reduced_motion, flush=True)
            peer = new_page(browser, "Mina", errors)
            peer.goto(base + "/app/session/check")
            page = new_page(browser, "Jules", errors)
            page.emulate_media(reduced_motion="reduce" if args.reduced_motion else "no-preference")
            page.set_viewport_size({"width": width, "height": height})
            # Exercise the saved preference before first paint, as on a return visit.
            page.add_init_script(f"localStorage.setItem('uterm.interface.theme', '{theme}')")
            for name, path in VIEWS.items():
                label = f"{args.browser} {width}x{height} {theme} {name}"
                try:
                    page.goto(base + path)
                    expect(page.locator("html")).to_have_attribute("data-ut-theme", theme)
                    page.evaluate(engine + ";void 0")
                    check_view(page, name, label, args.reduced_motion, errors)
                except (AssertionError, PlaywrightError) as exc:
                    print(label, "failed", str(exc).splitlines()[0], flush=True)
                    errors.append(f"{label} {exc}")
            browser.close()
    if errors:
        raise SystemExit("\n".join(errors))


if __name__ == "__main__":
    main()
