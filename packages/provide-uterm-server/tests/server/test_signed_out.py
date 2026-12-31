#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The end of a sign-in with a JWT ends what it opened, and a new one brings it back."""

from __future__ import annotations

import json
import threading
import time
from collections.abc import Iterator
from contextlib import ExitStack
from pathlib import Path
from typing import Any

import pytest
from starlette.testclient import TestClient
from starlette.websockets import WebSocketDisconnect

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.auth import LocalIdentityProvider
from provide.uterm.server.models import AuthConfig
from provide.uterm.tunnel.token_hash import hash_token

from .tenant_helpers import WORKER_TOKEN, heard, is_type, session, shared_server, worker_of
from .viewer_revocation_helpers import JWT_KEY, bearer, mint_token

SKEW_S = 1
OVER = (4401, "your sign-in has ended")


def _auth(**more: Any) -> dict[str, Any]:
    return {
        "mode": "jwt",
        "jwt_public_key_pem": JWT_KEY,
        "jwt_algorithms": ["HS256"],
        "worker_bearer_token": WORKER_TOKEN,
        "clock_skew_seconds": SKEW_S,
    } | more


@pytest.fixture
def client(tmp_path: Path) -> Iterator[TestClient]:
    sessions = [
        session("s1", "operator", owner="alice", input_mode="hijack"),
        session("open", "public", owner="alice"),
    ]
    with shared_server(tmp_path, sessions=sessions, auth=_auth()) as client:
        client.app.state.uterm_tunnel_tokens["s1"] = {
            "tunnel_type": "terminal",
            "share_token_hash": hash_token("watch-it"),
            "control_token_hash": hash_token("drive-it"),
        }
        yield client


@pytest.fixture
def browsers(client: TestClient) -> Iterator[Any]:
    """Opens a terminal, and says once it is open."""
    with ExitStack() as stack:

        def browse(who: dict[str, str], session_id: str = "s1") -> Any:
            ws = stack.enter_context(client.websocket_connect(f"/ws/browser/{session_id}/term", headers=who))
            ws.hello = heard(ws, is_type("hello"))[-1]
            return ws

        yield browse


def signed_in(name: str = "alice", role: str = "operator", *, for_s: int = 600, **claims: Any) -> dict[str, str]:
    """A sign-in that the server takes for *for_s* seconds more, and at most a second less."""
    return bearer(mint_token(name, [role], iat=int(time.time()) - 60, exp_in=60 + for_s - SKEW_S, **claims))


def end_of(ws: Any) -> tuple[int, str]:
    with pytest.raises(WebSocketDisconnect) as closed:
        for _ in range(100):
            ws.receive_text()
    return closed.value.code, closed.value.reason


def is_open(ws: Any) -> bool:
    ws.send_text(encode_control_frame({"type": "ping"}))
    return bool(heard(ws, is_type("pong")))


# --- until when -------------------------------------------------------------------


@pytest.mark.parametrize(("skew", "allowed"), [(0, 0), (15, 15), (-5, 0)])
def test_a_sign_in_is_good_for_as_long_as_the_door_takes_it(skew: int, allowed: int) -> None:
    now = int(time.time())
    provider = LocalIdentityProvider(
        AuthConfig(mode="jwt", jwt_public_key_pem=JWT_KEY, jwt_algorithms=["HS256"], clock_skew_seconds=skew)
    )
    who = provider._principal_from_jwt_token(mint_token("alice", ["viewer"], iat=now, exp_in=100))
    assert who.signed_in_until == now + 100 + allowed


@pytest.mark.parametrize("ends", [10**400, 1e300, 4e9])
def test_a_sign_in_that_never_ends_ends_nothing(client: TestClient, browsers: Any, ends: float) -> None:
    alice = browsers(bearer(mint_token("alice", ["operator"], exp=ends)))
    assert is_open(alice)


# --- what ends ----------------------------------------------------------------------


def test_a_terminal_ends_with_the_sign_in_that_opened_it(client: TestClient, browsers: Any) -> None:
    # Open the long-lived connection first. Leave time for both short-lived
    # handshakes even when whole-second rounding costs nearly a second.
    bob = browsers(signed_in("bob"))
    short = signed_in(for_s=5)
    alice, passer_by = browsers(short), browsers(short, "open")
    assert is_open(alice)
    assert end_of(alice) == end_of(passer_by) == OVER
    # Exactly when it opens nothing more: a browser that comes back at once is not let in and thrown out again.
    with pytest.raises(WebSocketDisconnect):
        client.websocket_connect("/ws/browser/s1/term", headers=short).__enter__()
    assert is_open(bob)


def test_a_link_that_is_still_good_opens_it_anew(client: TestClient, browsers: Any) -> None:
    linked = {"cookie": "uterm_tunnel_s1=drive-it"}
    alice = browsers(signed_in(for_s=2) | linked)
    assert end_of(alice) == OVER
    assert browsers(linked).hello["role"] == "admin"


def test_a_guests_token_ends_like_any_other(client: TestClient, browsers: Any) -> None:
    guest = browsers(signed_in("share:open:guest", "viewer", for_s=2), "open")
    assert end_of(guest) == OVER


def test_a_lease_is_kept_for_whoever_signs_in_anew(client: TestClient, browsers: Any) -> None:
    with worker_of(client, "s1", "hijack") as worker:
        heard(worker, is_type("snapshot_req"))
        admin = browsers(signed_in("root", "admin", for_s=2))
        admin.send_text(encode_control_frame({"type": "hijack_request"}))
        assert heard(worker, is_type("control"))[-1]["action"] == "pause"
        assert end_of(admin) == OVER
        # Like any that is lost: the worker goes on, and whoever has the token gets the lease back.
        assert heard(worker, is_type("control"))[-1]["action"] == "resume"
        again = browsers(signed_in("root", "admin"))
        again.send_text(encode_control_frame({"type": "resume", "token": admin.hello["resume_token"]}))
        heard(again, lambda frame: isinstance(frame, dict) and frame.get("resumed") is True)
        assert heard(worker, is_type("control"))[-1]["action"] == "pause"


def test_a_lease_that_was_taken_over_http_ends(client: TestClient) -> None:
    with worker_of(client, "s1", "hijack") as worker:
        taken = client.post(
            "/worker/s1/hijack/acquire", json={"lease_s": 600}, headers=signed_in("root", "admin", for_s=2)
        )
        assert taken.status_code == 200, taken.text
        assert heard(worker, is_type("control"))[-1]["action"] == "pause"
        assert heard(worker, is_type("control"))[-1]["action"] == "resume"
        assert client.post("/worker/s1/hijack/acquire", json={}, headers=signed_in("boss", "admin")).status_code == 200


def _use(client: TestClient, lease: str, how: str, who: dict[str, str]) -> int:
    body = {"heartbeat": {"lease_s": 600}, "send": {"keys": "x"}, "step": {}}[how]
    return client.post(f"/worker/s1/hijack/{lease}/{how}", json=body, headers=who).status_code


def _lease(client: TestClient, who: dict[str, str]) -> str:
    taken = client.post("/worker/s1/hijack/acquire", json={"lease_s": 600}, headers=who)
    assert taken.status_code == 200, taken.text
    return str(taken.json()["hijack_id"])


@pytest.mark.parametrize("how", ["heartbeat", "send", "step"])
def test_a_newer_sign_in_that_uses_a_lease_carries_it_over(client: TestClient, how: str) -> None:
    with worker_of(client, "s1", "hijack") as worker:
        began = time.monotonic()
        lease = _lease(client, signed_in("root", "admin", for_s=2))
        newer = signed_in("root", "admin", for_s=5)
        assert _use(client, lease, how, newer) == 200
        # An older one that is still used does not shorten it again.
        assert _use(client, lease, how, signed_in("root", "admin", for_s=3)) == 200
        while time.monotonic() - began < 3.2:
            assert _use(client, lease, how, newer) == 200
            time.sleep(0.2)
        heard(worker, lambda frame: isinstance(frame, dict) and frame.get("action") == "resume")
        assert 3.5 < time.monotonic() - began < 12
        assert _use(client, lease, how, signed_in("root", "admin")) == 404


@pytest.mark.parametrize(
    ("how", "newer"),
    [
        ("heartbeat", {"name": "boss", "role": "admin"}),
        ("send", {"name": "boss", "role": "admin"}),
        ("heartbeat", {"name": "root", "role": "admin", "tenant_id": "acme"}),
        ("heartbeat", {"name": "root", "role": "viewer"}),
        ("step", {"name": "boss", "role": "admin"}),
    ],
    ids=["another person", "another person sends", "of another tenant", "who may no more", "another person steps"],
)
def test_nobody_else_carries_it_over(client: TestClient, how: str, newer: dict[str, Any]) -> None:
    with worker_of(client, "s1", "hijack") as worker:
        lease = _lease(client, signed_in("root", "admin", for_s=2))
        _use(client, lease, how, signed_in(**newer))
        began = time.monotonic()
        heard(worker, lambda frame: isinstance(frame, dict) and frame.get("action") == "resume")
        assert time.monotonic() - began < 10
        assert _use(client, lease, "heartbeat", signed_in("root", "admin")) == 404


def test_what_waits_or_streams_is_told(client: TestClient) -> None:
    short, answers = signed_in(for_s=2), {}

    def ask(path: str) -> None:
        answers[path] = client.get(f"/api/sessions/s1/{path}", headers=short)

    asked = [threading.Thread(target=ask, args=(path,)) for path in ("events/stream", "events/watch?timeout_ms=30000")]
    for thread in asked:
        thread.start()
    for thread in asked:
        thread.join(20)
    stream, waited = answers["events/stream"], answers["events/watch?timeout_ms=30000"]
    last = stream.text.strip().split("\n\n")[-1]
    assert json.loads(last.removeprefix("data: ")) == {"type": "sign_in_ended", "reason": OVER[1]}
    # What the next request would be answered.
    assert (waited.status_code, waited.json()) == (401, {"detail": "authentication required"})
    assert client.get("/api/sessions/s1", headers=short).status_code == 401
