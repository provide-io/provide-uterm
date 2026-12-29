#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a viewer is finally sent.

* ``startup_states``: what a browser learns when it is let in of what changed
  since it was registered. ``hijack`` and ``release`` are another browser's, and
  announced. Only the last ``hijack_state`` is kept, and it is made when it is
  sent: its owner is ``me`` for one browser and ``other`` for the rest. (Output
  that comes meanwhile is in ``slowbrowser``.)
* ``startup_window``: frames broadcast while a browser is still starting up are
  held and released to it on activation. A held screen goes through the output
  policy for that browser's role, exactly as a live one does. ``policy`` maps a
  role to its rules (null means no policy is configured), ``broadcast`` is what
  arrived during the window and ``released`` what the browser was then sent.
* ``hijack_snapshot``: the screen ``GET /worker/{id}/hijack/{hid}/snapshot``
  answers with. Holding the lease does not exempt its holder: ``stored`` goes
  through the output policy for ``role``, and ``prompt_id`` is read from what
  is left (``snapshot`` and ``prompt_id`` are the answer's own fields).
* ``event_readers``: what a reader of each role gets of the session's events
  ``published``, from any reader: the event ring, the long-poll, the SSE stream,
  ``GET /worker/{id}/hijack/{hid}/events``, and a session webhook, which reads as
  whoever registered it. ``pattern`` filters what the reader is shown, never
  what is stored, or it would tell what the policy hides.
* ``recording_reads``: the events each way to read a running session's recording
  shows right after ``note`` was recorded, before the recorder's own flush.
* ``page_bootstrap``: the script element a page carries its data in, for a
  session called ``title``. No ``<`` survives in ``element`` between its tags.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_security_output_golden.py
"""

from __future__ import annotations

import asyncio
import json
import tempfile
import time
from pathlib import Path
from typing import Any
from unittest import mock

from fastapi import Request

from provide.uterm.control_channel import ControlFrameDecoder
from provide.uterm.recording import LocalFileRecordingStore
from provide.uterm.server.bridge.hub import EventBus, TermHub
from provide.uterm.server.bridge.hub.ext import RedactionRule
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.routes.rest import _hijack_snapshot
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.registry import SessionRegistry
from provide.uterm.server.ui import _bootstrap_tag
from provide.uterm.session_logger import SessionLogger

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


OPERATOR_POLICY = {"operator": VIEWER_POLICY["viewer"]}
PROMPT_SCREEN: dict[str, Any] = {**FULL_SCREEN, "prompt_detected": {"matched": "SECRET-1", "prompt_id": "login"}}

# (name, role, policy, stored screen)
HIJACK_CASES: list[tuple[str, str, dict[str, list[dict[str, str]]] | None, dict[str, Any]]] = [
    ("an operator under a policy", "operator", OPERATOR_POLICY, PROMPT_SCREEN),
    ("a role the policy leaves alone", "admin", OPERATOR_POLICY, PROMPT_SCREEN),
    ("no policy", "operator", None, PROMPT_SCREEN),
    (
        "a prompt id that is itself hidden",
        "operator",
        OPERATOR_POLICY,
        {**SCREEN, "prompt_detected": {"prompt_id": "SECRET-1"}},
    ),
]


TITLES = ["plain", "</script><script>x()</script>", "<!--<script>", "a < b & c > d", "\u00e9 \u2028 '\"\\"]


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


async def _state_case(name: str, steps: list[str]) -> dict[str, Any]:
    """What a viewer is told at the end of its startup window, if this happens in it."""
    hub = TermHub()
    worker, driver, late = mock.AsyncMock(), mock.AsyncMock(), mock.AsyncMock()
    await hub.register_worker("w1", worker)
    await hub.register_browser("w1", driver, "admin")
    await hub.register_browser("w1", late, "viewer", defer_broadcast=True)
    for step in steps:
        if step == "hijack":
            await hub.try_acquire_ws_hijack("w1", driver)
            await hub.broadcast_hijack_state("w1")
        elif step == "release":
            await hub.try_release_ws_hijack("w1", driver)
            await hub.broadcast_hijack_state("w1")
        elif step in {"open", "hijack mode"}:
            await hub.set_input_mode("w1", "open" if step == "open" else "hijack")
        else:
            await hub.broadcast("w1", {"type": step})
    late.send_text.assert_not_called()
    await hub.activate_browser_broadcasts("w1", late)
    decoder = ControlFrameDecoder()
    released = [event.control for call in late.send_text.call_args_list for event in decoder.feed(call.args[0])]
    for frame in released:
        frame.pop("ts", None)
        if frame.get("lease_expires_at") is not None:
            frame["lease_expires_at"] = "a time"
    return {"name": name, "steps": steps, "released": released}


STATE_CASES: list[tuple[str, list[str]]] = [
    ("nothing happens", []),
    ("a hijack begins", ["hijack"]),
    ("a hijack begins and ends", ["hijack", "release"]),
    ("a hijack begins, then something else happens", ["hijack", "http_req", "presence_sync"]),
    ("the hijack changes behind something else", ["hijack", "presence_sync", "release"]),
    ("the input mode changes", ["open"]),
    ("the input mode changes twice", ["open", "hijack mode"]),
    ("the worker goes", ["worker_disconnected"]),
    ("the worker goes and comes back", ["worker_disconnected", "worker_connected"]),
    ("what the worker says, but not where a cursor is", ["presence_update", "status", "analysis"]),
]


async def _hijack_case(
    name: str, role: str, policy: dict[str, list[dict[str, str]]] | None, stored: dict[str, Any]
) -> dict[str, Any]:
    hub = TermHub(output_policy_gate=None if policy is None else _Policy(policy))
    await hub.register_worker("w1", mock.AsyncMock())
    await hub.try_acquire_rest_hijack("w1", owner="alice", lease_s=60, hijack_id="h1", now=time.monotonic())
    await hub.commit_snapshot_event("w1", stored)
    principal = Principal(subject_id="alice", roles=frozenset({role}), scopes=frozenset())
    request = Request({"type": "http", "state": {"uterm_principal": principal}})
    answer = await _hijack_snapshot(hub, request, "w1", "h1", 50)
    return {
        "name": name,
        "role": role,
        "policy": policy,
        "stored": stored,
        "snapshot": answer["snapshot"],
        "prompt_id": answer["prompt_id"],
    }


PUBLISHED: list[tuple[str, dict[str, Any]]] = [
    ("term", {"data": "code SECRET-1"}),
    (
        "snapshot",
        {
            "screen": "code SECRET-1",
            "raw_tail": "code SECRET-1",
            "prompt_detected": {"prompt_id": "login", "matched": "SECRET-1"},
        },
    ),
    ("analysis", {"formatted": "saw SECRET-1", "raw": {"found": ["SECRET-1"]}}),
    ("annotation", {"text": "SECRET-1 is shown", "level": 2}),
    ("hijack_step", {"owner": "alice"}),
]
READERS: list[tuple[str, str, bool, str | None]] = [
    ("a viewer", "viewer", True, None),
    ("an operator", "operator", True, None),
    ("no policy", "viewer", False, None),
    ("a viewer's pattern matches what is hidden", "viewer", True, "SECRET"),
    ("a viewer's pattern matches the replacement", "viewer", True, "hidden"),
    ("an operator's pattern matches what is shown", "operator", True, "SECRET"),
]


async def _event_case(name: str, role: str, governed: bool, pattern: str | None) -> dict[str, Any]:
    policy = VIEWER_POLICY if governed else None
    hub = TermHub(output_policy_gate=None if policy is None else _Policy(policy), event_bus=EventBus())
    await hub.register_worker("w1", mock.AsyncMock())
    reader = Request(
        {
            "type": "http",
            "state": {"uterm_principal": Principal(subject_id="alice", roles=frozenset({role}), scopes=frozenset())},
        }
    )
    registry = SessionRegistry([], hub=hub, public_base_url="", recording=RecordingConfig())
    watching = asyncio.ensure_future(registry.watch_session_events("w1", pattern=pattern, recipient=reader))
    while not hub.event_bus.subscriber_count("w1"):
        await asyncio.sleep(0)
    for kind, data in PUBLISHED:
        if kind == "snapshot":
            await hub.commit_snapshot_event("w1", {"type": kind, **data})
        else:
            await hub.append_event("w1", kind, data)
    hub.event_bus.close_worker("w1")
    seen = [{"type": event["type"], "data": event["data"]} for event in (await watching)["events"]]
    ring = await registry.events("w1", recipient=reader)
    if pattern is None and seen != [{"type": event["type"], "data": event["data"]} for event in ring]:
        raise AssertionError(f"{name}: the ring and the bus disagree")
    return {"name": name, "role": role, "policy": policy, "pattern": pattern, "seen": seen}


async def _recording_case(read: str) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as directory:
        store = LocalFileRecordingStore(Path(directory))
        session = SessionDefinition(session_id="s1", display_name="s1", connector_type="shell")
        registry = SessionRegistry(
            [session], hub=TermHub(), public_base_url="", recording=RecordingConfig(), recording_store=store
        )
        recorder = SessionLogger(store)
        registry._runtime_for(session)._logger = recorder
        await recorder.start("s1")
        await recorder.log_event("note", {})
        if read == "download":
            path = await registry.recording_path("s1")
            shown = [json.loads(line) for line in path.read_text().splitlines()] if path else []
        else:
            shown = await registry.recording_entries("s1")
        await recorder.stop()
    return {"read": read, "events": [entry["event"] for entry in shown]}


def main() -> None:
    corpus = {
        "startup_states": [asyncio.run(_state_case(*case)) for case in STATE_CASES],
        "startup_window": [asyncio.run(_startup_case(*case)) for case in STARTUP_CASES],
        "hijack_snapshot": [asyncio.run(_hijack_case(*case)) for case in HIJACK_CASES],
        "event_readers": {
            "published": [{"type": kind, "data": data} for kind, data in PUBLISHED],
            "cases": [asyncio.run(_event_case(*case)) for case in READERS],
        },
        "recording_reads": [asyncio.run(_recording_case(read)) for read in ("entries", "download")],
        "page_bootstrap": [{"title": title, "element": _bootstrap_tag({"title": title})} for title in TITLES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
