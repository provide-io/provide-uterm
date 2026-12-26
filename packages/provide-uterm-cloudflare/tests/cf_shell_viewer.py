#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""An admin before the shell at the edge, and what is on their screen."""

from __future__ import annotations

from cf_session_doubles import Edge, Socket, signed_in

SHELL = "ushell-1"
ADMIN = signed_in("admin", "carol")
BROWSER = f"/ws/browser/{SHELL}/term"


class Viewer:
    """Paints a snapshot anew, and goes on from there with the output."""

    def __init__(self, edge: Edge, socket: Socket) -> None:
        self.edge, self.socket, self._shown = edge, socket, ""

    @classmethod
    async def of(cls, edge: Edge) -> Viewer:
        return cls(edge, await edge.join(BROWSER, ADMIN))

    @property
    def shown(self) -> str:
        for frame in self.socket.take():
            if frame["type"] == "snapshot":
                self._shown = frame["screen"]
            elif frame["type"] == "data":
                self._shown += frame["data"]
        return self._shown

    async def type(self, keys: str) -> None:
        await self.edge.say(self.socket, {"type": "input", "data": keys})
