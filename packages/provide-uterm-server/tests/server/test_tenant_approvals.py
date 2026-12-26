#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Nobody decides their own command, and their namesake is not them."""

from __future__ import annotations

from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.bridge.hub import PolicyDecision
from tests.server.tenant_helpers import heard, is_type, person, shared_server, worker_of

IN_TENANT = person("boss", "admin")
IN_NONE = person("boss", "admin", None)
AT = "acmes"


class _HoldsAll:
    """A policy for which every command waits."""

    async def intercept_input(self, data: str, context: Any) -> PolicyDecision:
        return PolicyDecision(action="hold", timeout_s=60)

    async def intercept_fanout(self, data: str, context: Any, group_id: str) -> PolicyDecision:
        return PolicyDecision(action="hold", timeout_s=60)


@pytest.fixture
def client(tmp_path: Path) -> Iterator[TestClient]:
    with shared_server(tmp_path) as client:
        hub = client.app.state.uterm_hub
        hub._policy_gate = hub.fan_out_controller._fanout_policy_gate = _HoldsAll()
        yield client


@contextmanager
def _in_browser(client: TestClient, who: dict[str, str]) -> Iterator[None]:
    with client.websocket_connect(f"/ws/browser/{AT}/term", headers=who) as browser:
        browser.send_text(encode_control_frame({"type": "input", "data": "reboot\r"}))
        heard(browser, is_type("approval_pending"))
        yield


@contextmanager
def _by_lease(client: TestClient, who: dict[str, str]) -> Iterator[None]:
    lease = client.post(f"/worker/{AT}/hijack/acquire", json={"owner": "boss"}, headers=who).json()
    answer = client.post(f"/worker/{AT}/hijack/{lease['hijack_id']}/send", json={"keys": "reboot\r"}, headers=who)
    assert answer.status_code == 202, answer.text
    yield


@contextmanager
def _to_a_group(client: TestClient, who: dict[str, str]) -> Iterator[None]:
    group = client.post("/api/fanout/groups", json={"name": "g", "worker_ids": [AT]}, headers=who).json()
    answer = client.post(f"/api/fanout/groups/{group['group_id']}/send", json={"data": "reboot\r"}, headers=who)
    assert answer.json()["approval_required"] is True, answer.text
    yield


@pytest.mark.parametrize("decision", ["approve", "reject"])
@pytest.mark.parametrize("submit", [_in_browser, _by_lease, _to_a_group])
@pytest.mark.parametrize(
    ("submitter", "namesake"),
    [(IN_TENANT, IN_NONE), (IN_NONE, IN_TENANT)],
    ids=["of a tenant", "of none"],
)
def test_the_namesake_of_who_typed_it_decides_and_who_typed_it_does_not(
    client: TestClient, submitter: dict[str, str], namesake: dict[str, str], submit: Any, decision: str
) -> None:
    # Only a session that takes leases gives one out, and there a browser needs it to type.
    mode = "hijack" if submit is _by_lease else "open"
    with worker_of(client, AT, mode), submit(client, submitter):
        [waiting] = client.get("/api/approvals", headers=namesake).json()
        assert (waiting["submitter_tenant_id"], waiting["submitter_id"]) == (submitter.get("x-uterm-tenant"), "boss")
        at = f"/api/approvals/{waiting['id']}/{decision}"
        own = client.post(at, headers=submitter)
        assert (own.status_code, own.json()) == (403, {"detail": f"Cannot {decision} your own command"})
        assert client.post(at, headers=namesake).status_code == 200
        assert client.get("/api/approvals", headers=namesake).json() == []
