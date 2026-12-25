#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What one reader may see of a session's events as they happen."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from provide.uterm.server.bridge.hub.event_bus import _compile_pattern, screen_matches
from provide.uterm.server.bridge.hub.redaction import StreamRedactor
from provide.uterm.server.bridge.hub.router_redaction import CONTENT_EVENT_TYPES, redact_event

if TYPE_CHECKING:
    from provide.uterm.server.bridge.hub.ext import OutputPolicyGate, PolicyContext


class EventView:
    """Redacts each event by the reader's output policy, then filters it.

    The bus hands every subscriber the same event. The reader's role was
    resolved when it subscribed; its rules are asked for with every event, as
    they are for every frame that is broadcast.
    """

    def __init__(self, gate: OutputPolicyGate, context: PolicyContext, pattern: str | None) -> None:
        self._gate = gate
        self._context = context
        self._pattern = _compile_pattern(pattern)

    async def show(self, event: dict[str, Any]) -> dict[str, Any] | None:
        """*event* as the reader may see it, or ``None`` if its pattern does not match that."""
        if event["type"] in CONTENT_EVENT_TYPES:
            rules = await self._gate.get_redaction_rules(self._context)
            if rules:
                event = redact_event(event, StreamRedactor(rules))
        return event if self._pattern is None or screen_matches(event, self._pattern) else None
