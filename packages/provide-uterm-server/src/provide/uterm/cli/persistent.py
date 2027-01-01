#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Own a terminal in the foreground, or attach to it locally."""

from __future__ import annotations

import asyncio
import os
import signal
import stat
import sys
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    import argparse

    from provide.uterm.persistent_worker import PersistentWorker


async def _serve(program: PersistentWorker) -> None:
    """Cancel the CLI worker on SIGTERM so the PTY and private socket are released."""
    loop = asyncio.get_running_loop()
    previous = signal.getsignal(signal.SIGTERM)
    task = asyncio.create_task(program.run())
    terminated = False

    def terminate() -> None:
        nonlocal terminated
        if not terminated:
            terminated = True
            task.cancel()

    loop.add_signal_handler(signal.SIGTERM, terminate)
    try:
        await task
    except asyncio.CancelledError:
        if not terminated:
            raise
    finally:
        loop.remove_signal_handler(signal.SIGTERM)
        signal.signal(signal.SIGTERM, previous)


def _worker(args: argparse.Namespace) -> None:
    from provide.uterm.persistent_worker import PersistentWorker

    try:
        token = None
        if args.token_file is not None:
            if os.name != "posix":
                raise ValueError("local workers require Unix")
            fd = os.open(args.token_file, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
            with os.fdopen(fd, "rb") as file:
                if not stat.S_ISREG(os.fstat(fd).st_mode):
                    raise ValueError("expected regular token file")
                data = file.read(8195)
            token = (data[:-2] if data.endswith(b"\r\n") else data.removesuffix(b"\n")).decode("ascii")
        command = args.cmd
        program = PersistentWorker(args.id, Path(args.socket), command, server=args.server, token=token)
        asyncio.run(_serve(program))
    except (OSError, ValueError) as exc:
        raise SystemExit(str(exc)) from None


async def _local(path: Path) -> None:
    from provide.uterm.persistent_worker import attach
    from provide.uterm.tunnel.pty_capture import TtyProxy

    reader, writer = await attach(path)
    tty = TtyProxy()

    async def output() -> None:
        while data := await reader.read(8192):
            await tty.write_local(data)

    async def keys() -> None:
        loop = asyncio.get_running_loop()
        ready = asyncio.Event()
        fd = sys.stdin.fileno()

        def readable() -> None:
            # Disarm before waking the reader. A second callback for the same
            # byte could otherwise leave a blocking read waiting for more.
            loop.remove_reader(fd)
            ready.set()

        try:
            while True:
                try:
                    loop.add_reader(fd, readable)
                except PermissionError:
                    # epoll cannot monitor regular files or /dev/null.
                    pass
                else:
                    await ready.wait()
                    ready.clear()
                data = os.read(fd, 4096)
                chunk, escape, _ = data.partition(b"\x1d")
                if chunk:
                    writer.write(chunk)
                    await writer.drain()
                if escape or not data:
                    return
        finally:
            loop.remove_reader(fd)

    try:
        if sys.stdin.isatty():
            tty.start()
        # The first repaint confirms acceptance. A busy worker closes immediately.
        first = await reader.read(8192)
        if not first:
            raise ConnectionError("worker is busy or unavailable")
        await tty.write_local(first)
        keyboard = asyncio.create_task(keys())
        display = asyncio.create_task(output())
        tasks = [keyboard, display]
        try:
            done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            for task in done:
                task.result()
            disconnected = display in done and keyboard not in done
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
    finally:
        writer.close()
        tty.close()
    if disconnected:
        print("worker disconnected (program ended or viewer fell behind)", file=sys.stderr)


def _attach(args: argparse.Namespace) -> None:
    try:
        asyncio.run(_local(Path(args.socket)))
    except (OSError, ValueError) as exc:
        raise SystemExit(str(exc)) from None


def add_worker_commands(sub: Any) -> None:
    worker = sub.add_parser("worker", help="run a persistent terminal worker")
    worker.add_argument("--id", required=True, help="stable worker name")
    worker.add_argument("--socket", required=True, help="local Unix socket in a private directory")
    worker.add_argument("--server", help="optional hub origin")
    worker.add_argument("--token-file", help="worker bearer token file")
    worker.add_argument("cmd", nargs="+", metavar="CMD", help="executable and its arguments")
    worker.set_defaults(func=_worker)
    local = sub.add_parser("attach", help="attach to a local terminal worker")
    local.add_argument("--socket", required=True, help="local Unix socket (Ctrl+] detaches)")
    local.set_defaults(func=_attach)
