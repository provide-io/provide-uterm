#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for how an animation of `ushell` ends.

`pages` are the recordings that the web has. A row is what somebody at the shell
does, in order (`steps`), and what they see:

* `type`: keys, all at once. `wrote` is what the shell writes back by itself.
* `watch`: wait for so many frames. `saw` are they. A slow machine may show more
  of them before the next step, which the row leaves out.
* `hold`: the page stops taking output (`flow_pause`) for as long as two frames
  take, or longer. `release`: it goes on (`flow_resume`).
* `rest`: `saw` is all that comes until the prompt, or in a time in which several
  frames would have come.

**Ctrl+C ends an animation**, one that repeats and one that does not. The prompt
comes once, right after the `^C`; no frame comes after it, not even one that was
drawn before and held back. A line that was half typed is gone, as it always is.

**Another animation takes the place of the first**, without a prompt in between.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_ushellanimation_golden.py
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

from provide.uterm.shell._http import Answer
from provide.uterm.shell._output import PROMPT
from provide.uterm.shell.terminal import UshellConnector

OUT = Path(__file__).with_name("ushellanimation_golden.json")
FPS = 40
HEAD = '{"version": 2, "width": 4, "height": 1}\n'


def _recording(*texts: str) -> str:
    return HEAD + "".join(f"{json.dumps([at / FPS, 'o', text])}\n" for at, text in enumerate(texts))


PAGES = {
    "http://web.example/ab": _recording("a", "b"),
    "http://web.example/long": _recording(*"0123456789"),
    "http://web.example/xy": _recording("x", "y"),
}
LOOP = f"cast --fps {FPS} --loop http://web.example/ab\r"
ONCE = f"cast --fps {FPS} http://web.example/long\r"
OTHER = f"cast --fps {FPS} http://web.example/xy\r"
STOP = {"type": "\x03"}

ROWS: list[tuple[str, list[dict[str, Any]]]] = [
    ("one that repeats", [{"type": LOOP}, {"watch": 5}, STOP, {"rest": True}]),
    ("one that does not", [{"type": ONCE}, {"watch": 2}, STOP, {"rest": True}]),
    ("before the first frame", [{"type": LOOP}, STOP, {"rest": True}]),
    ("together with the command", [{"type": LOOP + "\x03"}, {"rest": True}]),
    ("with a line half typed", [{"type": LOOP}, {"watch": 1}, {"type": "hel"}, STOP, {"type": "p x\r"}]),
    ("held back", [{"type": LOOP}, {"watch": 1}, {"hold": True}, STOP, {"release": True}, {"rest": True}]),
    ("twice", [{"type": LOOP}, {"watch": 1}, STOP, STOP, {"rest": True}]),
    ("and then another", [{"type": LOOP}, {"watch": 1}, STOP, {"type": OTHER}, {"rest": True}]),
    ("another in its place", [{"type": LOOP}, {"watch": 1}, {"type": OTHER}, {"rest": True}]),
    ("left to its end", [{"type": OTHER}, {"rest": True}]),
    ("none", [STOP, {"rest": True}]),
]


async def _send(_method: str, url: str, _body: Any, _max_bytes: int, _timeout_s: float) -> Answer:
    return Answer(200, PAGES[url].encode())


def _texts(frames: list[dict[str, Any]]) -> list[str]:
    return [frame["data"] for frame in frames if frame["type"] == "term"]


async def _step(shell: UshellConnector, step: dict[str, Any]) -> dict[str, Any]:
    if "type" in step:
        return {**step, "wrote": "".join(_texts(await shell.handle_input(step["type"])))}
    if "hold" in step or "release" in step:
        await shell.handle_control("flow_pause" if "hold" in step else "flow_resume")
        await asyncio.sleep(2 / FPS if "hold" in step else 0)
        return step
    saw: list[str] = []
    if "watch" in step:
        while len(saw) < step["watch"]:
            saw += _texts(await shell.poll_messages())
        return {**step, "saw": saw[: step["watch"]]}
    end = asyncio.get_running_loop().time() + 12 / FPS
    while asyncio.get_running_loop().time() < end and PROMPT not in saw[-1:]:
        saw += _texts(await shell.poll_messages())
    return {**step, "saw": saw}


async def _row(name: str, steps: list[dict[str, Any]]) -> dict[str, Any]:
    shell = UshellConnector("s1", config={"send": _send})
    await shell.start()
    await shell.poll_messages()
    try:
        return {"name": name, "steps": [await _step(shell, step) for step in steps]}
    finally:
        await shell.stop()


async def _build() -> dict[str, Any]:
    return {"prompt": PROMPT, "fps": FPS, "pages": PAGES, "rows": [await _row(*row) for row in ROWS]}


def main() -> None:
    corpus = asyncio.run(_build())
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(corpus['rows'])} rows)")


if __name__ == "__main__":
    main()
