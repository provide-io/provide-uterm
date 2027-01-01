#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Verify Unix worker crash recovery with direct foreground CLI processes.

Supply the same repeated --cli NAME 'COMMAND [ARGS]' options as worker.py.
The default checks one ring of handoffs. Add --matrix for all ordered pairs.
"""

from __future__ import annotations

import argparse
import asyncio
import os
import shlex
import sys
import tempfile
from contextlib import asynccontextmanager
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import AsyncIterator

PROGRAM = "import os, tty; tty.setraw(0); os.write(1, b'READY'); os.read(0, 1)"


@asynccontextmanager
async def owner(cli: list[str], path: Path) -> AsyncIterator[asyncio.subprocess.Process]:
    process = await asyncio.create_subprocess_exec(
        *cli,
        "worker",
        "--id",
        "life",
        "--socket",
        str(path),
        "--",
        sys.executable,
        "-IBu",
        "-c",
        PROGRAM,
        stdin=asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.DEVNULL,
        stderr=asyncio.subprocess.DEVNULL,
    )
    try:
        yield process
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()


async def ready(process: asyncio.subprocess.Process, path: Path) -> None:
    while True:
        if process.returncode is not None:
            raise AssertionError(f"worker exited during startup: {process.returncode}")
        try:
            reader, writer = await asyncio.open_unix_connection(path)
        except (FileNotFoundError, ConnectionRefusedError, PermissionError):
            await asyncio.sleep(0.01)
            continue
        try:
            await reader.readuntil(b"READY")
            return
        finally:
            writer.close()
            await writer.wait_closed()


async def lifecycle(first: list[str], second: list[str], path: Path) -> None:
    async with owner(first, path) as worker:
        await ready(worker, path)
        original = path.lstat()
        async with owner(second, path) as contender:
            assert await contender.wait() != 0
        assert os.path.samestat(path.lstat(), original)
        worker.kill()
        await worker.wait()
    assert path.exists()
    async with owner(second, path) as restarted:
        await ready(restarted, path)
        restarted.terminate()
        await restarted.wait()
    assert not list(path.parent.iterdir()), "graceful shutdown left socket state"
    async with owner(first, path) as replaced:
        await ready(replaced, path)
        path.unlink()
        path.write_bytes(b"replacement")
        replaced.terminate()
        await replaced.wait()
    assert path.read_bytes() == b"replacement"


async def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", action="append", nargs=2, metavar=("NAME", "COMMAND"), required=True)
    parser.add_argument("--matrix", action="store_true")
    args = parser.parse_args()
    ports = {label: shlex.split(command) for label, command in args.cli}
    names = list(ports)
    if len(names) != len(args.cli) or not all(ports.values()):
        parser.error("use distinct port names and nonempty commands")
    for index, name in enumerate(names):
        for other in names if args.matrix else [names[(index + 1) % len(names)]]:
            with tempfile.TemporaryDirectory(prefix="wl-") as directory:
                path = Path(directory).absolute() / "s"
                if len(os.fsencode(path)) > 100:
                    raise ValueError("set TMPDIR to a shorter private path")
                async with asyncio.timeout(40):
                    await lifecycle(ports[name], ports[other], path)
            print(f"PASS socket lifecycle {name} -> {other}", flush=True)


if __name__ == "__main__":
    asyncio.run(main())
