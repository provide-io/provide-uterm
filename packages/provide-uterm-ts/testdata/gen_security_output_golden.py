#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a viewer is finally sent.

* ``startup_window``: frames broadcast while a browser is still starting up are
  held and released to it on activation. A held screen goes through the output
  policy for that browser's role, exactly as a live one does. ``policy`` maps a
  role to its rules (null means no policy is configured), ``broadcast`` is what
  arrived during the window and ``released`` what the browser was then sent.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_security_output_golden.py
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any
from unittest import mock

from provide.uterm.control_channel import ControlFrameDecoder
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.ext import RedactionRule

OUT = Path(__file__).with_name("security_output_golden.json")

VIEWER_POLICY: dict[str, list[dict[str, str]]] = {
    "viewer": [{"pattern": "SECRET-[0-9]+", "replacement": "[hidden]"}],
}

SCREEN: dict[str, Any] = {"type": "snapshot", "screen": "token SECRET-1\n$ ", "ts": 1.0}
FULL_SCREEN: dict[str, Any] = {
    **SCREEN,
    "raw_tail": "\x1b[1mSECRET-1\x1b[0m",
    "prompt_detected": {"matched": "SECRET-1", "name": "login"},
}
REQUEST: dict[str, Any] = {"type": "http_req", "id": "r1", "url": "/SECRET-1", "_channel": "http"}
LEAVE: dict[str, Any] = {"type": "presence_leave", "user_id": "SECRET-1"}

# (name, role, policy, frames broadcast during the window)
STARTUP_CASES: list[tuple[str, str, dict[str, list[dict[str, str]]] | None, list[dict[str, Any]]]] = [
    ("a viewer under a policy", "viewer", VIEWER_POLICY, [SCREEN]),
    ("every field of a screen that carries text", "viewer", VIEWER_POLICY, [FULL_SCREEN]),
    ("a role the policy leaves alone", "admin", VIEWER_POLICY, [FULL_SCREEN]),
    ("no policy", "viewer", None, [FULL_SCREEN]),
    ("only the newest screen", "viewer", VIEWER_POLICY, [{**SCREEN, "screen": "SECRET-0"}, SCREEN]),
    ("a screen among other frames", "viewer", VIEWER_POLICY, [REQUEST, SCREEN, LEAVE]),
]


class _Policy:
    def __init__(self, rules: dict[str, list[dict[str, str]]]) -> None:
        self._rules = rules

    async def get_redaction_rules(self, context: Any) -> list[RedactionRule]:
        return [RedactionRule(**rule) for rule in self._rules.get(context.role, [])]


async def _startup_case(
    name: str, role: str, policy: dict[str, list[dict[str, str]]] | None, frames: list[dict[str, Any]]
) -> dict[str, Any]:
    hub = TermHub(output_policy_gate=None if policy is None else _Policy(policy))
    await hub.register_worker("w1", mock.AsyncMock())
    browser = mock.AsyncMock()
    browser.state.uterm_principal = None
    await hub.register_browser("w1", browser, role, defer_broadcast=True)
    for frame in frames:
        await hub.broadcast("w1", dict(frame))
    browser.send_text.assert_not_called()
    await hub.activate_browser_broadcasts("w1", browser)
    decoder = ControlFrameDecoder()
    released = [event.control for call in browser.send_text.call_args_list for event in decoder.feed(call.args[0])]
    return {"name": name, "role": role, "policy": policy, "broadcast": frames, "released": released}


def main() -> None:
    corpus = {"startup_window": [asyncio.run(_startup_case(*case)) for case in STARTUP_CASES]}
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
