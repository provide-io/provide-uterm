#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a browser is told first, and again when it takes up its session."""

from __future__ import annotations

import time
from typing import TYPE_CHECKING, Any

from provide.uterm.bridge.contracts import (
    CURRENT_PROTOCOL_VERSION,
    MAX_PROTOCOL_VERSION,
    MIN_PROTOCOL_VERSION,
    PREFERRED_PROTOCOL_VERSION,
)

if TYPE_CHECKING:
    from provide.uterm.cloudflare.contracts import RuntimeProtocol


def hello_frame(
    runtime: RuntimeProtocol, browser_role: str, resume_token: str | None, *, presence: bool, resumed: bool = False
) -> dict[str, Any]:
    """Say what the session is, and what a browser may do there.

    *presence* is whether it is told of the other people there, and they of it.
    Without a *resume_token* there is nothing to come back with.
    """
    hello: dict[str, Any] = {
        "type": "hello",
        "worker_id": runtime.worker_id,
        "worker_online": runtime.worker_ws is not None or runtime._ushell is not None,
        "can_hijack": browser_role == "admin",
        "input_mode": runtime.input_mode,
        "role": browser_role,
        "hijack_control": "ws",
        "hijack_step_supported": True,
        "resume_supported": resume_token is not None,
        "presence_enabled": presence,
        "protocol_version": CURRENT_PROTOCOL_VERSION,
        "protocol": {
            "selected": PREFERRED_PROTOCOL_VERSION,
            "server_min": MIN_PROTOCOL_VERSION,
            "server_max": MAX_PROTOCOL_VERSION,
        },
        "ts": time.time(),
    }
    if resume_token is not None:
        hello["resume_token"] = resume_token
    if resumed:
        hello["resumed"] = True
    return hello
