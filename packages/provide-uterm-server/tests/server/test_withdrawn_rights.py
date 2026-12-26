#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A right that is taken away reaches whatever was opened with it."""

from __future__ import annotations

import json
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

import pytest
from starlette.testclient import TestClient
from starlette.websockets import WebSocketDisconnect

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server import withdrawal
from provide.uterm.tunnel.token_hash import hash_token

from .tenant_helpers import ALICE, BOSS, NAMESAKE, ROOT, heard, is_type, person, session, shared_server, worker_of

BOB = person("bob")
CAROL = person("carol", "viewer")
LINK = (4410, "viewer access revoked")
CHANGED = (4403, "your access to this session has changed")
UNANSWERED = (4403, "your access to this session cannot be checked")


@pytest.fixture
def client(tmp_path: Path) -> Iterator[TestClient]:
    sessions = [
        session("s1", "operator", owner="alice", tenant_id="acme"),
        session("s2", "operator", owner="alice", tenant_id="acme"),
        session("carols", "public", owner="carol", tenant_id="acme"),
        session("open", "public", owner="alice", tenant_id="acme"),
    ]
    auth = {
        "mode": "header",
        "header_mode_acknowledged": True,
        "worker_bearer_token": "test-bearer-token-32-chars-long-x",
        "api_keys_enabled": True,
        "allow_adhoc_browser_observers": True,
    }
    with shared_server(tmp_path, sessions=sessions, auth=auth) as client:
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

        def browse(session_id: str, who: dict[str, str]) -> Any:
            ws = stack.enter_context(client.websocket_connect(f"/ws/browser/{session_id}/term", headers=who))
            ws.role = heard(ws, is_type("hello"))[-1]["role"]
            return ws

        yield browse


def _linked(token: str, who: dict[str, str] = NAMESAKE) -> dict[str, str]:
    return who | {"cookie": f"uterm_tunnel_s1={token}"}


def _api_key(client: TestClient, role: str = "operator", **more: Any) -> tuple[str, dict[str, str]]:
    made = client.post("/api/keys", json={"name": "k", "scopes": [role], **more}, headers=BOSS)
    assert made.status_code == 200, made.text
    return made.json()["key_id"], {"x-api-key": made.json()["key"]}


def end_of(ws: Any) -> tuple[int, str]:
    with pytest.raises(WebSocketDisconnect) as closed:
        for _ in range(100):
            ws.receive_text()
    return closed.value.code, closed.value.reason


def is_open(ws: Any) -> bool:
    ws.send_text(encode_control_frame({"type": "ping"}))
    return bool(heard(ws, is_type("pong")))


# --- links ------------------------------------------------------------------------


@pytest.mark.parametrize("how", ["revoke", "rotate"])
def test_a_link_that_is_taken_back_closes_what_it_opened(client: TestClient, browsers: Any, how: str) -> None:
    watching, driving = browsers("s1", _linked("watch-it")), browsers("s1", _linked("drive-it"))
    alice, bob = browsers("s1", ALICE), browsers("s1", _linked("watch-it", BOB))
    assert (watching.role, driving.role, bob.role) == ("viewer", "admin", "operator")

    if how == "revoke":
        answer = client.delete("/api/tunnels/s1/tokens", headers=ALICE)
    else:
        answer = client.post("/api/tunnels/s1/tokens/rotate", headers=ALICE)

    assert answer.status_code == 200
    assert (end_of(watching), end_of(driving)) == (LINK, LINK)
    # Whoever may be here without it stays as they are.
    assert is_open(alice)
    assert is_open(bob)


def test_whoever_gets_less_without_the_link_is_closed_and_comes_back_with_that(
    client: TestClient, browsers: Any
) -> None:
    bob = browsers("s1", _linked("drive-it", BOB))
    assert bob.role == "admin"
    assert client.delete("/api/tunnels/s1/tokens", headers=ALICE).status_code == 200
    # Not the code of a link, after which no browser comes back.
    assert end_of(bob) == CHANGED
    assert browsers("s1", _linked("drive-it", BOB)).role == "operator"


def test_a_link_closes_what_it_opened_when_it_expires(client: TestClient, browsers: Any) -> None:
    client.app.state.uterm_tunnel_tokens["s1"]["expires_at"] = time.time() + 1.5
    watching, bob = browsers("s1", _linked("watch-it")), browsers("s1", _linked("watch-it", BOB))
    assert is_open(watching)
    began = time.monotonic()
    assert end_of(watching) == LINK
    assert time.monotonic() - began < 10
    assert is_open(bob)


# --- the session ------------------------------------------------------------------


def test_a_session_made_private_closes_whoever_may_no_longer_see_it(client: TestClient, browsers: Any) -> None:
    alice, boss, bob = browsers("s1", ALICE), browsers("s1", BOSS), browsers("s1", BOB)
    linked, elsewhere = browsers("s1", _linked("watch-it")), browsers("s2", BOB)

    assert client.patch("/api/sessions/s1", json={"visibility": "private"}, headers=ALICE).status_code == 200

    assert end_of(bob) == CHANGED
    assert all(is_open(ws) for ws in (alice, boss, linked, elsewhere))


def test_a_public_session_made_private_is_closed_to_who_only_watched(client: TestClient, browsers: Any) -> None:
    stranger = browsers("open", NAMESAKE)
    assert client.patch("/api/sessions/open", json={"visibility": "operator"}, headers=ALICE).status_code == 200
    assert end_of(stranger) == CHANGED


def test_the_owner_before_comes_back_with_what_is_left(client: TestClient, browsers: Any) -> None:
    carol, bob = browsers("carols", CAROL), browsers("carols", person("bob", "viewer"))
    assert (carol.role, bob.role) == ("operator", "viewer")
    assert client.patch("/api/sessions/carols", json={"owner": "bob"}, headers=ROOT).status_code == 200
    assert end_of(carol) == CHANGED
    assert browsers("carols", CAROL).role == "viewer"
    # Bob has more now, and gets it when he connects again.
    assert is_open(bob)


def test_a_change_that_takes_nothing_closes_nobody(client: TestClient, browsers: Any) -> None:
    open_ones = [browsers("s1", ALICE), browsers("s1", BOB)]
    assert client.patch("/api/sessions/s1", json={"display_name": "x"}, headers=ALICE).status_code == 200
    assert client.patch("/api/sessions/s1", json={"visibility": "public"}, headers=ALICE).status_code == 200
    assert all(is_open(ws) for ws in open_ones)


def test_whoever_was_in_the_session_and_now_only_watches_it_is_closed(client: TestClient, browsers: Any) -> None:
    """Their link let them hear of the people in it, as nobody does who only watches."""
    linked = browsers("s1", _linked("watch-it"))
    assert client.patch("/api/sessions/s1", json={"visibility": "public"}, headers=ALICE).status_code == 200
    assert is_open(linked)
    assert client.delete("/api/tunnels/s1/tokens", headers=ALICE).status_code == 200
    assert end_of(linked) == CHANGED
    assert browsers("s1", _linked("watch-it")).role == "viewer"


def test_the_next_session_of_that_id_is_another_one(client: TestClient, browsers: Any) -> None:
    alice, bob = browsers("s2", ALICE), browsers("s1", BOB)
    assert client.delete("/api/sessions/s2", headers=BOSS).status_code == 200
    # There is nothing more to see, and nothing to come back to.
    assert is_open(alice)
    made = {"session_id": "s2", "connector_type": "shell", "visibility": "private"}
    assert client.post("/api/sessions", json=made, headers=person("eve", "admin", "globex")).status_code == 200
    assert end_of(alice) == CHANGED
    assert is_open(bob)


def test_a_session_takes_its_links_with_it(client: TestClient, browsers: Any) -> None:
    alice, linked = browsers("s1", ALICE), browsers("s1", _linked("watch-it"))
    assert client.delete("/api/sessions/s1", headers=BOSS).status_code == 200
    assert end_of(linked) == LINK
    assert is_open(alice)


def test_a_worker_that_no_session_describes_is_judged_by_its_own_rule(client: TestClient, browsers: Any) -> None:
    with worker_of(client, "adhoc"):
        root, operator = browsers("adhoc", ROOT), browsers("adhoc", person("bob", tenant=None))
        watching = browsers("adhoc", BOB)
        assert (root.role, operator.role, watching.role) == ("admin", "operator", "viewer")
        client.app.state.uterm_visits.session_changed("adhoc")
        assert all(is_open(ws) for ws in (root, operator, watching))
        client.app.state.uterm_config.auth.allow_adhoc_browser_observers = False
        client.portal.call(client.app.state.uterm_visits.session_changed, "adhoc")
        assert (end_of(operator), end_of(watching)) == (CHANGED, CHANGED)
        assert is_open(root)


# --- API keys -------------------------------------------------------------------


def test_an_api_key_that_is_revoked_closes_what_it_opened(client: TestClient, browsers: Any) -> None:
    key_id, key = _api_key(client)
    _other_id, other = _api_key(client)
    program, linked, others = browsers("s1", key), browsers("s1", _linked("watch-it", key)), browsers("s1", other)
    assert client.delete(f"/api/keys/{key_id}", headers=BOSS).status_code == 200
    assert (end_of(program), end_of(linked)) == (CHANGED, CHANGED)
    assert is_open(others)
    # The link is as good as it was, for as much as it gives.
    assert browsers("s1", _linked("watch-it", key)).role == "viewer"


def test_an_api_key_closes_what_it_opened_when_it_expires(client: TestClient, browsers: Any) -> None:
    key_id, key = _api_key(client)
    client.app.state.uterm_api_key_store.find(key_id).expires_at = time.time() + 1.5
    program, linked = browsers("s1", key), browsers("s1", _linked("drive-it", key))
    assert is_open(program)
    assert end_of(program) == CHANGED
    # Driven by the link, which is good.
    assert is_open(linked)


# --- what is no terminal --------------------------------------------------------


@contextmanager
def _waiting(client: TestClient, ask: Callable[[], Any]) -> Iterator[list[Any]]:
    """Asks for something that takes its time; the answer, once this is left."""
    answers: list[Any] = []
    thread = threading.Thread(target=lambda: answers.append(ask()))
    thread.start()
    deadline = time.monotonic() + 10
    while not any("uterm_principal" in visit.state for visit in client.app.state.uterm_visits):
        assert time.monotonic() < deadline
        time.sleep(0.01)
    # Let in, and waiting.
    time.sleep(0.2)
    yield answers
    thread.join(20)
    assert answers


@pytest.mark.parametrize(
    ("change", "event"),
    [
        ({"visibility": "private"}, {"type": "access_changed", "reason": CHANGED[1]}),
        (None, {"type": "viewer_access_revoked", "reason": LINK[1]}),
    ],
)
def test_an_event_stream_says_why_it_ends(client: TestClient, change: Any, event: Any) -> None:
    who = BOB if change else _linked("watch-it")
    with _waiting(client, lambda: client.get("/api/sessions/s1/events/stream", headers=who)) as answers:
        if change:
            assert client.patch("/api/sessions/s1", json=change, headers=ALICE).status_code == 200
        else:
            assert client.delete("/api/tunnels/s1/tokens", headers=ALICE).status_code == 200
    [answer] = answers
    assert answer.status_code == 200
    assert json.loads(answer.text.strip().split("\n\n")[-1].removeprefix("data: ")) == event
    # Nobody listens for it any more.
    assert not client.app.state.uterm_hub.event_bus._subs.get("s1")


@pytest.mark.parametrize("path", ["events/watch?timeout_ms=20000", "snapshot?wait_ms=10000"])
def test_whoever_waits_for_an_answer_is_refused_at_once(client: TestClient, path: str) -> None:
    began = time.monotonic()
    with worker_of(client, "s1"):
        refused = []
        for who in (BOB, _linked("watch-it")):
            with _waiting(client, lambda who=who: client.get(f"/api/sessions/s1/{path}", headers=who)) as answers:  # type: ignore[misc]
                if who is BOB:
                    assert client.patch("/api/sessions/s1", json={"visibility": "private"}, headers=ALICE).is_success
                else:
                    assert client.delete("/api/tunnels/s1/tokens", headers=ALICE).is_success
            refused.append((answers[0].status_code, answers[0].json()["detail"]))
    # As the next request will be: the one still knows of the session, the other never did but by the link.
    assert refused == [(403, "insufficient privileges"), (404, "unknown session: s1")]
    assert time.monotonic() - began < 8


@pytest.mark.parametrize("path", ["events/watch?timeout_ms=20000", "snapshot?wait_ms=10000"])
@pytest.mark.parametrize("who", ["a link", "an API key"])
def test_whoever_waits_is_refused_when_what_they_came_with_expires(client: TestClient, path: str, who: str) -> None:
    key_id, key = _api_key(client)
    ends, began = time.time() + 1.5, time.monotonic()
    client.app.state.uterm_tunnel_tokens["s1"]["expires_at"] = ends
    client.app.state.uterm_api_key_store.find(key_id).expires_at = ends
    with worker_of(client, "s1"):
        refused = client.get(
            f"/api/sessions/s1/{path}", headers=_linked("watch-it", {}) if who == "a link" else key, timeout=30
        )
    assert (refused.status_code, refused.json()) == (401, {"detail": "authentication required"})
    assert 1 < time.monotonic() - began < 8


def test_whoever_waits_is_judged_by_the_clock_as_well(client: TestClient, monkeypatch: pytest.MonkeyPatch) -> None:
    """What changes elsewhere, as in a policy engine, says nothing when it does."""
    monkeypatch.setattr(withdrawal, "RECHECK_EVERY_S", 1.0)
    began = time.monotonic()
    with _waiting(client, lambda: client.get("/api/sessions/s1/events/watch?timeout_ms=20000", headers=BOB)) as answers:
        client.app.state.uterm_registry._sessions["s1"].visibility = "private"
    assert answers[0].status_code == 403
    assert time.monotonic() - began < 8


def test_a_lease_ends_with_the_right_to_it(client: TestClient) -> None:
    acquire = "/worker/s1/hijack/acquire"
    with worker_of(client, "s1", "hijack") as worker:
        lease = client.post(acquire, json={"owner": "me"}, headers=_linked("drive-it"))
        assert lease.status_code == 200
        assert heard(worker, is_type("control"))[-1]["action"] == "pause"
        assert client.delete("/api/tunnels/s1/tokens", headers=ALICE).status_code == 200
        assert heard(worker, is_type("control"))[-1]["action"] == "resume"
        kept = client.post(acquire, json={"owner": "me"}, headers=BOSS)
        assert kept.status_code == 200
        client.portal.call(client.app.state.uterm_visits.session_changed, "s1")
        beat = f"/worker/s1/hijack/{kept.json()['hijack_id']}/heartbeat"
        assert client.post(beat, json={}, headers=BOSS).status_code == 200


def test_the_hijack_of_a_browser_ends_with_its_socket(client: TestClient, browsers: Any) -> None:
    with worker_of(client, "s1", "hijack") as worker:
        driving = browsers("s1", _linked("drive-it"))
        driving.send_text(encode_control_frame({"type": "hijack_request"}))
        assert heard(worker, lambda frame: is_type("control")(frame) and frame["action"] == "pause")
        assert client.delete("/api/tunnels/s1/tokens", headers=ALICE).status_code == 200
        assert end_of(driving) == LINK
        assert heard(worker, lambda frame: is_type("control")(frame) and frame["action"] == "resume")


# --- an engine that is asked --------------------------------------------------------


class Engine:
    """Says yes to everything until told otherwise."""

    def __init__(self) -> None:
        self.says: Any = {"allow": True, "capabilities": [], "role": "admin"}
        self.asked = 0

    async def __call__(self, _provider: Any, _body: bytes) -> Any:
        from provide.uterm.server import _http

        self.asked += 1
        if isinstance(self.says, Exception):
            raise self.says
        return _http.Answer(200, json.dumps(self.says).encode())


@pytest.fixture
def engine(client: TestClient) -> Iterator[Engine]:
    from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider

    engine = Engine()
    client.app.state.uterm_authz._provider = WebhookAuthorizationProvider("https://policy.invalid/")
    with mock.patch.object(WebhookAuthorizationProvider, "_post", lambda provider, body: engine(provider, body)):
        yield engine


@pytest.fixture
def quick() -> Iterator[None]:
    """An hour is not waited for here."""
    with (
        mock.patch.object(withdrawal, "RECHECK_EVERY_S", 0.1),
        mock.patch.object(withdrawal, "FIRST_RETRY_S", 0.02),
    ):
        yield


@pytest.mark.usefixtures("quick")
def test_an_engine_that_says_no_later_is_heard(client: TestClient, browsers: Any, engine: Engine) -> None:
    bob = browsers("s1", BOB)
    assert bob.role == "admin"
    engine.says = {"allow": True, "role": "operator"}
    assert end_of(bob) == CHANGED


@pytest.mark.usefixtures("quick")
def test_an_engine_that_is_away_for_a_moment_closes_nothing(client: TestClient, browsers: Any, engine: Engine) -> None:
    bob = browsers("s1", BOB)
    engine.says = OSError("away")
    asked = engine.asked
    while engine.asked < asked + 3:
        time.sleep(0.01)
    # Nobody new comes in meanwhile, and nothing is typed on the strength of silence.
    with pytest.raises(WebSocketDisconnect), client.websocket_connect("/ws/browser/s1/term", headers=BOB) as again:
        again.receive_text()
    assert is_open(bob)
    engine.says = {"allow": True, "role": "admin"}
    asked = engine.asked
    while engine.asked < asked + 3:
        time.sleep(0.01)
    assert is_open(bob)
    engine.says = {"allow": False}
    assert end_of(bob) == CHANGED


@pytest.mark.usefixtures("quick")
def test_an_engine_that_stays_away_closes_everything_in_the_end(
    client: TestClient, browsers: Any, engine: Engine
) -> None:
    bob = browsers("s1", BOB)
    began = time.monotonic()
    with mock.patch.object(withdrawal, "GIVE_UP_AFTER_S", 1.0):
        engine.says = OSError("away")
        assert end_of(bob) == UNANSWERED
    assert time.monotonic() - began > 0.9


def test_nobody_goes_on_with_a_link_that_is_gone_because_an_engine_is_silent(
    client: TestClient, browsers: Any, engine: Engine
) -> None:
    bob = browsers("s1", _linked("drive-it", BOB))
    engine.says = OSError("away")
    client.app.state.uterm_tunnel_tokens.pop("s1")
    client.portal.call(client.app.state.uterm_visits.session_changed, "s1")
    assert end_of(bob) == UNANSWERED
