#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-server
"""What each participant hears when a waiting browser takes the advisory turn."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any, Literal
from unittest.mock import AsyncMock

from provide.uterm.server.hosted_presence import HostedPresence

from provide.uterm.server.config_schema import SessionDefinition


async def observe(queue: Literal["display", "replay"]) -> dict[str, Any]:
    session = SessionDefinition(session_id="w", presence=True, keystroke_queue=queue)
    sender, other = object(), object()
    state = SimpleNamespace(browsers={sender: "admin", other: "admin"})
    tell = AsyncMock()
    hub = SimpleNamespace(registry={"w": state}, broadcast=AsyncMock(), router=SimpleNamespace(broadcast=tell))
    service = HostedPresence(hub, lambda _name: session)
    for socket, name in [(sender, "one"), (other, "two")]:
        await service.on_browser_connect("w", socket, "admin", SimpleNamespace(subject_id=name, tenant_id=None))
    keys = "ls\r"
    await service.handle_message("w", sender, {"type": "queued_input", "keys": keys})
    await service.handle_message("w", sender, {"type": "control_request"})
    seen, public, private = tell.await_args_list
    assert seen.kwargs["only"] == private.kwargs["only"] == {sender}
    assert public.kwargs["only"] == {other}
    return {
        "queue": queue,
        "keys": keys,
        "display": seen.args[1]["queued_keys"],
        "public": public.args[1]["queued_keys"],
        "transfer": private.args[1]["queued_keys"],
    }


async def main() -> None:
    corpus = {
        "idle_s": SessionDefinition(session_id="w").auto_transfer_idle_s,
        "warn_s": 10,
        "cases": [await observe("display"), await observe("replay")],
    }
    Path(__file__).with_name("deckmux_hosted_golden.json").write_text(
        json.dumps(corpus, sort_keys=True, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    asyncio.run(main())
