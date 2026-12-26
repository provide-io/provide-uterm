#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-server
"""What two waiting browsers hear and how often the worker is asked again at five seconds."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any, Literal
from unittest.mock import AsyncMock, patch

from provide.uterm.bridge.contracts import SCREEN_QUESTION_LOST_S
from provide.uterm.server.bridge.hub import TermHub, screen_for_one


async def observe(mode: Literal["keep", "retry", "warn"]) -> dict[str, Any]:
    hub = TermHub(join_screen_timeout=mode)
    worker = AsyncMock()
    await hub.register_worker("one", worker)
    with (
        patch.object(hub, "send_worker", new_callable=AsyncMock) as send,
        patch.object(type(hub.router), "broadcast", new_callable=AsyncMock) as show,
        patch.object(screen_for_one, "_wait", new_callable=AsyncMock),
    ):
        for _ in range(2):
            browser = AsyncMock()
            await hub.register_browser("one", browser, "viewer")
            await hub.request_screen_for("one", browser)
        state = hub.registry.get("one")
        if state and state.screen_timeout:
            await state.screen_timeout
        return {"mode": mode, "asked": send.await_count - 1, "warned": show.await_count > 0}


async def main() -> None:
    corpus = {
        "seconds": int(SCREEN_QUESTION_LOST_S),
        "warning": screen_for_one.SCREEN_WARNING,
        "cases": [await observe("keep"), await observe("retry"), await observe("warn")],
    }
    Path(__file__).with_name("joinscreentimeout_golden.json").write_text(
        json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    asyncio.run(main())
