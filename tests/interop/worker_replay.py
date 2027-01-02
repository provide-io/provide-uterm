#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Replay real PTY captures, then compare live and late paints in xterm.js."""

from __future__ import annotations

import asyncio
import hashlib
import json
import sys
import tempfile
from pathlib import Path

from websockets.asyncio.server import ServerConnection, serve
from worker_process import launch

from provide.uterm.control_channel import ControlChunk, encode_control_frame

FIXTURE = Path(__file__).resolve().parents[2] / "spec/worker_replay.json"
PROGRAM = r"""
import os, sys, tty
tty.setraw(0)
os.write(1, b"READY")
while os.read(0,1) != b'G': pass
os.write(1, b"\x1b[H\x1b[2J" + sys.argv[1].encode() + b"\x1b[0;0;0;0m")
while True:
    key=os.read(0,1)
    if key == b'Q':break
    if key == b'M':os.write(1,b'END_REPLAY')
"""


async def capture(cli: list[str], base: Path, data: str, name: str) -> dict[str, str]:
    from worker import BEARER, WORKER_ID, Hub

    socket = base / "s"
    token = base / "token"
    token.write_text(BEARER)
    token.chmod(0o600)
    connected: asyncio.Queue[ServerConnection] = asyncio.Queue()

    async def accept(ws: ServerConnection) -> None:
        connected.put_nowait(ws)
        await ws.wait_closed()

    async def attach() -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        for _ in range(50):
            reader, writer = await asyncio.open_unix_connection(socket)
            first = await reader.read(1)
            if first:
                assert first == b"\x1b"
                return reader, writer
            writer.close()
            await asyncio.sleep(0.02)
        raise AssertionError("previous viewer never detached")

    async with serve(accept, "127.0.0.1", 0, compression=None) as server:
        url = f"http://127.0.0.1:{server.sockets[0].getsockname()[1]}"
        command = [
            *cli,
            "worker",
            "--id",
            WORKER_ID,
            "--socket",
            str(socket),
            "--server",
            url,
            "--token-file",
            str(token),
            "--",
            sys.executable,
            "-IBu",
            "-c",
            PROGRAM,
            data,
        ]
        async with launch(command) as owner:
            hub = Hub(await connected.get())
            await hub.hello()
            early, writer = await attach()
            await early.readuntil(b"READY")
            writer.write(b"G")
            # Synchronize on the last snapshot rather than a drain timeout.
            marker = b"\x1b[0;0;0;0m"
            live = (await early.readuntil(marker)).removesuffix(marker)
            title, cursor = ("Shared terminal", {"x": 0, "y": 0})
            if name == "claude":
                title, cursor = ("Welcome to Claude Code", {"x": 1, "y": 7})
            for attempt in range(50):
                ident = f"paint{attempt}"
                await hub.ws.send(encode_control_frame({"type": "snapshot_req", "req_id": ident}))
                while True:
                    chunk = await hub.next_chunk()
                    if isinstance(chunk, ControlChunk) and chunk.control.get("req_id") == ident:
                        snap = chunk.control
                        break
                if title in snap["screen"] and snap["cursor"] == cursor:
                    break
                await asyncio.sleep(0.02)
            else:
                raise AssertionError((snap["cursor"], snap["screen"][:90]))
            writer.close()
            await writer.wait_closed()
            late, second = await attach()
            second.write(b"M")
            repaint = b"\x1b" + (await late.readuntil(b"END_REPLAY")).removesuffix(b"END_REPLAY")
            second.write(b"Q")
            await second.drain()
            assert await owner.wait() == 0
            second.close()
            return {"early": live.decode(), "late": repaint.decode(), "hub": snap["ansi_repaint"]}


async def replay(ports: dict[str, list[str]]) -> None:
    cases = json.loads(FIXTURE.read_text())
    for row in cases:
        assert hashlib.sha256(row["input"].encode()).digest() == bytes(row["sha256"])
        row["streams"] = {}
        for name, cli in ports.items():
            with tempfile.TemporaryDirectory(prefix="rp-") as directory:
                async with asyncio.timeout(25):
                    result = await capture(cli, Path(directory), row["input"], row["name"])
                row["streams"].update({f"{name}-{view}": value for view, value in result.items()})
                print("Captured", name, row["name"], flush=True)
    check = await asyncio.create_subprocess_exec(
        "node", str(Path(__file__).with_suffix(".cjs")), stdin=asyncio.subprocess.PIPE
    )
    await check.communicate(json.dumps(cases).encode())
    assert check.returncode == 0
