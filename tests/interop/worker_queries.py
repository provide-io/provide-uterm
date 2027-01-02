#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Count replies at the PTY, including while both viewer paths are live."""

from __future__ import annotations

import asyncio
import json
import re
import sys
from contextlib import AsyncExitStack
from pathlib import Path

import httpx2
from websockets.asyncio import client as ws_client
from worker_process import launch

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder, DataChunk

CORPUS = Path(__file__).resolve().parents[2] / "spec/worker_emulator.json"

# Handshake files do not use terminal input, so the only bytes the child can
# read are actual replies. The quiet window after the last reply catches echoes.
CHILD = r"""
import json, os, pathlib, select, sys, time, tty
base=pathlib.Path(sys.argv[1])
cases=json.loads(pathlib.Path(sys.argv[2]).read_text())
tty.setraw(0)
os.write(1,b"\x1b[2mFAINT\x1b[0;8mSECRET\x1b[0;4;58;5;9mLINE\x1b[0;38:2::1:2:3mRGB\x1b[0m")
for index in range(2):
    os.write(1, f"WAIT{index}".encode())
    while not (base/f"go{index}").exists():
        time.sleep(.01)
    os.write(1,b"\x1b[2;3H")
    for q in cases:
        for byte in q['input'].encode():
            os.write(1,bytes([byte]))
    replies=b''
    expected=''.join(q['reply'] for q in cases).encode()
    deadline=time.monotonic()+5
    while len(replies)<len(expected) and time.monotonic()<deadline:
        if select.select([0],[],[],.1)[0]:
            replies+=os.read(0,1024)
    if select.select([0],[],[],.35)[0]:
        replies+=os.read(0,1024)
    (base/f"result{index}").write_bytes(replies)
    os.write(1,f"DONE{index}".encode())
while not (base/'stop').exists():
    time.sleep(.01)
"""


async def exercise(
    worker: list[str], base: Path, client: httpx2.AsyncClient | None, name: str, *, configured: bool
) -> None:
    """Run once offline and once with a real hub viewer. Attach locally for phase two."""
    path = base / "query.sock"
    command = [*worker, "worker", "--id", name, "--socket", str(path)]
    if client:
        command += ["--server", str(client.base_url).rstrip("/"), "--token-file", str(base.parent / "worker-token")]
    rows = json.loads(CORPUS.read_text())["queries"]
    if configured:
        command += ["--foreground", "#123456", "--background", "#ab00ff"]
        for row in rows:
            if row["input"].startswith("\x1b]10;"):
                row["reply"] = "\x1b]10;rgb:1212/3434/5656\x1b\\"
            elif row["input"].startswith("\x1b]11;"):
                row["reply"] = "\x1b]11;rgb:abab/0000/ffff\x1b\\"
    cases = base / "cases.json"
    cases.write_text(json.dumps(rows))
    command += ["--", sys.executable, "-IBu", "-c", CHILD, str(base), str(cases)]
    expected = "".join(q["reply"] for q in rows).encode()
    async with asyncio.timeout(30), launch(command) as process, AsyncExitStack() as stack:
        while not path.exists():
            assert process.returncode is None
            await asyncio.sleep(0.02)
        browser = None
        if client:
            from external import status

            await status(client, f"/api/sessions/{name}", connected=True)
            url = str(client.base_url).replace("http://", "ws://").rstrip("/") + f"/ws/browser/{name}/term"
            browser = await stack.enter_async_context(
                ws_client.connect(
                    url, additional_headers={"Authorization": client.headers["Authorization"]}, proxy=None
                )
            )
            await browser.recv()
        decoder = ControlFrameDecoder()
        for index in range(2):
            reader = None
            if index:
                reader, writer = await asyncio.open_unix_connection(path)
                stack.callback(writer.close)
                await reader.readuntil(b"WAIT1")
            (base / f"go{index}").touch()
            marker = f"DONE{index}"
            observed = []
            if browser:
                output = ""
                while marker not in output:
                    data = await browser.recv()
                    for chunk in decoder.feed(data if isinstance(data, str) else data.decode()):
                        if isinstance(chunk, DataChunk):
                            output += chunk.data
                observed.append(output)
            if reader:
                observed.append((await reader.readuntil(marker.encode())).decode())
            for text in observed:
                for query in rows:
                    assert query["input"] not in text, (name, query, "leaked query")
            result = base / f"result{index}"
            while not result.exists():
                assert process.returncode is None
                await asyncio.sleep(0.02)
            assert result.read_bytes() == expected, (name, bool(client), index, result.read_bytes())
        if client:
            async with ws_client.connect(
                url, additional_headers={"Authorization": client.headers["Authorization"]}, proxy=None
            ) as late:
                await check_styles(late)
        (base / "stop").touch()
        assert await process.wait() == 0


async def check_styles(viewer: ws_client.ClientConnection) -> None:
    """Read a real late browser snapshot after both rounds of PTY replies."""
    decoder = ControlFrameDecoder()
    async for data in viewer:
        for chunk in decoder.feed(data if isinstance(data, str) else data.decode()):
            if not isinstance(chunk, ControlChunk) or chunk.control.get("type") != "snapshot":
                continue
            if "FAINTSECRET" not in chunk.control.get("screen", ""):
                continue
            paint = chunk.control["ansi_repaint"]
            for label, code in (("FAINT", "2"), ("SECRET", "8"), ("LINE", "4"), ("RGB", "38;2;1;2;3")):
                before = paint.split(label, 1)
                assert len(before) == 2, label
                sgr = re.findall(r"\x1b\[([0-9;]*)m", before[0])[-1]
                assert f";{code};" in f";{sgr};", (label, sgr)
                if label == "LINE":
                    assert not {"5", "9"}.intersection(sgr.split(";"))
            return
    raise AssertionError("late browser did not receive a styled snapshot")
