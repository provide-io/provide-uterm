#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What one reader may see of a session's events as they happen."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.server._http import error_text
from provide.uterm.server._patterns import compile_bounded
from provide.uterm.server.bridge.hub.event_bus import DEFAULT_MAX_PATTERN_LENGTH, screen_matches
from provide.uterm.server.bridge.hub.redaction import StreamRedactor
from provide.uterm.server.bridge.hub.refusals import OutputPolicyUnavailableError
from provide.uterm.server.bridge.hub.router_redaction import CONTENT_EVENT_TYPES, redact_event, without_people

if TYPE_CHECKING:
    from provide.uterm.server.bridge.hub.ext import OutputPolicyGate, PolicyContext

logger = get_logger(__name__)


async def policy_redactor(gate: OutputPolicyGate, context: PolicyContext) -> StreamRedactor | None:
    """What the output policy hides from the reader of *context*; ``None`` for nothing.

    Raises :class:`OutputPolicyUnavailableError` when the policy cannot be asked.
    """
    try:
        rules = await gate.get_redaction_rules(context)
    except Exception as exc:
        logger.warning("output_policy_failed worker_id=%s error=%s", context.worker_id, error_text(exc))
        raise OutputPolicyUnavailableError from exc
    return StreamRedactor(rules) if rules else None


class EventView:
    """Takes out what is not for the reader, by the output policy too, then filters.

    The bus hands every subscriber the same event. The reader's role was
    resolved when it subscribed; its rules are asked for with every event, as
    they are for every frame that is broadcast. There is no *policy* without a
    gate to ask. Whoever *only_watches* is not told of the people in the session.
    """

    def __init__(
        self, policy: tuple[OutputPolicyGate, PolicyContext] | None, pattern: str | None, *, only_watches: bool = False
    ) -> None:
        self._policy = policy
        self._only_watches = only_watches
        self._pattern = None if pattern is None else compile_bounded(pattern, DEFAULT_MAX_PATTERN_LENGTH)

    async def show(self, event: dict[str, Any]) -> dict[str, Any] | None:
        """*event* as the reader may see it, or ``None`` if it is not for them or their pattern does not match that."""
        if self._only_watches:
            seen = without_people(event)
            if seen is None:
                return None
            event = seen
        if self._policy is not None and event["type"] in CONTENT_EVENT_TYPES:
            redactor = await policy_redactor(*self._policy)
            if redactor is not None:
                event = redact_event(event, redactor)
        return event if self._pattern is None or screen_matches(event, self._pattern) else None
