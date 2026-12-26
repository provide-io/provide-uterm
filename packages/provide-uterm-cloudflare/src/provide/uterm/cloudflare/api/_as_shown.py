#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session's events, as whoever asks may read them."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from provide.uterm.cloudflare.auth.access import without_people

if TYPE_CHECKING:
    from collections.abc import Iterable

    from provide.uterm.cloudflare.contracts import RuntimeProtocol


async def as_shown(
    runtime: RuntimeProtocol, request: object, events: Iterable[dict[str, Any]]
) -> Iterable[dict[str, Any]]:
    """*events* for the caller, who may be watching a public session from outside its tenant."""
    if await runtime.is_of_the_tenant(request):
        return events
    return (seen for event in events if (seen := without_people(event)) is not None)
