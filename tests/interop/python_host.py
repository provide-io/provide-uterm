#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise the Python worker SDK for the shared, offline host matrix."""

from __future__ import annotations

import asyncio
import json
import sys
from pathlib import Path

from provide.uterm.persistent_worker import PersistentWorker


def emit(event: str, **fields: object) -> None:
    print(json.dumps({"event": event, **fields}), flush=True)


async def main() -> None:
    worker = PersistentWorker(
        "outside",
        Path(sys.argv[1]),
        sys.argv[2:],
        on_attachment=lambda attached: emit("attach", attached=attached),
    )
    task = asyncio.create_task(worker.run())
    try:
        async with asyncio.timeout(10):
            while "READY" not in worker.snapshot()["screen"]:
                if task.done():
                    task.result()
                    raise RuntimeError("test program ended before READY")
                await asyncio.sleep(0.01)
        emit("ready")
        while command := await asyncio.to_thread(sys.stdin.readline):
            match command.rstrip("\n"):
                case "snapshot":
                    snapshot = worker.snapshot()
                    emit("snapshot", **{k: snapshot[k] for k in ("screen", "cursor", "cols", "rows", "screen_hash")})
                case "send":
                    await worker.send(b"H")
                case "prompt":
                    emit("key", key=await worker.prompt("Choose?", timeout=10))
                case "stop":
                    await worker.send(b"Q")
                    await asyncio.wait_for(task, 10)
                    break
    finally:
        await worker.shutdown()
        await task
    emit("exit", code=worker.exit_code)


if __name__ == "__main__":
    asyncio.run(main())
