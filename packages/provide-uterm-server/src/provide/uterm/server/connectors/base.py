#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Connector abstraction for hosted terminal sessions."""

from __future__ import annotations

import time
from abc import ABC, abstractmethod
from typing import Any

#: How long a session whose write failed is still read for what the other end said last.
LAST_OUTPUT_S = 2.0


class SessionConnector(ABC):
    """Abstract connector used by HostedSessionRuntime."""

    @abstractmethod
    async def start(self) -> None:
        """Start the upstream session."""

    @abstractmethod
    async def stop(self) -> None:
        """Stop the upstream session."""

    @abstractmethod
    def is_connected(self) -> bool:
        """Return True if the connector is live."""

    @abstractmethod
    async def poll_messages(self) -> list[dict[str, Any]]:
        """Return any spontaneous worker-protocol messages to emit."""

    async def last_output(self) -> list[dict[str, Any]]:
        """What the other end had still said when a write found it gone.

        Nobody polls a session that has ended, so this reads until the reading
        ends too; one that stays silent without ending is given up.
        """
        said: list[dict[str, Any]] = []
        give_up_at = time.monotonic() + LAST_OUTPUT_S
        while self.is_connected() and time.monotonic() < give_up_at:
            said += await self.poll_messages()
        return said

    @abstractmethod
    async def handle_input(self, data: str) -> list[dict[str, Any]]:
        """Process user input and return worker-protocol messages."""

    @abstractmethod
    async def handle_control(self, action: str) -> list[dict[str, Any]]:
        """Process a control action and return worker-protocol messages."""

    @abstractmethod
    async def get_snapshot(self) -> dict[str, Any]:
        """Return a worker-protocol snapshot message."""

    @abstractmethod
    async def get_analysis(self) -> str:
        """Return a human-readable analysis string."""

    @abstractmethod
    async def set_mode(self, mode: str) -> list[dict[str, Any]]:
        """Apply an input mode change and return worker-protocol messages."""

    @abstractmethod
    async def clear(self) -> list[dict[str, Any]]:
        """Clear/reset the session state."""
