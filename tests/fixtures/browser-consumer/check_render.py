#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise the independently bundled browser packages in Chromium."""

import os
from pathlib import Path
from uuid import uuid4

from playwright.sync_api import Route, expect, sync_playwright


def main() -> None:
    dist = Path(__file__).resolve().parent / "dist"
    origin = f"https://{uuid4().hex}.invalid/"
    assets = {
        origin + path.relative_to(dist).as_posix(): path
        for path in dist.rglob("*")
        if path.is_file() and not path.is_symlink()
    }
    assets[origin] = assets[origin + "index.html"]

    def serve(route: Route) -> None:
        path = assets.get(route.request.url)
        if path is None:
            route.abort()
        else:
            route.fulfill(path=path)

    errors: list[str] = []
    with sync_playwright() as playwright:
        # Hosted Ubuntu permits Chrome's installed sandbox profile. Use the
        # Playwright-managed Chromium everywhere else, including local Linux.
        hosted_linux = os.getenv("GITHUB_ACTIONS") == "true" and os.getenv("RUNNER_OS") == "Linux"
        channel = "chrome" if hosted_linux else None
        with playwright.chromium.launch(headless=True, chromium_sandbox=True, channel=channel) as browser:
            page = browser.new_page(service_workers="block")
            page.route("**/*", serve)
            page.on("pageerror", lambda error: errors.append(error.message))
            page.goto(origin)
            if errors:
                raise RuntimeError(errors)
            expect(page.get_by_role("heading", name="Consumer Reports", exact=True)).to_be_visible()
            for tag in ("uterm-terminal", "uterm-session"):
                if not page.evaluate("tag => Boolean(customElements.get(tag))", tag):
                    raise RuntimeError(f"Missing custom element {tag}")
            theme = page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--bg-primary').trim()")
            if theme != "#010203" or errors:
                raise RuntimeError(f"Unexpected theme {theme!r} or page errors {errors}")
    print("Browser consumer rendered with both custom elements and the configured theme.")


if __name__ == "__main__":
    main()
