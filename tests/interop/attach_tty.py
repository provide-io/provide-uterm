#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise the native attach command over a laptop-like terminal with window changes."""

from __future__ import annotations

import argparse
import asyncio
import os
import shlex
import signal
import sys
import tempfile
import termios
from pathlib import Path

from worker import PROGRAM, launch


async def read_until(fd: int, expected: bytes) -> bytes:
    output = bytearray()
    while expected not in output:
        try:
            block = os.read(fd, 8192)
        except BlockingIOError:
            await asyncio.sleep(0.01)
            continue
        assert block and len(output) < 65536
        output.extend(block)
    return bytes(output)


async def check_size(fd: int, expected: bytes) -> None:
    # The signal and the resize on the socket are asynchronous.
    for _ in range(30):
        os.write(fd, b"S")
        try:
            async with asyncio.timeout(0.15):
                await read_until(fd, expected)
            return
        except TimeoutError:
            continue
    raise AssertionError(f"terminal failed to reach {expected!r}")


async def attach(cli: list[str], path: Path) -> None:
    master, slave = os.openpty()
    try:
        os.set_blocking(master, False)
        termios.tcsetwinsize(slave, (31, 109))
        original = termios.tcgetattr(slave)
        viewer = await asyncio.create_subprocess_exec(
            *cli,
            "attach",
            "--socket",
            str(path),
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env={**os.environ, "TERM": "xterm-256color"},
        )
        try:
            # No emulator responds to terminal probes on this PTY.
            async with asyncio.timeout(3):
                first = await read_until(master, b"READY")
            for query in (b"\x1b]10;?", b"\x1b]11;?", b"\x1b[6n", b"\x1b[c", b"\x1b[?u"):
                assert query not in first, query
            await check_size(master, b"GRID 109x31")
            termios.tcsetwinsize(slave, (29, 103))
            viewer.send_signal(signal.SIGWINCH)
            await check_size(master, b"GRID 103x29")
            os.write(master, b"A")
            await read_until(master, b"VIEW A")
            os.write(master, b"\x1d")
            assert await viewer.wait() == 0
            # Darwin can flag pending input when restoring canonical mode. Consume a
            # line to exercise the restored discipline before comparing flags.
            os.set_blocking(slave, False)
            os.write(master, b"restored\n")
            await read_until(slave, b"restored\n")
            restored = termios.tcgetattr(slave)
            assert restored == original, [
                (i, a, b) for i, (a, b) in enumerate(zip(original, restored, strict=True)) if a != b
            ]
        finally:
            if viewer.returncode is None:
                viewer.kill()
                await viewer.wait()
    finally:
        os.close(slave)
        os.close(master)


async def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", action="append", nargs=2, required=True)
    args = parser.parse_args()
    for name, command in args.cli:
        cli = shlex.split(command)
        print(f"Testing TTY {name}", flush=True)
        with tempfile.TemporaryDirectory(prefix="at-") as folder:
            path = Path(folder) / "s"
            argv = [*cli, "worker", "--id", "demo", "--socket", str(path), "--", sys.executable, "-IBu", "-c", PROGRAM]
            async with asyncio.timeout(25), launch(argv) as worker:
                while not path.exists():
                    assert worker.returncode is None
                    await asyncio.sleep(0.02)
                await attach(cli, path)
                assert worker.returncode is None
            print(f"PASS TTY {name}", flush=True)


if __name__ == "__main__":
    asyncio.run(main())
