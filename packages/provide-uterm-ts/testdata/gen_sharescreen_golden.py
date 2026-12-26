#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-server
"""Generate the screens shown to a late browser of a hosted terminal share.

Every case starts with a fresh tunnel. Each step sends decoded output (repeated
when indicated), supplies a snapshot, replaces the agent, or closes the socket.
The screen is the result for a newly registered browser, null for no snapshot.
The limit counts Unicode code points. The agent sends no snapshots on demand.
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.tunnel.fastapi_routes import SHARE_SCREEN_CHARS, _handle_control, _show

OUT = Path(__file__).with_name("sharescreen_golden.json")
CASES: list[tuple[str, list[dict[str, Any]]]] = [
    (
        "a terminal with no snapshots",
        [
            {"output": ""},
            {"output": "é界🙂\r\n"},
            {"output": "\x1b[36mready\x1b[0m\r\n$ "},
            {"close": True},
        ],
    ),
    (
        "a new screen and more output",
        [
            {"output": "old"},
            {"snapshot": "new"},
            {"output": "\r\nmore"},
            {"snapshot": ""},
            {"close": True},
        ],
    ),
    (
        "only the current connection",
        [
            {"output": "old"},
            {"replace": True},
            {"output": "new"},
            {"close": True},
        ],
    ),
    (
        "the last Unicode characters",
        [
            {"output": "old"},
            {"output": "🙂x", "repeat": SHARE_SCREEN_CHARS // 2},
            {"output": "!"},
            {"close": True},
        ],
    ),
]


async def scenario(name: str, steps: list[dict[str, Any]]) -> dict[str, Any]:
    hub = TermHub(allow_workers_without_token=True)
    agent = AsyncMock()
    await hub.register_worker("one", agent, is_tunnel_worker=True)
    result = []
    for step in steps:
        if "output" in step:
            await _show(hub, "one", step["output"] * step.get("repeat", 1), agent)
        elif "snapshot" in step:
            payload = json.dumps({"type": "snapshot", "screen": step["snapshot"]}).encode()
            await _handle_control(hub, agent, "one", payload)
        elif "replace" in step:
            old, agent = agent, AsyncMock()
            await hub.register_worker("one", agent, is_tunnel_worker=True)
            await hub.deregister_worker("one", old)
        else:
            await hub.deregister_worker("one", agent)
        viewer = AsyncMock()
        initial = await hub.register_browser("one", viewer, "viewer")
        result.append({**step, "screen": (initial["initial_snapshot"] or {}).get("screen")})
        await hub.cleanup_browser_disconnect("one", viewer, False)
    return {"name": name, "steps": result}


async def main() -> None:
    cases = [await scenario(name, steps) for name, steps in CASES]
    OUT.write_text(
        json.dumps({"limit": SHARE_SCREEN_CHARS, "cases": cases}, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    asyncio.run(main())
