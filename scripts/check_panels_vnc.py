#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Route two real noVNC canvases through each local server, then exercise replay.

Build the CLI servers and frontend as for check_panels_servers.py. Run with
python scripts/check_panels_vnc.py [python go csharp rust typescript].
Requires a local uterm-test-vnc Docker image and Playwright Chromium.
"""

from __future__ import annotations

import secrets
import socket
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import TYPE_CHECKING

from playwright.sync_api import sync_playwright

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from scripts import prove_uterm_vnc_console as lab
from scripts.check_panels_servers import COMMANDS, UI, new_page

if TYPE_CHECKING:
    from collections.abc import Generator

    from playwright.sync_api import Browser

KIOSK = """
export DISPLAY=:99
Xvfb :99 -screen 0 640x360x24 -ac -nolisten tcp -noreset &
until xsetroot -solid blue 2>/dev/null; do sleep .1; done
exec x11vnc -display :99 -forever -shared -rfbport 5900 -nopw -noxdamage -nocursor -quiet
"""


@contextmanager
def desktop() -> Generator[tuple[str, int]]:
    port = lab._free_port()
    cid = subprocess.check_output(
        [
            "docker",
            "run",
            "-d",
            "--pull=never",
            "--memory=800m",
            "--memory-swap=800m",
            "--pids-limit=160",
            "-p",
            f"127.0.0.1:{port}:5900",
            "--entrypoint",
            "sh",
            "uterm-test-vnc",
            "-c",
            KIOSK,
        ],
        text=True,
    ).strip()
    try:
        until = time.monotonic() + 12
        while time.monotonic() < until:
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=1) as connection:
                    if connection.recv(4, socket.MSG_WAITALL) == b"RFB ":
                        break
            except OSError:
                pass
            time.sleep(0.1)
        else:
            raise RuntimeError("Local RFB service did not start")
        yield cid, port
    finally:
        subprocess.run(["docker", "rm", "-f", cid], check=True, stdout=subprocess.DEVNULL)


def paint(cid: str, color: str) -> None:
    subprocess.run(["docker", "exec", cid, "xsetroot", "-display", ":99", "-solid", color], check=True)


@contextmanager
def server(name: str, rfb: int) -> Generator[tuple[str, str]]:
    port = lab._free_port()
    base = f"http://127.0.0.1:{port}"
    with TemporaryDirectory(prefix="panels-vnc-") as tmp:
        cfg = Path(tmp) / "config.toml"
        lab.write_server_config(
            cfg, host="127.0.0.1", port=port, plain_port=rfb, tls_port=lab._free_port(), token=secrets.token_hex(32)
        )
        # Bind the shell to the same tenant as the graphical target and local reviewer.
        cfg.write_text(cfg.read_text().replace("[[sessions]]", '[[sessions]]\ntenant_id = "lab"\npresence = true'))
        session = cfg.read_text().split("[[sessions]]")[1].split("[[graphical_targets]]")[0]
        cfg.write_text(cfg.read_text() + "\n[[sessions]]" + session.replace(lab.SERVER_SESSION, "bob-shell"))
        cmd = [*COMMANDS[name], "--config", str(cfg)]
        if name != "python":
            cmd.extend(["--frontend-dir", str(UI)])
        with (Path(tmp) / "server.log").open("w") as output:
            proc = subprocess.Popen(cmd, cwd=tmp, stdout=output, stderr=subprocess.STDOUT)
            try:
                lab.wait_http(base + "/_terminal/panels.html", timeout=6)
                lease = lab.wait_worker_and_acquire(base, timeout=6)
                yield base, lease
            finally:
                proc.terminate()
                try:
                    proc.wait(4)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


# Compare a pixel on each actual VNC canvas or JPEG sample. A channel threshold
# lets browser JPEG rounding and the RFB quality level differ across platforms.
MATCH = """([selector,channels])=>{
 const images=Array.from(document.querySelectorAll(selector));
 return images.length===channels.length && images.every((source,i)=>{
   if(source instanceof HTMLImageElement && !source.naturalWidth)return false;
   if(source.width===0)return false;
   const c=document.createElement("canvas");
   c.width=c.height=1;
   const ctx=c.getContext('2d');
   ctx.drawImage(source,10,10,1,1,0,0,1,1);
   const sample=ctx.getImageData(0,0,1,1).data;
   return sample[channels[i]]>200 && sample[(channels[i]+1)%3]<40 && sample[(channels[i]+2)%3]<40;
 });
}"""


def check_pointer(browser: Browser, base: str, params: str, errors: list[str]) -> None:
    pages = []
    try:
        for name in ("alice", "bob"):
            page = new_page(browser, name, errors)
            pages.append(page)
            page.set_extra_http_headers({**lab.ADMIN_HEADERS, "x-uterm-principal": name})
            page.context.add_cookies(
                [
                    {"name": "uterm_" + k, "value": v, "url": base}
                    for k, v in [("principal", name), ("role", "admin"), ("tenant", "lab")]
                ]
            )
            if name == "bob":
                status, payload = lab.http_json(
                    "POST",
                    base + "/worker/bob-shell/hijack/acquire",
                    headers={**lab.ADMIN_HEADERS, "x-uterm-principal": name},
                    body={"owner": name, "lease_s": 120},
                )
                assert status == 200 and isinstance(payload, dict)
                params = f"bob-shell~{payload['hijack_id']}~{lab.TARGET_PLAIN}"
            page.goto(base + "/_terminal/panels.html?vnc=" + params + "&term=" + lab.SERVER_SESSION)
            page.get_by_test_id("desktop-point").wait_for()
        alice, bob = pages
        point = alice.get_by_test_id("desktop-point")
        point.click()
        point.press("ArrowRight")
        follow = bob.get_by_test_id("desktop-follow")
        follow.wait_for()
        follow.select_option(index=1)
        bob.wait_for_function(
            """()=>document.querySelector(".pane-vnc canvas").style.transformOrigin.startsWith("55")"""
        )
        for page in pages:
            assert page.get_by_test_id("vnc-desktop").evaluate("c=>c.inert")
            assert page.get_by_test_id("desktop-marker").is_visible()
        assert bob.get_by_test_id("vnc-desktop").evaluate("c=>c.style.transform") == "scale(2)"
        follow.press("Escape")
        assert not bob.get_by_test_id("vnc-desktop").evaluate("c=>c.inert")
        follow.select_option(index=1)
        point.press("Escape")
        follow.wait_for(state="hidden")
        for page in pages:
            assert page.get_by_test_id("vnc-desktop").evaluate("c=>!c.inert && !c.style.transform")
    finally:
        for page in pages:
            page.close()


def check(browser: Browser, base: str, lease: str, cid: str) -> None:
    page = browser.new_page(extra_http_headers=lab.ADMIN_HEADERS, viewport={"width": 1500, "height": 920})
    page.set_default_timeout(6500)
    page.route("**/*", lambda route: route.continue_() if route.request.url.startswith(base + "/") else route.abort())
    page.context.add_cookies(
        [
            {"name": "uterm_" + k, "value": v, "url": base}
            for k, v in [("principal", "alice"), ("role", "admin"), ("tenant", "lab")]
        ]
    )
    errors: list[str] = []
    page.on("pageerror", lambda err: errors.append(str(err)))

    def match(selector: str, channels: list[int]) -> None:
        page.wait_for_function(MATCH, arg=[selector, channels])

    live = ".pane-screen canvas"
    review = ".review img"
    try:
        paint(cid, "blue")
        params = f"{lab.SERVER_SESSION}~{lease}~{lab.TARGET_PLAIN}"
        check_pointer(browser, base, params, errors)
        response = page.goto(base + "/_terminal/panels.html?vnc=" + params)
        if response is None or response.body() != (UI / "panels.html").read_bytes():
            raise RuntimeError("server returned a different Panels build")
        match(live, [2, 2])
        assert page.locator('.pane-vnc[data-state="connected"]').count() == 2
        desktop_canvas = page.get_by_test_id("vnc-desktop").first
        desktop_canvas.focus()
        desktop_canvas.press("Control+Shift+F6")
        assert page.locator(".pane-bar button:focus").count() == 1
        page.click("#capture")
        paint(cid, "red")
        match(live, [0, 0])
        # Wait for a sample strictly after the red frame was received.
        page.wait_for_function(
            "n=>Number(document.querySelector('#timeline').max)>n",
            arg=int(page.get_attribute("#timeline", "max") or "0"),
        )
        page.click("#capture")
        # Pause in the same event-loop turn so a slow driver cannot cross a sample boundary.
        page.locator("#play").evaluate("btn=>{btn.click();btn.click()}")
        assert page.locator("#play").inner_text() == "Play"
        match(review, [2, 2])
        page.locator(".review input").first.press("End")
        match(review, [0, 2])
        page.locator("#timeline").press("End")
        match(review, [0, 0])
        # Replay from the end should start at blue and advance to red automatically.
        page.click("#play")
        match(review, [2, 2])
        match(review, [0, 0])
        page.wait_for_function("document.querySelector('#play').textContent === 'Play'")
        paint(cid, "blue")
        match(live, [2, 2])
        match(review, [0, 0])
        page.click("#live")
        assert page.locator(".pane-screen[inert], .review:not([hidden]), .review img").count() == 0
        match(live, [2, 2])
        page.click("#discard")
        assert page.locator("#play").is_disabled()
        page.set_viewport_size({"width": 390, "height": 850})
        page.goto(
            f"{base}/_terminal/vnc.html?worker_id={lab.SERVER_SESSION}&hijack_id={lease}"
            f"&target_id={lab.TARGET_PLAIN}&view_only=1"
        )
        match("#vnc-screen canvas", [2])
        assert "View only" in page.locator("#vnc-detail").inner_text()
        disconnect = page.locator("#vnc-disconnect")
        bounds = disconnect.bounding_box()
        assert bounds and bounds["x"] >= 0 and bounds["x"] + bounds["width"] <= 390
        disconnect.click()
        page.locator('#vnc-status[data-state="disconnected"]').wait_for()
        assert not errors, errors
    finally:
        page.close()


def main() -> None:
    failures = []
    with desktop() as (cid, port), sync_playwright() as pw:
        browser = pw.chromium.launch()
        for name in sys.argv[1:] or list(COMMANDS):
            lease = ""
            try:
                with server(name, port) as (base, lease):
                    check(browser, base, lease, cid)
                print(
                    f"PASS {name}: two operators, pointer, follow, record, local/global scrub, live, clear and phone disconnect",
                    flush=True,
                )
            except Exception as e:
                detail = str(e).replace(lease, "[lease]") if lease else str(e)
                print(name, "FAIL", detail[:300], flush=True)
                failures.append(name)
        browser.close()
    if failures:
        raise SystemExit(f"VNC checks failed for {failures}")


if __name__ == "__main__":
    main()
