#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A name is somebody within a tenant: what is written down or asked about a person says of which."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest import mock

import pytest

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.bridge.fanout._controller import FanOutController
from provide.uterm.server.bridge.fanout._models import FanOutGroup
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.ext import (
    BehavioralThresholds,
    ConnectionHeuristics,
    PolicyContext,
    PolicyDecision,
    WebhookBehavioralAuditGate,
    WebhookFanOutPolicyGate,
    WebhookOutputPolicyGate,
    WebhookPolicyGate,
)
from provide.uterm.server.bridge.identity import Principal

from .tenant_helpers import (
    BOSS,
    OTHER_BOSS,
    ROOT,
    heard,
    is_type,
    person,
    session,
    shared_server,
    worker_of,
)

#: ``(principal, their tenant, session, its tenant)``
Entry = tuple[str, str | None, str, str | None]


@pytest.fixture
def log() -> Iterator[mock.MagicMock]:
    with mock.patch("provide.uterm.server.audit._audit_log") as log:
        yield log


def _written(log: mock.MagicMock, action: str) -> list[Entry]:
    extras = [call.kwargs["extra"] for call in log.info.call_args_list]
    return [
        (one["principal"], one["tenant_id"], one["session_id"], one["session_tenant_id"])
        for one in extras
        if one["action"] == action
    ]


def test_two_people_of_one_name_are_told_apart_in_the_audit(tmp_path: Path, log: mock.MagicMock) -> None:
    with shared_server(tmp_path) as client:
        for who, name in (
            (person("alice", "admin"), "one"),
            (person("alice", "admin", "globex"), "two"),
            (person("alice", "admin", None), "three"),
        ):
            assert client.post("/api/sessions", json=session(name), headers=who).status_code == 200
            assert client.delete(f"/api/sessions/{name}", headers=who).status_code == 200
        assert client.delete("/api/sessions/acmes", headers=ROOT).status_code == 200
    entries: list[Entry] = [
        ("alice", "acme", "one", "acme"),
        ("alice", "globex", "two", "globex"),
        ("alice", None, "three", None),
    ]
    assert _written(log, "session.create") == entries
    # Whoever runs the server is of no tenant, whatever the session is of.
    assert _written(log, "session.delete") == [*entries, ("root", None, "acmes", "acme")]


def test_a_bulk_delete_is_written_down_for_each_tenant(tmp_path: Path, log: mock.MagicMock) -> None:
    with shared_server(tmp_path) as client:
        answer = client.request("DELETE", "/api/sessions", json={"filter": {}}, headers=ROOT)
        assert (answer.status_code, answer.json()) == (200, {"deleted": 5})
    assert _written(log, "session.bulk_delete") == [
        ("root", None, "acmes,acmes-operators,acmes-public", "acme"),
        ("root", None, "nobodys,nobodys-operators", None),
    ]
    details = [call.kwargs["extra"]["detail"]["count"] for call in log.info.call_args_list if "bulk" in str(call)]
    assert details == [3, 2]


def test_a_key_that_is_revoked_is_named_with_its_tenant(tmp_path: Path, log: mock.MagicMock) -> None:
    auth = {
        "mode": "header",
        "header_mode_acknowledged": True,
        "worker_bearer_token": "test-bearer-token-32-chars-long-x",
        "api_keys_enabled": True,
    }
    with shared_server(tmp_path, auth=auth) as client:
        key_id = client.post("/api/keys", json={"name": "ci", "scopes": ["viewer"]}, headers=BOSS).json()["key_id"]
        assert client.delete(f"/api/keys/{key_id}", headers=ROOT).status_code == 200
    (call,) = [call for call in log.info.call_args_list if call.kwargs["extra"]["action"] == "api_key.revoke"]
    assert call.kwargs["extra"]["tenant_id"] is None
    assert call.kwargs["extra"]["detail"] == {"key_id": key_id, "tenant_id": "acme"}


class _Gate:
    """A policy that lets everything pass and remembers whom it was asked about."""

    def __init__(self) -> None:
        self.asked: list[PolicyContext] = []

    async def intercept_input(self, data: str, context: PolicyContext) -> PolicyDecision:
        self.asked.append(context)
        return PolicyDecision(action="allow")

    async def intercept_fanout(
        self, command: str, context: PolicyContext, group_id: str | None = None
    ) -> PolicyDecision:
        self.asked.append(context)
        return PolicyDecision(action="deny")


@pytest.mark.parametrize(("who", "tenant"), [(BOSS, "acme"), (ROOT, None)], ids=["of the tenant", "of none"])
def test_the_policy_is_told_whose_keystroke_it_is(tmp_path: Path, who: dict[str, str], tenant: str | None) -> None:
    gate = _Gate()
    with shared_server(tmp_path) as client:
        client.app.state.uterm_hub._policy_gate = gate  # type: ignore[attr-defined]
        with (
            worker_of(client, "acmes") as worker,
            client.websocket_connect("/ws/browser/acmes/term", headers=who) as browser,
        ):
            heard(browser, is_type("hijack_state"))
            browser.send_text(encode_control_frame({"type": "input", "data": "ls\r"}))
            heard(worker, lambda frame: frame == "ls\r")
    assert [(one.client_id, one.tenant_id, one.session_tenant_id) for one in gate.asked] == [
        (who["x-uterm-principal"], tenant, "acme")
    ]


async def test_the_policy_is_told_of_every_tenant_that_a_fan_out_reaches() -> None:
    gate = _Gate()
    hub = TermHub(session_tenant={"one": "acme", "two": "globex"}.get)
    group = FanOutGroup(
        group_id="g", name="all", worker_ids=["one", "two", "three"], created_by="acme/boss", created_at=0.0
    )
    boss = Principal(subject_id="boss", tenant_id="acme", roles=frozenset({"admin"}))
    assert (await FanOutController(hub, fanout_policy_gate=gate)._ask_policy(group, "ls\r", boss)).action == "deny"
    (context,) = gate.asked
    assert (context.client_id, context.tenant_id, context.session_tenant_id) == ("boss", "acme", None)
    assert context.metadata == {
        "is_fanout": True,
        "group_id": "g",
        "session_tenant_ids": {"one": "acme", "two": "globex", "three": None},
    }


@pytest.mark.parametrize(
    ("gate", "ask"),
    [
        (WebhookPolicyGate, lambda gate, context: gate.intercept_input("ls\r", context)),
        (WebhookFanOutPolicyGate, lambda gate, context: gate.intercept_fanout("ls\r", context, "g")),
        (WebhookOutputPolicyGate, lambda gate, context: gate.get_redaction_rules(context)),
        (
            WebhookBehavioralAuditGate,
            lambda gate, context: gate.audit_connection(
                ConnectionHeuristics(cps=1, jitter=1, timestamp=1), context, BehavioralThresholds()
            ),
        ),
    ],
    ids=["input", "fan-out", "output", "behavior"],
)
async def test_every_policy_webhook_is_told_both_tenants(gate: Any, ask: Any) -> None:
    webhook = gate("https://policy.example.test/")
    context = PolicyContext(worker_id="s", client_id="alice", tenant_id="globex", session_tenant_id="acme", role=None)
    with mock.patch.object(webhook, "_post", mock.AsyncMock(side_effect=OSError)) as post:
        await ask(webhook, context)
    await webhook.aclose()
    (payload,) = post.await_args.args
    assert (payload["client_id"], payload["tenant_id"], payload["session_tenant_id"]) == ("alice", "globex", "acme")


def test_nobody_elsewhere_is_named_by_an_audit_of_their_own_tenant(tmp_path: Path, log: mock.MagicMock) -> None:
    """A refused attempt from another tenant leaves no entry that looks like one of the session's people."""
    with shared_server(tmp_path) as client:
        assert client.delete("/api/sessions/acmes", headers=OTHER_BOSS).status_code == 404
    assert _written(log, "session.delete") == []
