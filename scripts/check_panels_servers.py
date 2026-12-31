#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Run Chromium against the same built Panels page served by each uTerm implementation."""

from __future__ import annotations

import os
import secrets
import socket
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import TYPE_CHECKING

from playwright.sync_api import expect, sync_playwright

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from scripts.check_hosted_turns import check_hosted_turns

if TYPE_CHECKING:
    from collections.abc import Generator

    from playwright.sync_api import Browser, Page, Route

ROOT = Path(__file__).resolve().parents[1]
PKGS = ROOT / "packages"
UI = PKGS / "provide-uterm-server/src/provide/uterm/server/frontend"
RUST = PKGS / "provide-uterm-rust/target/release/uterm"
if not RUST.exists():
    RUST = PKGS / "provide-uterm-rust/target/debug/uterm"
COMMANDS = {
    "python": [sys.executable, "-m", "provide.uterm.server.cli"],
    "go": [os.environ.get("UTERM_GO_BIN", str(PKGS / "provide-uterm-go/bin/uterm")), "server"],
    "csharp": ["dotnet", str(PKGS / "provide-uterm-csharp/cmd/Uterm/bin/Release/net10.0/uterm.dll"), "server"],
    "typescript": ["node", str(PKGS / "provide-uterm-ts/bin/uterm-ts.mjs"), "server"],
    "rust": [str(RUST), "server"],
}


@contextmanager
def server(name: str, *, defaults: bool = False) -> Generator[str, None, None]:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    with TemporaryDirectory(prefix="panels-") as tmp:
        config = Path(tmp) / "server.toml"
        settings = f'''[server]
host = "127.0.0.1"
port = {port}
public_base_url = "{base}"
[auth]
mode = "header"
header_mode_acknowledged = true
worker_bearer_token = "{secrets.token_hex(24)}"
'''
        if not defaults:
            settings += """[[sessions]]
session_id = "check"
display_name = "Panels check"
connector_type = "pty"
command = "/bin/sh"
args = ["-c", 'echo Ready; while read -r line; do for i in $(seq 0 83); do echo row-$i; done; echo done-$line; done']
input_mode = "open"
auto_start = true
presence = true
"""
        config.write_text(settings)
        command = [*COMMANDS[name], "--config", str(config)]
        if name != "python":
            command.extend(["--frontend-dir", str(UI)])
        with (Path(tmp) / "server.log").open("w") as log:
            proc = subprocess.Popen(command, cwd=tmp, stdout=log, stderr=subprocess.STDOUT)
            try:
                end = time.monotonic() + 15
                while proc.poll() is None and time.monotonic() < end:
                    try:
                        with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                            break
                    except OSError:
                        time.sleep(0.1)
                else:
                    raise RuntimeError(f"server startup failed (exit {proc.poll()})")
                yield base
            finally:
                proc.terminate()
                try:
                    proc.wait(4)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def new_page(browser: Browser, user: str, errors: list[str]) -> Page:
    page = browser.new_page(
        extra_http_headers={"X-Uterm-Principal": user, "X-Uterm-Role": "admin"},
        viewport={"width": 1600, "height": 1050},
    )
    page.set_default_timeout(8000)
    page.on("pageerror", lambda error: errors.append(str(error)))
    # Resolve CDN imports to the exact npm assets. Chromium still checks integrity.
    page.route("https://**/*", lambda route: route.abort())
    files = {
        "xterm@6.0.0/lib/xterm.js": "playwright-xterm/lib/xterm.js",
        "xterm@6.0.0/css/xterm.css": "playwright-xterm/css/xterm.css",
        "addon-fit@0.11.0/lib/addon-fit.js": "@xterm/addon-fit/lib/addon-fit.js",
        "addon-web-links@0.11.0/lib/addon-web-links.js": "@xterm/addon-web-links/lib/addon-web-links.js",
    }

    def asset(route: Route) -> None:
        filename = files[route.request.url.split("/@xterm/")[1]]
        route.fulfill(path=ROOT / "node_modules" / filename, headers={"Access-Control-Allow-Origin": "*"})

    page.route("https://cdn.jsdelivr.net/npm/@xterm/**", asset)
    return page


def check_default_session(browser: Browser, base: str, name: str) -> None:
    """Use the actual server defaults. Custom fixture labels can mask stale branding."""
    errors: list[str] = []
    page = new_page(browser, "jules", errors)
    try:
        page.goto(base + "/app/session/provide-shell")
        expect(page.get_by_role("link", name="uTerm home")).to_be_visible()
        expect(page.get_by_text("ushell", exact=True).first).to_be_visible()
        expect(page.locator(".xterm-rows")).to_contain_text("ushell")
        if errors:
            raise RuntimeError(str(errors))
        if directory := os.environ.get("UTERM_CAPTURE_DIR"):
            output = Path(directory)
            output.mkdir(parents=True, exist_ok=True)
            for width in (1320, 390):
                page.set_viewport_size({"width": width, "height": 850})
                expect(page.locator(".xterm-rows")).to_contain_text("ushell")
                page.screenshot(path=output / f"{name}-{width}.png")
        field = page.get_by_role("textbox", name="Demo command")
        expect(field).to_be_visible()
        page.locator(".xterm-helper-textarea").focus()
        page.keyboard.type("/nick Jules")
        expect(field).to_have_value("/nick Jules")
        expect(page.locator(".xterm-rows")).not_to_contain_text("Jules>")
        field.press("Enter")
        expect(page.locator(".xterm-rows")).to_contain_text("Jules>")
        expect(field).to_be_focused()
    finally:
        page.context.close()


def connect(browser: Browser, base: str, user: str, errors: list[str]) -> Page:
    page = new_page(browser, user, errors)
    response = page.goto(base + "/_terminal/panels.html?term=check&fill=terminal")
    if response is None or response.body() != (UI / "panels.html").read_bytes():
        raise RuntimeError("server returned a different Panels build")
    expect(page.locator('.pane[data-state="connected"]')).to_have_count(2)
    expect(page.locator(".pane-code")).to_have_text(["T1", "T1"])
    page.wait_for_function(
        """()=>[...document.querySelectorAll("uterm-terminal")].every(e=>e.viewportText().includes("Ready"))"""
    )
    return page


def send(page: Page, message: str) -> None:
    page.locator("uterm-terminal").first.evaluate("e=>e.focusTerminal()")
    page.keyboard.insert_text(message)
    page.keyboard.press("Enter")


def await_output(page: Page, message: str) -> None:
    page.wait_for_function(
        """message=>{
      const panes=[...document.querySelectorAll("uterm-terminal")];
      return panes.length===2 && panes.every(e=>e.viewportText().includes("done-"+message));
    }""",
        arg=message,
    )


def check_replay(a: Page, b: Page) -> None:
    a.click("#capture")
    send(b, "second")
    for page in (a, b):
        await_output(page, "second")
    # Wait for a sample after both live views have rendered the response.
    timeline = a.locator("#timeline")
    latest = int(timeline.get_attribute("max") or "0")
    a.wait_for_function("n => Number(document.querySelector('#timeline').max)>n", arg=latest)
    a.click("#capture")
    a.locator("#timeline").evaluate("e=>{e.value=0;e.dispatchEvent(new Event('input'))}")
    reviews = a.locator(".review:visible > div")
    expect(reviews).to_have_count(2)
    for child in reviews.all():
        expect(child).to_contain_text("done-first")
        expect(child).not_to_contain_text("done-second")
    a.locator(".review input").first.evaluate("e=>{e.value=e.max;e.dispatchEvent(new Event('input'))}")
    expect(reviews.first).to_contain_text("done-second")
    expect(reviews.last).not_to_contain_text("done-second")
    a.get_by_label("Return this pane to live").first.click()
    expect(reviews).to_have_count(1)
    a.click("#live")
    expect(reviews).to_have_count(0)
    a.click("#discard")
    expect(a.locator("#play")).to_be_disabled()


def check_location(a: Page, b: Page) -> None:
    source = a.locator("uterm-terminal").first
    source.evaluate("e=>e.moveViewport(2)")
    a.get_by_text("Share view", exact=True).first.click()
    expect(b.get_by_label("Shared view").first.locator("option")).to_contain_text("jules")
    b.get_by_text("Jump", exact=True).first.click()
    b.wait_for_function("()=>document.querySelector('uterm-terminal').viewport().top===2")
    b.get_by_text("Follow", exact=True).first.click()
    source.evaluate("e=>e.moveViewport(13)")
    b.wait_for_function("()=>document.querySelector('uterm-terminal').viewport().top===13")
    b.get_by_text("Unfollow", exact=True).first.click()
    a.get_by_text("Stop sharing", exact=True).first.click()
    expect(b.get_by_label("Shared view").first).to_be_hidden()


def check_layout(page: Page) -> None:
    page.locator(".zoom").first.click()
    expect(page.locator(".spotlight")).to_have_count(1)
    page.keyboard.press("Escape")
    expect(page.locator(".spotlight")).to_have_count(0)
    page.click("#tour")
    expect(page.locator(".spotlight")).to_have_count(1)
    page.click("#tour")
    page.once("dialog", lambda dialog: dialog.accept("Proofreader"))
    page.locator(".runtime").first.click()
    page.click("#layouts")
    page.fill("#preset-name", "Review")
    page.click("#save")
    expect(page.locator("#problem")).to_have_text("Saved on this device.")
    page.keyboard.press("Escape")
    page.click("#panels-nautilus")
    expect(page.locator("uterm-terminal")).to_have_count(4)
    page.click("#layouts")
    page.select_option("#saved", label="Review")
    page.click("#apply")
    expect(page.locator('.pane[data-state="connected"]')).to_have_count(2)
    expect(page.locator(".runtime").first).to_have_text("Proofreader")


def check_preferences(page: Page) -> None:
    page.set_viewport_size({"width": 390, "height": 850})
    panes = page.locator(".pane")
    first = panes.first.bounding_box()
    second = panes.nth(1).bounding_box()
    if not first or not second or second["y"] < first["y"] + first["height"] - 1:
        raise AssertionError("Expected stacked panes on mobile")
    expect(page.locator(".frame-header").first).to_be_hidden()
    trigger = page.locator(".pane-preferences").first
    trigger.click()
    done = page.get_by_role("button", name="Done")
    expect(done).to_be_focused()
    page.keyboard.press("Shift+Tab")
    advanced = page.get_by_test_id("advanced-appearance").first
    expect(advanced).to_be_focused()
    expect(page.get_by_role("button", name="CRT theme")).to_be_hidden()
    advanced.press("Enter")
    expect(page.get_by_role("button", name="Code theme")).to_have_attribute("aria-pressed", "true")
    expect(page.get_by_test_id("match-app-colors").first).to_be_checked()
    page.keyboard.press("Escape")
    expect(trigger).to_be_focused()
    expect(page.locator(".settings-panel").first).to_be_hidden()
    page.set_viewport_size({"width": 1600, "height": 1050})


def check_discovery(page: Page, base: str) -> None:
    """Find a live session by name and open its workspace without entering a URL."""
    page.goto(base + "/app/")
    expect(page.get_by_text("Panels check", exact=True).first).to_be_visible()
    page.locator(".ut-commands").focus()
    page.keyboard.press("Control+k")
    search = page.get_by_role("combobox", name="Search actions")
    expect(search).to_be_focused()
    search.fill("open panels check")
    search.press("Enter")
    expect(page.locator("uterm-session")).to_be_visible()
    terminal = page.locator(".xterm-helper-textarea")
    terminal.focus()
    page.keyboard.press("Tab")
    expect(terminal).to_be_focused()
    page.keyboard.press("Control+Shift+F6")
    reader = page.get_by_role("button", name="Screen reader off")
    expect(reader).to_be_focused()
    page.keyboard.press("Enter")
    expect(page.locator(".xterm-accessibility")).to_be_attached()
    page.keyboard.press("Space")
    page.keyboard.press("Shift+Tab")
    expect(terminal).not_to_be_focused()
    page.locator(".ut-commands").click()
    search.fill("theme light")
    search.press("Enter")
    expect(page.locator("html")).to_have_attribute("data-ut-theme", "light")
    expect(page.locator(".hijack-terminal")).to_have_css("background-color", "rgb(243, 247, 248)")
    expect(page.locator(".hijack-terminal .xterm-rows")).to_have_css("color", "rgb(19, 39, 49)")
    page.locator(".ut-commands").click()
    search.fill("split")
    search.press("Enter")
    expect(page.locator('.pane[data-state="connected"]')).to_have_count(2)
    expect(page.locator("html")).to_have_attribute("data-ut-theme", "light")
    expect(page.locator(".pane .screen-inset").first).to_have_css("background-color", "rgb(243, 247, 248)")
    expect(page.locator(".pane .xterm-rows").first).to_have_css("color", "rgb(19, 39, 49)")
    page.click("#layouts")
    expect(page.locator("#starters button")).to_have_count(7)
    page.get_by_role("button", name="Pair programming").click()
    expect(page.locator("#preset-name")).to_have_value("Pair programming")
    page.keyboard.press("Escape")
    page.locator("uterm-terminal").first.evaluate("e=>e.focusTerminal()")
    page.keyboard.press("Control+k")
    expect(page.locator(".ut-palette")).to_be_hidden()


def check(browser: Browser, base: str) -> None:
    errors: list[str] = []
    try:
        a = connect(browser, base, "jules", errors)
        b = connect(browser, base, "lee", errors)
        for page in [a, b]:
            expect(page.locator(".pane-people").first).to_contain_text("jules")
            expect(page.locator(".pane-people").first).to_contain_text("lee")
        send(a, "first")
        for page in [a, b]:
            await_output(page, "first")
        check_replay(a, b)
        check_location(a, b)
        check_preferences(a)
        check_layout(a)
        check_hosted_turns(a, b)
        check_discovery(a, base)
        if errors:
            raise RuntimeError(str(errors))
    finally:
        for ctx in browser.contexts:
            ctx.close()


def main() -> None:
    names = sys.argv[1:] or list(COMMANDS)
    failed = []
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        for name in names:
            try:
                with server(name, defaults=True) as base:
                    check_default_session(browser, base, name)
                with server(name) as base:
                    check(browser, base)
            except Exception as exc:
                print(f"FAIL {name}: {exc}", flush=True)
                failed.append(name)
            else:
                print(
                    f"PASS {name}: default shell, two users, PTY, replay, jump/follow, layout, mobile settings, turn, operator follow and keyboard access",
                    flush=True,
                )
        browser.close()
    if failed:
        raise SystemExit(f"Failed: {', '.join(failed)}")


if __name__ == "__main__":
    main()
