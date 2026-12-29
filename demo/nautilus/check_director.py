# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Exercise the built panels UI with offline browser fixtures."""

import re
import sys
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import sync_playwright

root = Path.cwd()
dist = root / "packages/provide-uterm-server/src/provide/uterm/server/frontend"


def route(r):
    url = urlsplit(r.request.url)
    if url.hostname == "localhost":
        file = dist / url.path.lstrip("/")
    elif url.hostname == "cdn.jsdelivr.net":
        file = root / "node_modules" / re.sub(r"@[0-9.]+/", "/", url.path.removeprefix("/npm/"))
        if "/xterm@" in url.path:
            file = root / "node_modules/playwright-xterm" / Path(*file.parts[-2:])
    elif url.hostname == "fonts.googleapis.com":
        return r.fulfill(content_type="text/css", body="")
    else:
        return r.abort()
    if not file.is_file():
        return r.abort()
    return r.fulfill(path=file, headers={"access-control-allow-origin": "*"})


with sync_playwright() as pw:
    browser = pw.chromium.launch()
    p = browser.new_page(viewport={"width": 1280, "height": 768})
    p.set_default_timeout(3500)
    sockets = []
    sent = []

    def connected(ws):
        sockets.append(ws)
        ws.on_message(lambda msg: sent.append(msg))

    p.route_web_socket("**/*", connected)
    p.route("**/*", route)
    errors = []
    p.on("pageerror", lambda e: errors.append(str(e)))
    p.on("console", lambda m: print(m.text[:230]) if m.type == "error" else None)
    p.goto("http://localhost/panels.html?term=edge,queue,monitor")
    # Synthetic canvas only. The live RFB path is covered separately.
    p.evaluate("""() => {
        const pane=document.querySelector('.pane-vnc');
        const c=document.createElement('canvas');
        pane.querySelector('.pane-screen').append(c);
        c.getContext('2d').fillRect(0,0,20,20);
        pane.dataset.state='connected';
    }""")
    p.click("#capture")
    p.click("#capture")
    p.click("#play")
    p.wait_for_function("document.querySelector('.review img')?.naturalWidth === 300")
    p.click("#discard")
    assert not p.locator(".review img").count()
    p.click("#layouts")
    p.fill("#preset-json", Path("demo/nautilus/incident.json").read_text())
    p.fill("#preset-name", "Incident")
    p.click("#save")
    p.click("#apply")
    p.wait_for_function("document.querySelector('#stats').textContent.includes('3/3')")
    channels = sockets[-3:]
    for i, ws in enumerate(channels):
        ws.send("Fixture · " + ["gateway", "queue", "observer"][i] + "\r\n\x1b[33mwaiting\x1b[0m")
    p.wait_for_timeout(250)
    p.click("#capture")
    for ws in channels:
        ws.send("\r\n\x1b[32mrecovered\x1b[0m")
    p.wait_for_timeout(1130)
    p.click("#capture")
    p.click("#play")
    p.click("#play")

    assert all("waiting" in t and "recovered" not in t for t in p.locator(".review div").all_text_contents())
    p.locator(".review input").first.press("End")
    assert ["recovered" in t for t in p.locator(".review div").all_text_contents()] == [True, False, False]
    if len(sys.argv) > 1:
        p.screenshot(path=sys.argv[1])
    assert p.locator(".pane-screen[inert]").count() == 3
    p.keyboard.type("abc")
    assert not any("input" in str(msg) for msg in sent)
    p.locator(".review button").first.click()
    assert p.locator(".pane-screen[inert]").count() == 2
    p.click("#live")
    p.click("#tour")
    p.wait_for_timeout(400)
    assert p.locator(".spotlight").bounding_box()["width"] > 1200
    p.keyboard.press("Escape")
    assert not p.locator(".spotlight").count()
    p.click("#panels-nautilus")
    assert p.locator("#play").is_disabled()
    channels[0].send("\r\nstill here")
    p.wait_for_function("document.querySelector('uterm-terminal').viewportText().includes('still here')")
    assert not errors, errors
    print("Layout, canvas, terminal replay, focus and split checks passed.")
    browser.close()
