#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever watches a public session from outside its tenant reads what happens in it, and not who did it."""

from __future__ import annotations

import asyncio
import json
import threading
import time
from pathlib import Path
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus
from provide.uterm.server.bridge.hub.ext import PolicyDecision, RedactionRule

from .tenant_helpers import (
    ALICE,
    NAMESAKE,
    OUTSIDERS,
    ROOT,
    heard,
    is_type,
    person,
    shared_server,
    worker_of,
)

PUBLIC = "acmes-public"
#: Everything written about a session that says who, and what of it is for an outsider.
WRITTEN: list[tuple[str, dict[str, Any], dict[str, Any] | None]] = [
    ("hijack_acquired", {"hijack_id": "h", "owner": "alice", "lease_s": 60}, {"hijack_id": "h", "lease_s": 60}),
    ("hijack_released", {"hijack_id": "h", "owner": "alice"}, {"hijack_id": "h"}),
    ("input_send", {"owner": "dashboard_ws", "keys": "ls"}, {"keys": "ls"}),
    ("annotation", {"label": "here", "principal": "alice"}, {"label": "here"}),
    ("something_new", {"principal": "alice", "tenant_id": "acme", "n": 1}, {"n": 1}),
    ("terminal.fanout.hold", {"command": "reboot", "principal": "alice", "request_id": "r"}, None),
    ("approval_resolved", {"request_id": "r", "outcome": "denied", "detail": "not today"}, None),
    ("hijack_step", {"hijack_id": "h"}, {"hijack_id": "h"}),
]
SAID = [(kind, said) for kind, _, said in WRITTEN if said is not None]
EVERYTHING = [(kind, data) for kind, data, _ in WRITTEN]


def _write(client: TestClient) -> None:
    hub: TermHub = client.app.state.uterm_hub  # type: ignore[attr-defined]
    for kind, data in EVERYTHING:
        client.portal.call(hub.append_event, PUBLIC, kind, dict(data))  # type: ignore[union-attr]


def _of(events: list[dict[str, Any]]) -> list[tuple[str, dict[str, Any]]]:
    """Those of them that this test wrote."""
    return [(one["type"], one["data"]) for one in events if one["type"] in {kind for kind, _ in EVERYTHING}]


@pytest.mark.parametrize("who", [*OUTSIDERS.values(), person("eve", "viewer", "globex")], ids=[*OUTSIDERS, "viewer"])
def test_an_outsider_reads_events_without_who(tmp_path: Path, who: dict[str, str]) -> None:
    with shared_server(tmp_path) as client, worker_of(client, PUBLIC):
        _write(client)
        at = f"/api/sessions/{PUBLIC}/events"
        assert _of(client.get(at, headers=who).json()) == SAID
        # What one reads, another does not lose.
        for insider in (ALICE, ROOT):
            assert _of(client.get(at, headers=insider).json()) == EVERYTHING


def _watching(client: TestClient) -> set[str]:
    """Who listens to the events of the session now."""
    hub: TermHub = client.app.state.uterm_hub  # type: ignore[attr-defined]
    return {one.sub_id for one in hub.event_bus._subs.get(PUBLIC, [])}  # type: ignore[union-attr]


def _watched(client: TestClient, who: dict[str, str], query: str = "") -> list[tuple[str, dict[str, Any]]]:
    answers: list[Any] = []
    path = f"/api/sessions/{PUBLIC}/events/watch?timeout_ms=5000{query}"
    thread = threading.Thread(target=lambda: answers.append(client.get(path, headers=who).json()))
    before = _watching(client)
    thread.start()
    while _watching(client) <= before:
        assert thread.is_alive(), f"it ended before it listened: {answers}"
        time.sleep(0.01)
    _write(client)
    thread.join()
    return _of(answers[0]["events"])


def test_an_outsider_who_waits_for_events_gets_them_without_who(tmp_path: Path) -> None:
    with shared_server(tmp_path) as client, worker_of(client, PUBLIC):
        assert _watched(client, NAMESAKE) == SAID
        assert _watched(client, ALICE) == EVERYTHING
        assert _watched(client, NAMESAKE, "&event_types=terminal.fanout.hold,hijack_step") == [SAID[-1]]


async def _streamed(client: TestClient, who: dict[str, str]) -> list[tuple[str, dict[str, Any]]]:
    app: Any = client.app
    done, events = asyncio.Event(), list[dict[str, Any]]()

    # As a server does it: the request is there at once, and its end when somebody goes.
    request = [{"type": "http.request", "body": b"", "more_body": False}]

    async def receive() -> Any:
        if request:
            return request.pop()
        await done.wait()
        return {"type": "http.disconnect"}

    async def send(message: Any) -> None:
        for line in message.get("body", b"").decode().splitlines():
            if line.startswith("data: "):
                events.append(json.loads(line.removeprefix("data: ")))
        if events and events[-1]["type"] == "hijack_step":
            done.set()

    raw = [(name.encode(), value.encode()) for name, value in who.items()]
    path = f"/api/sessions/{PUBLIC}/events/stream"
    scope = {"type": "http", "method": "GET", "path": path, "query_string": b"", "headers": raw}
    before = _watching(client)
    stream = asyncio.create_task(app(scope, receive, send))
    hub = app.state.uterm_hub
    while _watching(client) <= before:
        assert not stream.done(), f"it ended before it listened: {stream}"
        await asyncio.sleep(0.01)
    for kind, data in EVERYTHING:
        await hub.append_event(PUBLIC, kind, dict(data))
    await stream
    return _of([one for one in events if "data" in one])


def test_a_stream_of_events_to_an_outsider_does_not_say_who(tmp_path: Path) -> None:
    with shared_server(tmp_path) as client, worker_of(client, PUBLIC):
        assert client.portal is not None
        assert client.portal.call(_streamed, client, NAMESAKE) == SAID
        assert client.portal.call(_streamed, client, ALICE) == EVERYTHING


def test_the_record_of_a_session_does_not_tell_an_outsider_whose_it_is(tmp_path: Path) -> None:
    with shared_server(tmp_path) as client:
        for who, *whose in ((NAMESAKE, None, None), (ALICE, "alice", "acme"), (ROOT, "alice", "acme")):
            records = {one["session_id"]: one for one in client.get("/api/sessions", headers=who).json()}
            for record in (records[PUBLIC], client.get(f"/api/sessions/{PUBLIC}", headers=who).json()):
                assert [record["owner"], record["tenant_id"]] == whose


@pytest.mark.parametrize("decision", ["deny", "expire"])
def test_an_outsider_is_not_told_what_became_of_a_command(tmp_path: Path, decision: str) -> None:
    async def settle(hub: TermHub) -> None:
        now = time.time()
        request = ApprovalRequest(
            "r",
            PUBLIC,
            "alice",
            None,
            "reboot\n",
            ApprovalStatus.PENDING,
            now,
            now + (60 if decision == "deny" else -1),
        )
        assert hub.approval_store.add(request)
        if decision == "deny":
            verdict = PolicyDecision(action="deny", reason="alice asked me not to")
            await hub.resolve_approval(PUBLIC, "r", verdict, "reboot\n")
        else:
            await hub.approval_store.cleanup_expired()
        await hub.broadcast(PUBLIC, {"type": "term", "data": "the end"})

    path = f"/ws/browser/{PUBLIC}/term"
    with (
        shared_server(tmp_path) as client,
        worker_of(client, PUBLIC),
        client.websocket_connect(path, headers=NAMESAKE) as outsider,
        client.websocket_connect(path, headers=ALICE) as alice,
    ):
        for socket in (outsider, alice):
            heard(socket, is_type("hijack_state"))
        client.portal.call(settle, client.app.state.uterm_hub)  # type: ignore[union-attr, attr-defined]
        told = {}
        for name, socket in (("outsider", outsider), ("alice", alice)):
            frames = heard(socket, lambda frame: isinstance(frame, str) and "the end" in frame)
            told[name] = [f for f in frames if "REJECTED" in str(f) or "approval_resolved" in str(f)]
        assert told["outsider"] == []
        assert len(told["alice"]) == (2 if decision == "deny" else 1)


def test_nothing_that_an_outsiders_terminal_hears_says_who(tmp_path: Path) -> None:
    """Everything that alice does there, and the frames of all of it."""
    path = f"/ws/browser/{PUBLIC}/term"
    who = person("alexandria", "admin")
    with (
        shared_server(tmp_path) as client,
        worker_of(client, PUBLIC, "hijack"),
        client.websocket_connect(path, headers=NAMESAKE) as outsider,
        client.websocket_connect(path, headers=who),
    ):
        lease = {"owner": "alexandria", "lease_s": 60}
        taken = client.post(f"/worker/{PUBLIC}/hijack/acquire", json=lease, headers=who)
        assert taken.status_code == 200, taken.text
        said = {"label": "here", "description": ""}
        assert client.post(f"/api/sessions/{PUBLIC}/annotate", json=said, headers=who).status_code == 200
        at = f"/worker/{PUBLIC}/hijack/{taken.json()['hijack_id']}/release"
        assert client.post(at, headers=who).status_code == 200
        hub = client.app.state.uterm_hub  # type: ignore[attr-defined]
        client.portal.call(hub.broadcast, PUBLIC, {"type": "term", "data": "the end"})  # type: ignore[union-attr]
        frames = heard(outsider, lambda frame: isinstance(frame, str) and "the end" in frame)
        assert any(is_type("hijack_state")(frame) for frame in frames)
        assert "alexandria" not in str(frames)


def test_an_outsider_is_not_told_who_types_from_elsewhere(tmp_path: Path) -> None:
    path = f"/ws/browser/{PUBLIC}/term"
    with (
        shared_server(tmp_path) as client,
        worker_of(client, PUBLIC),
        client.websocket_connect(path, headers=NAMESAKE) as outsider,
        client.websocket_connect(path, headers=ALICE) as alice,
    ):
        for socket in (outsider, alice):
            heard(socket, is_type("hijack_state"))
        hub = client.app.state.uterm_hub  # type: ignore[attr-defined]
        for frame in (
            {"type": "fanout_input", "group_id": "g", "send_id": "s", "command": "ls", "from_principal": "alice"},
            {"type": "term", "data": "the end"},
        ):
            client.portal.call(hub.broadcast, PUBLIC, frame)  # type: ignore[union-attr]
        told = [
            sum(map(is_type("fanout_input"), heard(socket, lambda frame: "the end" in str(frame))))
            for socket in (outsider, alice)
        ]
        assert told == [0, 1]


class _Hides:
    """An output policy that hides one word, whoever reads."""

    async def get_redaction_rules(self, _context: Any) -> list[Any]:
        return [RedactionRule(pattern="secret", replacement="***")]


def test_the_policy_for_output_holds_for_an_outsider_as_well(tmp_path: Path) -> None:
    with shared_server(tmp_path) as client, worker_of(client, PUBLIC):
        hub: TermHub = client.app.state.uterm_hub  # type: ignore[attr-defined]
        hub._output_policy_gate = _Hides()  # type: ignore[assignment]
        assert client.portal is not None
        client.portal.call(hub.append_event, PUBLIC, "annotation", {"label": "a secret", "principal": "alice"})
        at = f"/api/sessions/{PUBLIC}/events"
        for who, said in ((NAMESAKE, {"label": "a ***"}), (ALICE, {"label": "a ***", "principal": "alice"})):
            assert _of(client.get(at, headers=who).json()) == [("annotation", said)]
