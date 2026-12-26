#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a connection held is given back when it ends, whatever becomes of its handler."""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Coroutine

    from provide.uterm.server.bridge.hub import TermHub

# For how long a handler that is cancelled stays with what is left to do. Most of it
# is telling the others of the session, and one of them may take nothing.
_LIMIT_S = 5.0


async def see_through(hub: TermHub, departure: Coroutine[Any, Any, None]) -> None:
    """Wait until *departure* is done, and only then be cancelled.

    A server that shuts down cancels a handler wherever it waits, and so does a
    client in a test that leaves. After ``_LIMIT_S`` it goes on without anybody
    who waits; the hub ends it when it shuts down.
    """
    task = asyncio.create_task(departure)
    hub._background_tasks.add(task)
    task.add_done_callback(hub._background_tasks.discard)
    cancelled: asyncio.CancelledError | None = None
    ends_at = asyncio.get_running_loop().time() + _LIMIT_S
    while not task.done() and (left := ends_at - asyncio.get_running_loop().time()) > 0:
        try:
            await asyncio.wait({task}, timeout=left)
        except asyncio.CancelledError as exc:
            cancelled = cancelled or exc
    if cancelled is not None:
        # The same one: whoever cancelled knows it by its message.
        raise cancelled
    if task.done():
        task.result()
