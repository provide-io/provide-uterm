#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Offline SDK driver and local viewer contract, shared by all five ports."""

from __future__ import annotations

import asyncio
import json
import sys
from pathlib import Path
from typing import Any

from worker_process import launch

PROGRAM = r"""
import os,tty
tty.setraw(0)
os.write(1,b"READY")
while key:=os.read(0,1):
    if key==b"Q":
        raise SystemExit(17)
    size=os.get_terminal_size()
    os.write(1,f"\r\nKEY {key.hex()} GRID {size.columns}x{size.lines}".encode())
"""


async def offline(driver: list[str], cli: list[str], directory: Path) -> None:
    path = str(directory / "host")
    async with launch([*driver, path, sys.executable, "-IBu", "-c", PROGRAM], interactive=True) as host:
        assert host.stdin and host.stdout
        commands = host.stdin
        events = host.stdout

        async def event(kind: str) -> dict[str, Any]:
            line = await events.readline()
            assert line, f"driver ended before {kind}"
            value = json.loads(line)
            assert value["event"] == kind, (kind, value["event"])
            return value

        await event("ready")
        for _ in range(150):
            commands.write(b"snapshot\n")
            if "READY" in (await event("snapshot"))["screen"]:
                break
            await asyncio.sleep(0.03)
        else:
            raise AssertionError("child did not enter raw mode")
        commands.write(b"send\n")
        for _ in range(100):
            commands.write(b"snapshot\n")
            snap = await event("snapshot")
            if "KEY 48" in snap["screen"]:
                break
            await asyncio.sleep(0.03)
        assert "KEY 48" in snap["screen"]
        assert snap["screen_hash"] and (snap["cols"], snap["rows"]) == (80, 24)
        assert {"x", "y"} <= snap["cursor"].keys()
        async with launch(
            [*cli, "attach", "--socket", path, "--cols", "96", "--rows", "28"], interactive=True
        ) as viewer:
            assert viewer.stdout and viewer.stdin
            assert (await event("attach"))["attached"] is True
            await viewer.stdout.readuntil(b"KEY 48")
            viewer.stdin.write(b"L")
            await viewer.stdout.readuntil(b"KEY 4c GRID 96x28")
            commands.write(b"send\n")
            await viewer.stdout.readuntil(b"KEY 48 GRID 96x28")
            for answer, wanted in [(b"yZ", "y"), ("é".encode(), "é"), (b"\x03", None)]:
                commands.write(b"prompt\n")
                await viewer.stdout.readuntil(b"Choose?")
                viewer.stdin.write(answer)
                assert (await event("key"))["key"] == wanted
                await viewer.stdout.readuntil(b"KEY 48 GRID 96x28")
            commands.write(b"snapshot\n")
            final = await event("snapshot")
            assert (final["cols"], final["rows"]) == (96, 28)
            assert final["screen_hash"] != snap["screen_hash"]
            assert final["screen"].count("KEY ") == 3 and "Choose?" not in final["screen"]
            viewer.stdin.write(b"\x1d")
            assert await viewer.wait() == 0
            assert (await event("attach"))["attached"] is False
        commands.write(b"stop\n")
        assert (await event("exit"))["code"] == 17
        assert await host.wait() == 0
