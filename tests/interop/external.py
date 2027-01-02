#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check external workers against real loopback hubs. Use the same --cli arguments as worker.py."""

from __future__ import annotations

import argparse
import asyncio
import secrets
import shlex
import socket
import sys
import tempfile
from pathlib import Path
from typing import Any

import httpx2
from websockets.asyncio import client as ws_client
from worker_process import launch

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder
from provide.uterm.emulator import TerminalEmulator

# A late viewer resumes the pen, cursor, alternate screen and input modes.
PAINT = (
    b"\x1b[?1049h\x1b[2J\x1b[H\x1b[?1000h\x1b[?1006h\x1b[?25l"
    b"\x1b[1;31;44mHeader\x1b[0m\x1b[33;90HFooter\x1b[3;5HKEY H 99x33"
    b"\x1b[7;14H\x1b[32m"
)
CONTINUATION = b"\x1b[2Cnext"

PROGRAM = (
    f"paint={PAINT!r}\ncontinuation={CONTINUATION!r}\n"
    r"""
import os, sys, tty
assert os.path.samefile('.',sys.argv[1])
assert os.environ['CHECK_LABEL']=='example=value'
assert os.environ['CHECK_SECOND']=='ok'
assert os.get_terminal_size(0)==(91,29)
tty.setraw(0)
os.write(1,b'READY')
while key:=os.read(0,1):
    if key==b'Q':break
    if key==b'V':
        os.write(1,continuation)
        continue
    if key==b'H':
        assert os.get_terminal_size(0)==(99,33)
        os.write(1,paint)
        continue
    size=os.get_terminal_size(0)
    os.write(1,b'\r\nKEY '+key+f' {size.columns}x{size.lines}'.encode())
"""
)


def check_terminal(repaint: bytes, continuation: bytes, original: bytes) -> dict[str, Any]:
    """Compare decoded states so equivalent escape encodings are accepted."""
    source = TerminalEmulator(99, 33, term="xterm", receive_encoding="utf-8")
    viewer = TerminalEmulator(99, 33, term="xterm", receive_encoding="utf-8")
    source.process(original)
    viewer.process(repaint)
    expected = source.get_snapshot()
    # Serialize both decoded states with the same renderer. This catches
    # lost styles and modes even when every character is still in place.
    assert viewer.ansi_screen() == source.ansi_screen(), "repaint lost screen, cursor, pen or input modes"
    source.process(CONTINUATION)
    viewer.process(continuation)
    assert viewer.ansi_screen() == source.ansi_screen(), "repaint did not resume relative output"
    return expected


def check_repaint(snapshot: dict[str, Any], original: bytes) -> None:
    repaint = snapshot.get("ansi_repaint")
    assert isinstance(repaint, str) and repaint, "missing ANSI repaint"
    expected = check_terminal(repaint.encode(), CONTINUATION, original)
    for field in ("screen", "screen_hash", "cursor", "cols", "rows"):
        assert snapshot[field] == expected[field], f"worker snapshot {field} differs from the reference"


async def late_browser(client: httpx2.AsyncClient, name: str, original: bytes) -> None:
    """Wait for the hub to show a new browser the screen without another keystroke."""
    url = str(client.base_url).replace("http://", "ws://").rstrip("/") + f"/ws/browser/{name}/term"
    decoder = ControlFrameDecoder()
    async with (
        asyncio.timeout(8),
        ws_client.connect(
            url, additional_headers={"Authorization": client.headers["Authorization"]}, proxy=None
        ) as viewer,
    ):
        async for message in viewer:
            for chunk in decoder.feed(message if isinstance(message, str) else message.decode()):
                if (
                    isinstance(chunk, ControlChunk)
                    and chunk.control.get("type") == "snapshot"
                    and "KEY H 99x33" in chunk.control.get("screen", "")
                ):
                    check_repaint(chunk.control, original)
                    return
    raise AssertionError("browser disconnected before initial screen")


async def recording(client: httpx2.AsyncClient, session: str) -> None:
    for _ in range(40):
        response = await client.get(session + "/recording/entries", params={"limit": 100})
        entries = response.json() if response.is_success else []
        frames = [e["data"] for e in entries]
        assert all("ansi_repaint" not in frame for frame in frames)
        if any("KEY H 99x33" in f.get("screen", "") for f in frames) and "KEY L 99x33" in "".join(
            f.get("data", "") for f in frames if isinstance(f.get("data"), str)
        ):
            return
        await asyncio.sleep(0.1)
    raise AssertionError((response.status_code, [e.get("event") for e in entries]))


async def status(client: httpx2.AsyncClient, path: str, *, connected: bool) -> None:
    for _ in range(100):
        data = (await client.get(path)).raise_for_status().json()
        assert data["connector_type"] == "external" and not data["auto_start"]
        assert data["input_mode"] == "hijack"
        if data["connected"] is connected and data["lifecycle_state"] == ("running" if connected else "stopped"):
            return
        await asyncio.sleep(0.1)
    raise AssertionError(f"session failed to reach connected={connected}")


async def pair(client: httpx2.AsyncClient, worker: list[str], local: list[str], base: Path, name: str) -> None:
    session = f"/api/sessions/{name}"
    await status(client, session, connected=False)
    path = str(base / "s")
    argv = [
        *worker,
        "worker",
        "--socket",
        path,
        "--id",
        name,
        "--server",
        str(client.base_url).rstrip("/"),
        "--token-file",
        str(base / "worker-token"),
        "--cwd",
        str(base),
        "--env",
        "CHECK_LABEL=example=value",
        "--env",
        "CHECK_SECOND=ok",
        "--cols",
        "91",
        "--rows",
        "29",
        "--",
        sys.executable,
        "-IBu",
        "-c",
        PROGRAM,
        str(base),
    ]
    async with launch(argv) as child:
        await status(client, session, connected=True)
        async with launch(
            [*local, "attach", "--socket", path, "--cols", "99", "--rows", "33"], interactive=True
        ) as viewer:
            assert viewer.stdout and viewer.stdin
            await viewer.stdout.readuntil(b"READY")
            viewer.stdin.write(b"L")
            await viewer.stdout.readuntil(b"KEY L 99x33")
            mode = await client.post(f"/worker/{name}/input_mode", json={"input_mode": "open"})
            assert mode.raise_for_status().json()["input_mode"] == "hijack"
            route = f"/worker/{name}/hijack"
            lease = (
                (await client.post(route + "/acquire", json={"owner": "fixture", "lease_s": 30}))
                .raise_for_status()
                .json()
            )
            held = route + "/" + lease["hijack_id"]
            (await client.post(held + "/send", json={"keys": "H"})).raise_for_status()
            # Compare both late clients with the complete bytes actually displayed
            # by the viewer already attached when the program changed screens.
            original = await viewer.stdout.readuntil(PAINT)
            assert original == PAINT
            # A cached repaint can arrive before the bridge's debounced update.
            for _ in range(10):
                snap = (await client.get(held + "/snapshot?wait_ms=2000")).raise_for_status().json()["snapshot"]
                if snap and "KEY H 99x33" in snap["screen"]:
                    break
                await asyncio.sleep(0.1)
            else:
                raise AssertionError(f"missing round trip in {str(snap and snap['screen'])[:100]!r}")
            check_repaint(snap, original)
            await late_browser(client, name, original)
            viewer.stdin.write(b"\x1d")
            await viewer.stdin.drain()
            assert await viewer.wait() == 0
        (await client.post(held + "/release", json={})).raise_for_status()
        # No new program output until the second CLI has received its own repaint.
        async with launch([*local, "attach", "--socket", path], interactive=True) as late:
            assert late.stdout and late.stdin
            prefix = await late.stdout.readuntil(b"KEY H 99x33")
            late.stdin.write(b"V")
            await late.stdin.drain()
            suffix = await late.stdout.readuntil(CONTINUATION)
            check_terminal(prefix + suffix.removesuffix(CONTINUATION), suffix[-len(CONTINUATION) :], original)
            late.stdin.write(b"Q")
            await late.stdin.drain()
            assert await child.wait() == 0
            assert await late.wait() == 0
    await status(client, session, connected=False)
    await recording(client, session)


async def run(server: str, ports: dict[str, list[str]], base: Path, *, queries: bool = False) -> None:
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    url = f"http://127.0.0.1:{port}"
    token = secrets.token_urlsafe(32)
    (base / "worker-token").write_text(token)
    (base / "worker-token").chmod(0o600)
    cfg = base / "server.toml"
    cfg.write_text(
        f'''[server]
host="127.0.0.1"
port={port}
public_base_url="{url}"
[auth]
mode="dev_token"
worker_bearer_token="{token}"
[recording]
enabled_by_default=true
directory="{base}/recordings"
'''
        + "".join(f'[[sessions]]\nsession_id="outside{i}"\nconnector_type="external"\n' for i in range(len(ports)))
    )
    dev = base / "dev"
    async with (
        launch(["env", f"UTERM_DEV_TOKEN_PATH={dev}", *ports[server], "server", "--config", str(cfg)]) as hub,
        httpx2.AsyncClient(base_url=url, trust_env=False) as client,
    ):
        async with asyncio.timeout(30):
            while True:
                if hub.returncode is not None:
                    raise AssertionError(f"{server} failed to start ({hub.returncode})")
                if dev.exists() and dev.stat().st_size:
                    try:
                        if (await client.get("/healthz")).is_success:
                            break
                    except httpx2.ConnectError:
                        # Startup creates the token before binding the listener.
                        pass
                await asyncio.sleep(0.1)
        client.headers["Authorization"] = "Bearer " + dev.read_text().strip()
        for i, (name, cli) in enumerate(ports.items()):
            if queries:
                from worker_queries import exercise

                for connected, configured in ((False, False), (False, True), (True, False), (True, True)):
                    directory = base / f"q{i}-{int(connected)}-{int(configured)}"
                    directory.mkdir(mode=0o700)
                    await exercise(cli, directory, client if connected else None, f"outside{i}", configured=configured)
                print(f"PASS queries {name} 8/8", flush=True)
                continue
            print(f"Testing {name} worker / {server} hub", flush=True)
            async with asyncio.timeout(35):
                await pair(client, cli, ports[server], base, f"outside{i}")
            print(f"PASS {name} worker / {server} hub", flush=True)


async def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", action="append", nargs=2, required=True)
    parser.add_argument("--server", action="append")
    args = parser.parse_args()
    ports = {key: shlex.split(value) for key, value in args.cli}
    if len(ports) != len(args.cli) or not all(ports.values()):
        parser.error("expected distinct names and nonempty commands")
    for server in args.server or ports:
        with tempfile.TemporaryDirectory(prefix="eh-") as directory:
            await run(server, ports, Path(directory))


if __name__ == "__main__":
    asyncio.run(main())
