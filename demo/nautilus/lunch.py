# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Two browser views, real DeckMux presence and an in-memory SQLite incident."""

import argparse
import asyncio
import random
import sqlite3
from pathlib import Path
from types import SimpleNamespace

from browser_assets import route
from playwright.async_api import async_playwright
from reel import Reel

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.deckmux._service import DeckMuxPresence

STAGE = """<!doctype html><meta charset=utf-8>
<style>body{margin:0;display:flex;background:#0b0f14}
iframe{display:block;width:800px;height:540px;border:0}</style>
<iframe src="/panels.html?term=lunch"></iframe><iframe></iframe>"""


def scenario(seed):
    rng = random.Random(seed)
    lead, peer = rng.sample(["Mina", "Jo", "Bea", "Ari", "Leo", "Max", "Kim", "Sam", "Tess", "Paz"], 2)
    item = rng.choice(["burrito", "taco", "waffle", "dumpling", "bagel", "donut"])
    return {
        "seed": seed,
        "lead": lead,
        "peer": peer,
        "item": item,
        "price": rng.randrange(4, 16),
        "request": f"L{rng.randrange(100, 999)}",
        "middle": rng.randrange(35, 55),
        "far": rng.randrange(78, 106),
        "near": rng.randrange(14, 30),
        "service": rng.choice(["grill", "cashier", "delivery", "pantry"]),
    }


def receipts(fixed, case):
    db = sqlite3.connect(":memory:")
    db.execute("CREATE TABLE orders (request TEXT, item TEXT)")
    if fixed:
        db.execute("CREATE UNIQUE INDEX once_per_request ON orders(request)")
    sql = "INSERT INTO orders VALUES (?, ?)"
    if fixed:
        sql += " ON CONFLICT(request) DO NOTHING"
    try:
        for attempt in range(1, 4):
            cursor = db.execute(sql, (case["request"], case["item"]))
            db.commit()
            count = db.execute("SELECT count(*) FROM orders WHERE request=?", (case["request"],)).fetchone()[0]
            assert count == (1 if fixed else attempt)
            yield f"attempt {attempt}   {case['request']}   inserted {cursor.rowcount}   orders {count}", count
    finally:
        db.close()


class Lab:
    def __init__(self, case):
        self.case = case
        self.dm = DeckMuxPresence(self)
        self.sockets = []
        self.updates = []
        self.tasks = []

    async def broadcast(self, worker, msg):
        for ws in self.sockets:
            ws.send(encode_control_frame(msg))

    async def join(self, ws):
        who = SimpleNamespace(subject_id=[self.case["lead"], self.case["peer"]][len(self.sockets)])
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


async def run(path, seed, video):
    case = scenario(seed)
    rng = random.Random(seed)
    lab = Lab(case)
    reel = Reel(path, case)
    price = case["price"]

    def text(line):
        return (
            line.replace("Jo", "@peer")
            .replace("Mina", case["lead"])
            .replace("@peer", case["peer"])
            .replace("burrito", case["item"])
            .replace("L42", case["request"])
            .replace("$12", f"${price}")
            .replace("$36", f"${3 * price}")
        )

    async with async_playwright() as pw:
        browser = await pw.chromium.launch(args=["--disable-gpu", "--disable-lcd-text"])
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
        if await a.locator(".pane-people").inner_text() != text("Mina, Jo"):
            raise RuntimeError("Wrong room")

        async def at(f):
            return await f.locator("uterm-terminal").evaluate("t=>t.viewport().top")

        await p.mouse.move(0, 700)
        for f in (a, b):
            await f.add_style_tag(
                content="*{animation:none!important;transition:none!important} .xterm-viewport{scroll-behavior:auto!important} .xterm .scrollbar{opacity:1!important} .pane,.pane *{border-radius:0!important} .pane:focus-within{outline:none!important}"
            )
        await reel.prepare(p, a, b)

        async def capture():
            await reel.take(p, a, b, 1)

        async def scroll_target(f, row):
            await f.locator("uterm-terminal").evaluate("(t,row)=>t.moveViewport(row)", row)
            await p.wait_for_timeout(180)

        async def scroll(f, row):
            if path:
                reel.caption(
                    "SCROLLBACK", "Watch the two markers.", "Each marker tracks the first visible row in one browser."
                )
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
            await p.mouse.move(0, 700)
            await p.wait_for_timeout(180)

        async def beat(chapter, title, caption, seconds=6):
            reel.caption(chapter, text(title), text(caption))
            await reel.take(p, a, b, seconds * 4)

        async def write(lines, color):
            await lab.write([text(line) for line in lines], color)

        try:
            await write(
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
            for i, (line, count) in enumerate(receipts(False, case)):
                reel.orders = count
                await write([line, "COMMIT   " + ("receipt lost" if i < 2 else "200 OK")], 215)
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
            await write(["", "SELECT count(*) FROM orders WHERE request='L42';", "3", ""], 203)
            for start in (0, 40, 80):
                reel.caption(
                    "02   /   THE NOISE",
                    "Every check is green.",
                    "The generated health checks push the receipt out of sight.",
                )
                for batch in range(start, start + 40, 5):
                    await write(
                        [
                            f"{case['service']:<9} {i:03d}   /ready   200   {rng.randrange(2, 90):2} ms"
                            for i in range(batch, batch + 5)
                        ],
                        109,
                    )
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
            await scroll(a, case["middle"])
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
            for row in (case["far"], case["near"], 0):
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
            await scroll_target(b, case["middle"])
            await p.mouse.move(0, 700)
            await scroll(a, 4)
            assert await at(b) == case["middle"]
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
            reel.fixed = True
            reel.orders = 0
            await write(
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
            for i, (line, count) in enumerate(receipts(True, case)):
                reel.orders = count
                reel.attempt = i + 1
                await write([line], 120)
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
            await write(
                ["", "BEFORE   3 rows   $36", "AFTER    1 row    $12", "", "PASS     same request, one order"], 120
            )
            await beat(
                "06   /   THE BILL",
                "Retry the request. Not the burrito.",
                "One order survived three attempts. In production, also return the original receipt on retry.",
                8,
            )
            await asyncio.gather(*lab.tasks)
            assert set(lab.updates) == {case["lead"]}
            if path:
                await reel.finish(browser, video)
            print(case, "Verified jump, follow, local exit, stop and SQL counts.")
        finally:
            await browser.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("path", nargs="?", type=Path)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--no-video", action="store_true")
    args = parser.parse_args()
    asyncio.run(run(args.path, args.seed, not args.no_video))
