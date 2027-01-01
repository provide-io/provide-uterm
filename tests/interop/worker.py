#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise built worker and attach binaries on private Unix sockets and a loopback worker hub.

Use repeated --cli NAME 'COMMAND [ARG ...]' to test each language. The optional
--matrix repeats the same checks with each other port as the attachment client.
The program arguments are parsed once with shlex and never passed to a shell.
"""

from __future__ import annotations

import argparse
import asyncio
import os
import shlex
import stat
import sys
import tempfile
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from pathlib import Path

from websockets.asyncio.server import ServerConnection, serve

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder, DataChunk, encode_control_frame

# The child is a real program in raw mode, not an echoing line discipline.
# Erase the old text, paint at row 2, and make any leaked Ctrl+] visible.
PROGRAM = r"""
import os, tty
assert os.isatty(0) and os.isatty(1)
tty.setraw(0)
os.write(1, b"stale text\x1b[2J\x1b[HREADY")
seen = b""
while key := os.read(0, 1):
    if key == b"Q":
        break
    if key == b"S":
        size = os.get_terminal_size(0)
        os.write(1, f"\x1b[3;1HGRID {size.columns}x{size.lines}".encode())
        continue
    seen += key if key in (b"A", b"B", b"C") else b"!"
    os.write(1, b"\x1b[2;1HVIEW " + seen + b" " + "λ".encode())
"""
WORKER_ID = "Demo.42-z_9"
BEARER = "local-fixture-only"


@asynccontextmanager
async def launch(argv: list[str], *, interactive: bool = False) -> AsyncIterator[asyncio.subprocess.Process]:
    proc = await asyncio.create_subprocess_exec(
        *argv,
        stdin=asyncio.subprocess.PIPE if interactive else asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.PIPE if interactive else asyncio.subprocess.DEVNULL,
        limit=1 << 20,
    )
    try:
        yield proc
    finally:
        if proc.returncode is None:
            proc.terminate()
            try:
                await asyncio.wait_for(proc.wait(), 3)
            except TimeoutError:
                proc.kill()
                await proc.wait()


class Hub:
    """Read the production inline protocol, including coalesced control and data frames."""

    def __init__(self, ws: ServerConnection) -> None:
        self.ws = ws
        self.decoder = ControlFrameDecoder()
        self.pending: list[ControlChunk | DataChunk] = []

    async def next_chunk(self) -> ControlChunk | DataChunk:
        while not self.pending:
            frame = await self.ws.recv()
            self.pending.extend(self.decoder.feed(frame if isinstance(frame, str) else frame.decode()))
        return self.pending.pop(0)

    async def hello(self) -> None:
        request = self.ws.request
        assert request is not None and request.path == f"/ws/worker/{WORKER_ID}/term"
        assert request.headers.get("Authorization") == f"Bearer {BEARER}"
        while True:
            chunk = await self.next_chunk()
            if isinstance(chunk, ControlChunk) and chunk.control.get("type") == "worker_hello":
                assert chunk.control.get("input_mode") == "hijack"
                return

    async def wait_output(self, text: str) -> None:
        output = ""
        while text not in output:
            chunk = await self.next_chunk()
            if isinstance(chunk, DataChunk):
                output = (output + chunk.data)[-4096:]

    async def snapshot(self, expected: str, phase: str, size: tuple[int, int] = (80, 24)) -> None:
        await self.ws.send(encode_control_frame({"type": "snapshot_req", "req_id": phase}))
        while True:
            chunk = await self.next_chunk()
            if not isinstance(chunk, ControlChunk) or chunk.control.get("req_id") != phase:
                continue
            frame = chunk.control
            assert frame["type"] == "snapshot"
            assert (frame["cols"], frame["rows"]) == size
            cursor = frame["cursor"]
            assert isinstance(cursor, dict) and all(type(cursor.get(k)) is int for k in ("x", "y"))
            screen = frame["screen"]
            assert "stale text" not in screen and "\x1b" not in screen
            assert screen.splitlines()[0].rstrip() == "READY"
            if expected:
                assert screen.splitlines()[1].rstrip() == expected
            return


async def local_client(cli: list[str], socket: Path, *, first: bool) -> None:
    async with launch([*cli, "attach", "--socket", str(socket)], interactive=True) as client:
        assert client.stdin and client.stdout
        repaint = await client.stdout.readuntil(b"READY" if first else "VIEW AB λ".encode())
        assert b"\x1b[2J" in repaint
        if first:
            async with launch([*cli, "attach", "--socket", str(socket)], interactive=True) as busy:
                assert await asyncio.wait_for(busy.wait(), 8) != 0, "duplicate attach reported success"
            client.stdin.write(b"A")
            await client.stdout.readuntil("VIEW A λ".encode())
            client.stdin.write(b"\x1dZ")
            await client.stdin.drain()
        else:
            assert b"\r\n" in repaint
            client.stdin.close()
        assert await client.wait() == 0, "attach did not exit successfully"


async def direct_input(socket: Path, key: bytes, expected: str) -> None:
    reader, writer = await asyncio.open_unix_connection(socket)
    try:
        await reader.readuntil(b"READY")
        writer.write(key)
        await writer.drain()
        if expected:
            await reader.readuntil(expected.encode())
            # Wait for the worker to acknowledge detach before opening a new client.
            # wait_closed alone only waits for this end of the socket.
            writer.write_eof()
            while await reader.read(4096):
                pass
    finally:
        writer.close()
        await writer.wait_closed()


async def scenario(worker: list[str], client: list[str], directory: Path) -> None:
    sockets: asyncio.Queue[ServerConnection] = asyncio.Queue(maxsize=2)
    socket = directory / "s"
    if len(os.fsencode(socket)) > 100:
        raise ValueError("set TMPDIR to a shorter private directory for Unix sockets")
    token = directory / "token"
    token.write_text(BEARER + "\n", encoding="ascii")
    token.chmod(0o600)

    async def accept(ws: ServerConnection) -> None:
        sockets.put_nowait(ws)
        await ws.wait_closed()

    async with serve(accept, "127.0.0.1", 0, compression=None, close_timeout=2) as server:
        port = server.sockets[0].getsockname()[1]
        command = [
            *worker,
            "worker",
            "--id",
            WORKER_ID,
            "--socket",
            str(socket),
            "--server",
            f"http://127.0.0.1:{port}",
            "--token-file",
            str(token),
            "--",
            sys.executable,
            "-IBu",
            "-c",
            PROGRAM,
        ]
        async with launch(command) as owner:
            hub = Hub(await sockets.get())
            await hub.hello()
            assert stat.S_IMODE(socket.lstat().st_mode) == 0o600
            print("  hijack hello and private socket accepted", flush=True)
            await local_client(client, socket, first=True)
            print("  local Ctrl+] detached", flush=True)
            await hub.wait_output("VIEW A λ")
            await hub.snapshot("VIEW A λ", "initial")
            print("  output and initial snapshot accepted", flush=True)
            await hub.ws.close(1012, "test restart")
            # A local write does not need a live hub. The next snapshot must show it.
            await direct_input(socket, b"B", "VIEW AB λ")
            print("  direct PTY input survived hub disconnect", flush=True)
            resumed = Hub(await sockets.get())
            await resumed.hello()
            await resumed.snapshot("VIEW AB λ", "resumed")
            print("  resumed snapshot accepted", flush=True)
            await local_client(client, socket, first=False)
            await resumed.ws.send(encode_control_frame({"type": "resize", "cols": 92, "rows": 28}))
            await resumed.snapshot("VIEW AB λ", "resized", (92, 28))
            await direct_input(socket, b"S", "GRID 92x28")
            await direct_input(socket, b"Q", "")
            assert await owner.wait() == 0
            assert not socket.exists(), "socket left behind after child exit"


async def token_contract(cli: list[str], directory: Path) -> None:
    token = directory / "token"
    socket = directory / "worker"
    marker = directory / "started"
    token.touch(mode=0o600)
    async with serve(lambda ws: ws.wait_closed(), "127.0.0.1", 0) as server:
        port = server.sockets[0].getsockname()[1]
        for ending in (b"", b"\n", b"\r\n", b"\r", b"\n\n", b"\r\n\n"):
            token.write_bytes(BEARER.encode() + ending)
            argv = [
                *cli,
                "worker",
                "--socket",
                str(socket),
                "--id",
                WORKER_ID,
                "--server",
                f"http://127.0.0.1:{port}",
                "--token-file",
                str(token),
                "--",
                sys.executable,
                "-IBc",
                "import pathlib, sys; pathlib.Path(sys.argv[1]).touch()",
                str(marker),
            ]
            async with launch(argv) as proc:
                code = await asyncio.wait_for(proc.wait(), 15)
            valid = ending in (b"", b"\n", b"\r\n")
            assert (code == 0) == valid and marker.exists() == valid, (cli, ending, code)
            marker.unlink(missing_ok=True)


async def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", action="append", nargs=2, metavar=("NAME", "COMMAND"), required=True)
    parser.add_argument("--matrix", action="store_true")
    parser.add_argument("--host", action="append", nargs=2, default=[], metavar=("NAME", "DRIVER"))
    parser.add_argument("--host-only", action="store_true")
    args = parser.parse_args()
    ports = {label: shlex.split(command) for label, command in args.cli}
    if len(ports) != len(args.cli) or not all(ports.values()):
        parser.error("use distinct port names and nonempty commands")
    hosts = {label: shlex.split(command) for label, command in args.host}
    if args.host_only and not hosts:
        parser.error("--host-only requires host drivers")
    if hosts:
        from host_case import offline

        if hosts.keys() != ports.keys() or len(hosts) != len(args.host) or not all(hosts.values()):
            parser.error("invalid host driver")
        for name, driver in hosts.items():
            for other, command in args.cli:
                if args.matrix or other == name:
                    print(f"Testing {name} host / {other} viewer", flush=True)
                    with tempfile.TemporaryDirectory(prefix="hc-") as directory:
                        async with asyncio.timeout(30):
                            await offline(driver, shlex.split(command), Path(directory))
                    print(f"PASS {name} host / {other} viewer", flush=True)
        if args.host_only:
            return
    if hosts:
        from external import run

        for server in ports:
            with tempfile.TemporaryDirectory(prefix="eh-") as directory:
                await run(server, ports, Path(directory))
    for name, worker in ports.items():
        with tempfile.TemporaryDirectory(prefix="wc-") as directory:
            await token_contract(worker, Path(directory))
        print(f"PASS token endings for {name}", flush=True)
        for other, client in ports.items():
            if not args.matrix and name != other:
                continue
            print(f"Testing {name} worker / {other} attach", flush=True)
            with tempfile.TemporaryDirectory(prefix="wc-") as directory:
                async with asyncio.timeout(30):
                    await scenario(worker, client, Path(directory).absolute())
            print(f"PASS {name} worker / {other} attach", flush=True)


if __name__ == "__main__":
    asyncio.run(main())
