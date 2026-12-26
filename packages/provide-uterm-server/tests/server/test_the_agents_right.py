#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The agent of a tunnel comes with a token that is good, and is there until that is taken back."""

from __future__ import annotations

import time
from collections.abc import Iterator
from contextlib import ExitStack
from pathlib import Path
from typing import Any

import pytest
from starlette.testclient import TestClient, WebSocketDenialResponse
from starlette.websockets import WebSocketDisconnect

from provide.uterm.server.app.factory_sweeps import sweep_tunnel_tokens
from provide.uterm.tunnel.protocol import CHANNEL_DATA, encode_control, encode_frame
from provide.uterm.tunnel.token_hash import hash_token

from .tenant_helpers import ALICE, WORKER_TOKEN, heard, is_type, session, shared_server

OVER = (4410, "the token of this tunnel is no longer valid")


@pytest.fixture
def client(tmp_path: Path) -> Iterator[TestClient]:
    sessions = [session("t1", owner="alice", tenant_id="acme")]
    with shared_server(tmp_path, sessions=sessions) as client:
        client.app.state.uterm_tunnel_tokens["t1"] = {
            "tunnel_type": "terminal",
            "worker_token_hash": hash_token("run-it"),
            "share_token_hash": hash_token("watch-it"),
            "control_token_hash": hash_token("drive-it"),
        }
        yield client


@pytest.fixture
def agents(client: TestClient) -> Iterator[Any]:
    """Opens a tunnel, and says once it is open."""
    with ExitStack() as stack:

        def run(token: str, session_id: str = "t1", **who: str) -> Any:
            headers = {"authorization": f"Bearer {token}"} | who
            ws = stack.enter_context(client.websocket_connect(f"/tunnel/{session_id}", headers=headers))
            _is_heard(client, ws, session_id)
            return ws

        yield run


def _is_heard(client: TestClient, agent: Any, session_id: str = "t1") -> None:
    """What the agent says reaches the hub, so that it is open."""
    agent.send_bytes(encode_control({"type": "open", "input_mode": "open", "tunnel_type": "terminal"}))
    agent.send_bytes(encode_frame(CHANNEL_DATA, b"there"))
    until = time.monotonic() + 10
    while not client.portal.call(client.app.state.uterm_hub.registry.get, session_id) or not (
        client.app.state.uterm_hub.registry.get(session_id).worker_ws
    ):
        assert time.monotonic() < until
        time.sleep(0.01)


def _end_of(agent: Any) -> tuple[int, str]:
    with pytest.raises(WebSocketDisconnect) as closed:
        while True:
            agent.receive_bytes()
    return closed.value.code, closed.value.reason


def _is_open(client: TestClient, agent: Any) -> bool:
    """It gets what somebody types."""
    with client.websocket_connect("/ws/browser/t1/term", headers={"cookie": "uterm_tunnel_t1=drive-it"}) as browser:
        assert heard(browser, is_type("hello"))[-1]["worker_online"] is True
    return True


@pytest.mark.parametrize("how", ["revoked", "rotated"])
def test_an_agent_ends_at_once_when_its_token_is_taken_back(client: TestClient, agents: Any, how: str) -> None:
    agent = agents("run-it")
    with client.websocket_connect("/ws/browser/t1/term", headers=ALICE) as alice:
        assert heard(alice, is_type("hello"))[-1]["worker_online"] is True
        if how == "revoked":
            assert client.delete("/api/tunnels/t1/tokens", headers=ALICE).status_code == 200
        else:
            assert client.post("/api/tunnels/t1/tokens/rotate", headers=ALICE).status_code == 200
        assert _end_of(agent) == OVER
        # Whoever watches is told that nothing more comes, as at any loss.
        heard(alice, is_type("worker_disconnected"))
    with pytest.raises(WebSocketDisconnect):
        client.websocket_connect("/tunnel/t1", headers={"authorization": "Bearer run-it"}).__enter__()


def test_the_agent_with_the_new_token_stays(client: TestClient, agents: Any) -> None:
    old = agents("run-it")
    token = client.post("/api/tunnels/t1/tokens/rotate", headers=ALICE).json()["worker_token"]
    assert _end_of(old) == OVER
    new = agents(token)
    client.portal.call(client.app.state.uterm_visits.session_changed, "t1")
    client.app.state.uterm_tunnel_tokens["t1"]["control_token_hash"] = hash_token("drive-it")
    assert _is_open(client, new)


@pytest.mark.parametrize("swept", [False, True], ids=["just ended", "long ended"])
@pytest.mark.parametrize("how", ["revoked", "rotated"])
def test_an_agent_outlives_the_end_of_its_token_and_not_its_withdrawal(
    client: TestClient, agents: Any, how: str, swept: bool
) -> None:
    """A program that is being shared does not die after an hour; whoever wants it to can still say so."""
    tokens = client.app.state.uterm_tunnel_tokens
    agent = agents("run-it")
    tokens["t1"]["expires_at"] = time.time() - 1
    client.portal.call(client.app.state.uterm_visits.session_changed, "t1")
    if swept:
        client.portal.call(_sweep, client.app)
    with pytest.raises(WebSocketDisconnect):
        client.websocket_connect("/tunnel/t1", headers={"authorization": "Bearer run-it"}).__enter__()
    with pytest.raises(WebSocketDisconnect):
        client.websocket_connect("/ws/browser/t1/term", headers={"cookie": "uterm_tunnel_t1=drive-it"}).__enter__()
    with client.websocket_connect("/ws/browser/t1/term", headers=ALICE) as alice:
        assert heard(alice, is_type("hello"))[-1]["worker_online"] is True
    if how == "revoked":
        assert client.delete("/api/tunnels/t1/tokens", headers=ALICE).status_code == 200
    else:
        assert client.post("/api/tunnels/t1/tokens/rotate", headers=ALICE).status_code == 200
    assert _end_of(agent) == OVER


def test_the_tokens_are_forgotten_once_the_agent_has_gone(client: TestClient) -> None:
    tokens = client.app.state.uterm_tunnel_tokens
    with client.websocket_connect("/tunnel/t1", headers={"authorization": "Bearer run-it"}) as agent:
        _is_heard(client, agent)
        tokens["t1"]["expires_at"] = time.time() - 1
        client.portal.call(_sweep, client.app)
        assert "t1" in tokens
    until = time.monotonic() + 10
    while list(client.app.state.uterm_visits):
        assert time.monotonic() < until
        time.sleep(0.01)
    client.portal.call(_sweep, client.app)
    assert "t1" not in tokens


async def _sweep(app: Any) -> None:
    sweep_tunnel_tokens(app.state.uterm_tunnel_tokens, app.state.uterm_visits, now=time.time())


@pytest.mark.parametrize("who", [{}, ALICE], ids=["nobody", "somebody a proxy vouches for"])
@pytest.mark.parametrize("kept", [{"expires_at": 1.0}, {"issued_ip": "192.0.2.7"}])
def test_a_token_that_opens_nothing_more_lets_no_agent_in(
    client: TestClient, who: dict[str, str], kept: dict[str, Any]
) -> None:
    """It is on the proxy's word that somebody has a name, not that they run this tunnel."""
    client.app.state.uterm_config.tunnel.ip_binding = "issued_ip" in kept
    client.app.state.uterm_tunnel_tokens["t1"] |= kept
    headers = {"authorization": "Bearer run-it"} | who
    with pytest.raises(WebSocketDisconnect) as refused, client.websocket_connect("/tunnel/t1", headers=headers) as ws:
        ws.receive_bytes()
    if who:
        assert (refused.value.code, refused.value.reason) == (1008, "authentication required")
    else:
        assert isinstance(refused.value, WebSocketDenialResponse)
        assert refused.value.status_code == 401
    assert client.app.state.uterm_hub.registry.get("t1") is None


def test_an_agent_that_runs_every_session_is_not_ended_by_the_token_of_one(client: TestClient, agents: Any) -> None:
    agent = agents(WORKER_TOKEN)
    client.app.state.uterm_tunnel_tokens["t1"]["expires_at"] = time.time() - 1
    client.portal.call(client.app.state.uterm_visits.session_changed, "t1")
    assert client.delete("/api/tunnels/t1/tokens", headers=ALICE).status_code == 200
    # Nor by a session that is made only after it has come.
    client.portal.call(client.app.state.uterm_visits.session_created, "t1")
    client.app.state.uterm_tunnel_tokens["t1"] = {"control_token_hash": hash_token("drive-it")}
    assert _is_open(client, agent)


def test_an_agent_ends_with_its_session(client: TestClient, agents: Any) -> None:
    agent = agents("run-it")
    boss = {"x-uterm-principal": "root", "x-uterm-role": "admin"}
    assert client.delete("/api/sessions/t1", headers=boss).is_success
    assert _end_of(agent) == OVER
