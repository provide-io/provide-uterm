# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Two browser views, real DeckMux presence and an in-memory SQLite incident."""

import asyncio
import sqlite3
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

from browser_assets import route
from playwright.async_api import async_playwright

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.deckmux._service import DeckMuxPresence

STAGE = """<!doctype html><meta charset=utf-8>
<style>
body{margin:0;background:#0b1019;color:#f6f5ef;font:20px system-ui}
header,footer{padding:16px 28px}
header{display:flex;align-items:center;justify-content:space-between;background:#172334}
header strong{font-size:27px}
header span{font:16px monospace;color:#c7d3e4}
main{display:flex;gap:12px;padding:12px 16px 0}
section{width:calc(50% - 6px);background:#101923}
h2{margin:0;padding:8px 14px;background:#96edd2;color:#0b1524;font-size:21px}
section+section h2{background:#e6adff}
iframe{display:block;width:100%;height:540px;border:0}
small{color:#86e8ce;letter-spacing:2px;font-weight:700}
h1{margin:6px 0 4px;font-size:34px}
p{margin:0;color:#cbd8ee;font-size:23px}
progress{width:100%;height:6px;accent-color:#96edd2;display:block}
</style>
<header><strong>uterm / The three burrito incident</strong>
<span>LAB REPLAY &nbsp; · &nbsp; SQLite + DeckMux &nbsp; · &nbsp; simulated transport</span></header>
<main><section><h2>Mina · on call</h2><iframe src="/panels.html?term=lunch"></iframe></section>
<section><h2>Jo · investigating</h2><iframe></iframe></section></main>
<progress max=120 value=0></progress>
<footer><small></small><h1></h1><p></p></footer>"""


def receipts(fixed):
    db = sqlite3.connect(":memory:")
    with db:
        db.execute("CREATE TABLE orders (request TEXT, item TEXT)")
        if fixed:
            db.execute("CREATE UNIQUE INDEX once_per_request ON orders(request)")
        lines = []
        for attempt in range(1, 4):
            cursor = db.execute(
                "INSERT INTO orders VALUES ('L42','burrito') ON CONFLICT(request) DO NOTHING"
                if fixed
                else "INSERT INTO orders VALUES ('L42','burrito')"
            )
            db.commit()
            count = db.execute("SELECT count(*) FROM orders WHERE request='L42'").fetchone()[0]
            lines.append(f"attempt {attempt}   L42   inserted {cursor.rowcount}   orders {count}")
        assert count == (1 if fixed else 3)
    db.close()
    return lines


class Lab:
    def __init__(self):
        self.dm = DeckMuxPresence(self)
        self.sockets = []
        self.updates = []
        self.tasks = []

    async def broadcast(self, worker, msg):
        for ws in self.sockets:
            ws.send(encode_control_frame(msg))

    async def join(self, ws):
        who = SimpleNamespace(subject_id=["Mina", "Jo"][len(self.sockets)])
        decoder = ControlFrameDecoder()

        async def receive(data):
            for part in decoder.feed(data):
                assert part.kind == "control", "Scrolling must never send input"
                if part.control["type"] == "presence_update":
                    self.updates.append(who.subject_id)
                    await self.dm.handle_message("lunch", ws, part.control, who)

        ws.on_message(lambda data: self.tasks.append(asyncio.create_task(receive(data))))
        sync = await self.dm.on_browser_connect("lunch", ws, "operator", who)
        self.sockets.append(ws)
        ws.send(encode_control_frame(sync))

    async def write(self, lines, color=81):
        data = "".join(f"\033[38;5;{color}m{line}\033[0m\r\n" for line in lines)
        for ws in self.sockets:
            ws.send(data)


async def run(path):
    lab = Lab()
    async with async_playwright() as pw:
        browser = await pw.chromium.launch()
        p = await browser.new_page(viewport={"width": 1600, "height": 900})
        p.set_default_timeout(5500)
        await p.add_init_script("""localStorage.setItem('provide-uterm-settings',
            JSON.stringify({fontSize:21,cols:50}))""")

        async def assets(r):
            if r.request.url == "http://localhost/":
                return await r.fulfill(content_type="text/html", body=STAGE)
            return await route(r)

        await p.route("**/*", assets)
        # Open the second frame after the first has been assigned its identity.
        await p.route_web_socket("**/*", lab.join)
        await p.goto("http://localhost/")
        await p.frames[1].locator(".shared-location").wait_for()
        await p.locator("iframe").last.evaluate("f=>f.src='/panels.html?term=lunch'")
        a, b = p.frames[1:]
        for f in (a, b):
            await f.locator(".pane-vnc .pane-btn").last.click()
            await f.locator(".shared-location").wait_for()
        if await a.locator(".pane-people").inner_text() != "Mina, Jo":
            raise RuntimeError("Wrong room")

        async def at(f):
            return await f.locator("uterm-terminal").evaluate("t=>t.viewport().top")

        frames = 0
        subtitles = ["WEBVTT\n"]

        def stamp(n):
            return f"00:{n // 240:02}:{n // 4 % 60:02}.{n % 4 * 250:03}"

        async def capture():
            nonlocal frames
            frames += 1
            if proc:
                proc.stdin.write(await p.screenshot(type="png"))

        async def scroll(f, row):
            if proc:
                await p.evaluate("""() => {
                    document.querySelector("h1").textContent="Watch the row numbers below each terminal.";
                    document.querySelector("p").textContent="The location changes as the viewport moves.";
                }""")
                start = await at(f)
                maximum = await f.locator("uterm-terminal").evaluate("t=>t.viewport().total-t.viewport().rows")
                for step in range(1, 9):
                    pos = round(start + (min(row, maximum) - start) * step / 8)
                    await f.locator("uterm-terminal").evaluate("(t,row)=>t.moveViewport(row)", pos)
                    await p.wait_for_timeout(135)
                    await capture()
            await f.locator("uterm-terminal").evaluate("(t,row)=>t.moveViewport(row)", row)
            await p.wait_for_timeout(220)

        async def click(f, title):
            await f.get_by_role("button", name=title, exact=True).click()
            await p.wait_for_timeout(170)

        proc = None
        if path:
            proc = subprocess.Popen(
                [
                    "ffmpeg",
                    "-v",
                    "error",
                    "-y",
                    "-f",
                    "image2pipe",
                    "-framerate",
                    "4",
                    "-i",
                    "-",
                    "-c:v",
                    "libx264",
                    "-threads",
                    "3",
                    "-preset",
                    "fast",
                    "-crf",
                    "17",
                    "-pix_fmt",
                    "yuv420p",
                    "-r",
                    "24",
                    "-movflags",
                    "+faststart",
                    str(path),
                ],
                stdin=subprocess.PIPE,
            )
        elapsed = 0

        async def beat(chapter, title, caption, seconds=6):
            nonlocal elapsed, frames
            subtitles.append(f"{stamp(frames)} --> {stamp(frames + seconds * 4)}\n{title}\n{caption}\n")
            frames += seconds * 4
            await p.evaluate(
                """([chapter,title,caption,n])=>{
              document.querySelector("small").textContent=chapter;
              document.querySelector("h1").textContent=title;
              document.querySelector("p").textContent=caption;
              document.querySelector("progress").value=n;
            }""",
                [chapter, title, caption, elapsed],
            )
            elapsed += seconds
            await p.wait_for_timeout(125)
            if proc:
                for tick in range(seconds):
                    await p.evaluate("n=>document.querySelector('progress').value=n", elapsed - seconds + tick + 1)
                    frame = await p.screenshot(type="png")
                    for _ in range(4):
                        proc.stdin.write(frame)

        try:
            await lab.write(
                [
                    "$ lunch --request L42 --item burrito",
                    "POST /orders     request=L42",
                    "menu price       $12.00",
                    "expected         1 burrito",
                ],
                120,
            )
            await beat(
                "01   /   THE ORDER",
                "Mina ordered one burrito.",
                "The client retries twice if it misses a receipt. What could possibly go wrong?",
            )
            before = receipts(False)
            for i, line in enumerate(before):
                await lab.write([line, "COMMIT   " + ("receipt lost" if i < 2 else "200 OK")], 215)
                await beat(
                    "01   /   THE ORDER",
                    [
                        "The database committed. The receipt got lost.",
                        "The client tried again. So did the kitchen.",
                        "Success! That will be $36.",
                    ][i],
                    [
                        "The lost reply is simulated. The insert and commit ran in SQLite.",
                        "Same request ID. A second row. Losing the reply did not undo lunch.",
                        "Three committed orders at $12 each. Only the last attempt got an OK.",
                    ][i],
                    5,
                )
            await lab.write(["", "SELECT count(*) FROM orders WHERE request='L42';", "3", ""], 203)
            for start in (0, 40, 80):
                for batch in range(start, start + 40, 5):
                    await lab.write([f"health   {i:03d}   /ready      200   OK" for i in range(batch, batch + 5)], 109)
                    await p.wait_for_timeout(55)
                    await capture()
                await beat(
                    "02   /   THE NOISE",
                    [
                        "Meanwhile, the health checks are delighted.",
                        "Still healthy. Still three burritos.",
                        "Somewhere up there is the first commit.",
                    ][start // 40],
                    [
                        "These are generated log lines. They push the useful evidence into scrollback.",
                        "A readiness check cannot count your lunch.",
                        "Both browsers see the same stream. Each has its own scroll position.",
                    ][start // 40],
                    4,
                )
            await click(a, "Share view")
            await beat(
                "03   /   FIND THE RECEIPT",
                "Mina shares her view. Jo gets a choice.",
                "Watch the controls below Jo's terminal. Jump visits once. Follow keeps the two views together.",
                7,
            )
            await scroll(a, 0)
            assert await at(a) == 0 and await at(b) > 50
            await beat(
                "03   /   FIND THE RECEIPT",
                "Mina scrolls back. Jo stays live.",
                "Share view publishes a location. Jo chooses whether to go there.",
            )
            await click(b, "Jump")
            assert await at(b) == 0
            await beat(
                "03   /   FIND THE RECEIPT",
                "“Where?” just became a button.",
                "Jo jumps to Mina's position once. Both can see three inserts for request L42.",
            )
            await scroll(a, 42)
            assert await at(b) == 0
            await beat(
                "03   /   FIND THE RECEIPT",
                "Mina moves on. Jo keeps the receipt.",
                "Jump leaves Jo free to read the original lines.",
            )
            await click(b, "Follow")
            assert await at(a) == await at(b)
            await beat(
                "04   /   FOLLOW",
                "Jo chooses Follow.",
                "Now Mina can lead a walkthrough without reading line numbers over a call.",
            )
            for row in (80, 24, 0):
                await scroll(a, row)
                assert await at(a) == await at(b)
                await beat(
                    "04   /   FOLLOW",
                    "Two views. One scroll.",
                    f"Both views now start at row {row + 1}. Neither person has typed into the terminal.",
                    3,
                )
            await b.locator(".xterm-screen").first.hover()
            await p.mouse.wheel(0, 600)
            await p.wait_for_timeout(350)
            assert await at(b) > 0
            await scroll(a, 4)
            assert await at(b) != 4
            await beat(
                "04   /   FOLLOW",
                "Jo scrolls away. The tour ends for Jo.",
                "A local scroll releases Follow. Mina can keep investigating.",
            )
            await click(a, "Stop sharing")
            assert not await b.get_by_role("button", name="Follow", exact=True).count()
            await beat(
                "04   /   FOLLOW",
                "Mina stops sharing. The location disappears.",
                "Jo still has the log. Sharing a viewport never gave Jo the keyboard.",
                7,
            )
            await scroll(a, 9999)
            await scroll(b, 9999)
            await beat(
                "05   /   FIX THE WRITE",
                "Why not just disable retries?",
                "Because the next timeout could happen before the write. A retry should be safe either way.",
                7,
            )
            await lab.write(
                [
                    "",
                    "NEW DATABASE   clean replay",
                    "CREATE UNIQUE INDEX once_per_request",
                    "  ON orders(request);",
                    "INSERT ... ON CONFLICT(request) DO NOTHING;",
                    "",
                ],
                120,
            )
            await beat(
                "05   /   FIX THE WRITE",
                "Give each request ID a unique index.",
                "On a fresh database, enforce one order per request ID. Existing duplicates would need cleanup first.",
                7,
            )
            for i, line in enumerate(receipts(True)):
                await lab.write([line], 120)
                await beat(
                    "05   /   FIX THE WRITE",
                    [
                        "First attempt. One burrito.",
                        "Second attempt. Still one burrito.",
                        "Third attempt. The kitchen has learned restraint.",
                    ][i],
                    "SQLite reports "
                    + ("one inserted row." if i == 0 else "zero new rows. The unique index caught the retry."),
                    4,
                )
            await lab.write(
                ["", "BEFORE   3 rows   $36", "AFTER    1 row    $12", "", "PASS     same request, one order"], 120
            )
            await beat(
                "06   /   THE BILL",
                "Retry the request. Not the burrito.",
                "One order survived three attempts. In production, also return the original receipt on retry.",
                8,
            )
            await asyncio.gather(*lab.tasks)
            assert set(lab.updates) == {"Mina"}
            if path:
                path.with_suffix(".vtt").write_text("\n".join(subtitles))
            print(elapsed, "caption seconds. Verified jump, follow, local exit, stop and SQL counts.")
        finally:
            if proc:
                proc.stdin.close()
                assert proc.wait() == 0
            await browser.close()


if __name__ == "__main__":
    asyncio.run(run(Path(sys.argv[1]) if len(sys.argv) > 1 else None))
