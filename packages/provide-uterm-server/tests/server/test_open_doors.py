#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a socket and an answer look like from both ends when the right to them ends."""

from __future__ import annotations

import asyncio
import json
import math
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock, call

import pytest

from provide.uterm.server.app.open_doors import OpenDoors, _door, route_path, somebody_came
from provide.uterm.server.withdrawal import CHANGED, LINK_ENDED, VISIT, End, Visit, Visits


class Judge:
    """Lets in whoever says so, and has a verdict ready."""

    verdict: End | None = None

    def let_in(self, visit: Visit) -> bool:
        return bool(visit.state.get("in"))

    def lost(self, _visit: Visit) -> bool:
        return False

    cut_off = lost

    def wall_time(self) -> float:
        return 0.0

    def good_for_s(self, _visit: Visit, _since_s: float | None = None) -> float:
        return math.inf

    async def judge(self, _visit: Visit) -> End | None:
        return self.verdict


@pytest.fixture
def visits() -> Visits:
    return Visits(Judge())


class Wire:
    """The other end of a connection: *incoming* comes in, and what goes out is kept."""

    def __init__(self, *incoming: Any, broken: bool = False) -> None:
        self.incoming, self.broken = list(incoming), broken
        self.sent: list[Any] = []

    async def receive(self) -> Any:
        if not self.incoming:
            await asyncio.Event().wait()
        return self.incoming.pop(0)

    async def send(self, message: Any) -> None:
        if self.broken:
            raise OSError("gone")
        self.sent.append(message)


def _socket(path: str = "/ws/browser/s1/term") -> Any:
    return {"type": "websocket", "path": path}


def _get(path: str = "/api/sessions/s1/events/watch") -> Any:
    return {"type": "http", "method": "GET", "path": path}


async def _through(visits: Visits, app: Any, scope: Any, wire: Wire) -> None:
    async with asyncio.timeout(5):
        await OpenDoors(app, visits)(scope, wire.receive, wire.send)


# --- which ------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("scope", "door"),
    [
        (_socket(), ("s1", "terminal")),
        (_socket("/worker/s-1/hijack/0a-ff/gui/vnc"), ("s-1", "console")),
        (_socket("/tunnel/t-1"), ("t-1", "agent")),
        (_socket("/tunnel/t-1/more"), None),
        (_get("/tunnel/t-1"), None),
        (_socket("/ws/worker/s1/term"), None),
        (_socket("/ws/browser/s1/term/more"), None),
        (_socket("/api/sessions/s1/events/watch"), None),
        (_get(), ("s1", "reader")),
        (_get("/api/sessions/s1/events/stream"), ("s1", "reader")),
        (_get("/api/sessions/s1/snapshot"), ("s1", "reader")),
        (_get("/worker/s1/hijack/0a-ff/snapshot"), ("s1", "reader")),
        (_get("/api/sessions/s1/events"), None),
        (_get("/ws/browser/s1/term"), None),
        (_get() | {"method": "POST"}, None),
        ({"type": "lifespan"}, None),
        (_get("/uterm/api/sessions/s1/events/watch") | {"root_path": "/uterm"}, ("s1", "reader")),
    ],
)
async def test_the_doors(visits: Visits, scope: Any, door: Any) -> None:
    assert _door(scope) == door
    if door is None:
        seen = []

        async def app(*given: Any) -> None:
            seen.append(given)

        wire = Wire()
        receive, send = wire.receive, wire.send
        await OpenDoors(app, visits)(scope, receive, send)
        assert seen == [(scope, receive, send)]
        assert VISIT not in scope.get("state", {})


@pytest.mark.parametrize(
    ("path", "root_path", "below"),
    [
        ("/uterm/api/sessions/s1/events/watch", "/uterm", "/api/sessions/s1/events/watch"),
        ("/api/sessions/s1/events/watch", "/uterm", "/api/sessions/s1/events/watch"),
        ("/utermx/api/sessions/s1/events/watch", "/uterm", "/utermx/api/sessions/s1/events/watch"),
        ("/api/sessions/s1/events/watch", "", "/api/sessions/s1/events/watch"),
    ],
)
def test_the_route_path_drops_only_a_root_path_prefix(path: str, root_path: str, below: str) -> None:
    assert route_path({"path": path, "root_path": root_path}) == below
    if not root_path:
        assert route_path({"path": path}) == below


# --- a socket ------------------------------------------------------------------------


async def test_what_is_sent_after_the_end_goes_nowhere_and_nothing_more_is_read(visits: Visits) -> None:
    got: list[Any] = []

    async def app(scope: Any, receive: Any, send: Any) -> None:
        got.append(await receive())
        await send({"type": "websocket.accept"})
        scope["state"]["in"] = True
        await send({"type": "websocket.send", "text": "before"})
        got.append(await receive())
        scope["state"][VISIT].finish(CHANGED)
        await send({"type": "websocket.send", "text": "after"})
        got.append(await receive())
        await send({"type": "websocket.close", "code": 1000})

    wire = Wire({"type": "websocket.connect"}, {"type": "websocket.receive", "text": "1"}, {"text": "never read"})
    await _through(visits, app, _socket(), wire)
    assert [message["type"] for message in got] == ["websocket.connect", "websocket.receive", "websocket.disconnect"]
    assert wire.sent == [
        {"type": "websocket.accept"},
        {"type": "websocket.send", "text": "before"},
        {"type": "websocket.close", "code": 4403, "reason": "your access to this session has changed"},
    ]
    assert not list(visits)


async def test_whoever_waits_for_the_other_end_is_told_at_once(visits: Visits) -> None:
    got: list[Any] = []

    async def app(scope: Any, receive: Any, send: Any) -> None:
        await send({"type": "websocket.accept"})
        asyncio.get_running_loop().call_later(0.01, scope["state"][VISIT].finish, LINK_ENDED)
        got.append(await receive())
        raise RuntimeError("as a route may")

    wire = Wire()
    with pytest.raises(RuntimeError, match="as a route may"):
        await _through(visits, app, _socket(), wire)
    assert got == [{"type": "websocket.disconnect", "code": 1005}]
    assert wire.sent[-1] == {"type": "websocket.close", "code": 4410, "reason": "viewer access revoked"}


async def test_a_change_at_the_door_is_judged_before_the_first_word(visits: Visits) -> None:
    visits._judge.verdict = CHANGED  # type: ignore[attr-defined]

    async def app(scope: Any, receive: Any, send: Any) -> None:
        await send({"type": "websocket.accept"})
        visits.session_changed("s1")
        scope["state"]["in"] = True
        await send({"type": "websocket.send", "text": "secret"})
        assert (await receive())["type"] == "websocket.disconnect"

    wire = Wire()
    await _through(visits, app, _socket(), wire)
    assert [message["type"] for message in wire.sent] == ["websocket.accept", "websocket.close"]


async def test_the_end_of_one_that_is_not_open_yet_is_told_once_it_is(visits: Visits) -> None:
    async def app(scope: Any, receive: Any, send: Any) -> None:
        scope["state"][VISIT].finish(CHANGED)
        await send({"type": "websocket.accept"})
        assert (await receive())["type"] == "websocket.disconnect"

    wire = Wire()
    await _through(visits, app, _socket(), wire)
    assert [message["type"] for message in wire.sent] == ["websocket.accept", "websocket.close"]


@pytest.mark.parametrize("ended", [False, True])
async def test_a_refusal_stays_as_it_is(visits: Visits, ended: bool) -> None:
    async def app(scope: Any, _receive: Any, send: Any) -> None:
        if ended:
            scope["state"][VISIT].finish(CHANGED)
        await send({"type": "websocket.close", "code": 1008})

    wire = Wire()
    await _through(visits, app, _socket(), wire)
    assert wire.sent == [{"type": "websocket.close", "code": 1008}]


async def test_a_socket_that_closed_before_is_not_closed_again(visits: Visits) -> None:
    async def app(scope: Any, _receive: Any, send: Any) -> None:
        await send({"type": "websocket.accept"})
        await send({"type": "websocket.close", "code": 1000})
        scope["state"][VISIT].finish(CHANGED)

    wire = Wire()
    await _through(visits, app, _socket(), wire)
    assert wire.sent[1:] == [{"type": "websocket.close", "code": 1000}]


async def test_whoever_has_gone_need_not_be_told(visits: Visits) -> None:
    wire = Wire()

    async def app(scope: Any, _receive: Any, send: Any) -> None:
        await send({"type": "websocket.accept"})
        wire.broken = True
        scope["state"][VISIT].finish(CHANGED)

    await _through(visits, app, _socket(), wire)
    assert wire.sent == [{"type": "websocket.accept"}]


# --- an answer -------------------------------------------------------------------------


def _answers(
    *parts: bytes, status: int = 200, kind: bytes = b"application/json", ends_before: int | None = None
) -> Any:
    """A route that lets in and answers *parts*; before one of them the right ends."""

    async def app(scope: Any, _receive: Any, send: Any) -> None:
        scope["state"]["in"] = True
        await send({"type": "http.response.start", "status": status, "headers": [(b"Content-Type", kind)]})
        for number, part in enumerate(parts):
            if number == ends_before:
                scope["state"][VISIT].finish(CHANGED if kind != b"text/event-stream" else LINK_ENDED)
            await send({"type": "http.response.body", "body": part, "more_body": number + 1 < len(parts)})

    return app


def _read(wire: Wire) -> tuple[int, bytes, bool]:
    start, *bodies = wire.sent
    return start["status"], b"".join(body["body"] for body in bodies), bodies[-1].get("more_body", False)


@pytest.mark.parametrize("kind", [b"application/json", b"text/event-stream; charset=utf-8"])
@pytest.mark.parametrize("status", [200, 404])
async def test_an_answer_passes(visits: Visits, kind: bytes, status: int) -> None:
    wire = Wire()
    await _through(visits, _answers(b"a", b"b", kind=kind, status=status), _get(), wire)
    assert _read(wire) == (status, b"ab", False)
    assert not list(visits)


async def test_an_answer_that_comes_too_late_is_replaced(visits: Visits) -> None:
    wire = Wire()
    await _through(visits, _answers(b"secret", ends_before=0), _get(), wire)
    body = b'{"detail": "insufficient privileges"}'
    assert wire.sent == [
        {
            "type": "http.response.start",
            "status": 403,
            "headers": [(b"content-type", b"application/json"), (b"content-length", str(len(body)).encode())],
        },
        {"type": "http.response.body", "body": body},
    ]


async def test_an_answer_that_has_begun_is_finished(visits: Visits) -> None:
    wire = Wire()
    await _through(visits, _answers(b"one", b"two", ends_before=1), _get(), wire)
    assert _read(wire) == (200, b"onetwo", False)


async def test_a_refusal_that_has_begun_is_finished(visits: Visits) -> None:
    wire = Wire()
    await _through(visits, _answers(b"one", b"two", status=404, ends_before=1), _get(), wire)
    assert _read(wire) == (404, b"onetwo", False)


@pytest.mark.parametrize(
    ("status", "kind", "goes_out"),
    [
        (200, b"application/json", False),
        (399, b"application/json", False),
        (400, b"application/json", True),
        (200, b"text/event-stream", True),
    ],
)
async def test_only_the_start_of_an_answer_that_lets_in_is_held_back(
    visits: Visits, status: int, kind: bytes, goes_out: bool
) -> None:
    wire = Wire()

    async def app(_scope: Any, receive: Any, send: Any) -> None:
        assert await receive() == {"type": "http.request"}
        await send({"type": "http.response.start", "status": status, "headers": [(b"content-type", kind)]})
        assert bool(wire.sent) is goes_out
        await send({"type": "http.response.body", "body": b"x"})

    wire.incoming.append({"type": "http.request"})
    await _through(visits, app, _get(), wire)
    assert _read(wire) == (status, b"x", False)


async def test_an_answer_needs_no_headers(visits: Visits) -> None:
    async def app(_scope: Any, _receive: Any, send: Any) -> None:
        await send({"type": "http.response.start", "status": 204})
        await send({"type": "http.response.body"})

    wire = Wire()
    await _through(visits, app, _get(), wire)
    assert wire.sent == [{"type": "http.response.start", "status": 204}, {"type": "http.response.body"}]


async def test_a_stream_that_is_over_has_nothing_added(visits: Visits) -> None:
    async def app(scope: Any, receive: Any, send: Any) -> None:
        await _answers(b"1", b"2", kind=b"text/event-stream")(scope, receive, send)
        scope["state"][VISIT].finish(CHANGED)

    wire = Wire()
    await _through(visits, app, _get(), wire)
    assert _read(wire) == (200, b"12", False)


@pytest.mark.parametrize(
    ("end", "event"),
    [
        (LINK_ENDED, {"type": "viewer_access_revoked", "reason": "viewer access revoked"}),
        (CHANGED, {"type": "access_changed", "reason": "your access to this session has changed"}),
    ],
)
async def test_a_stream_ends_with_the_reason(visits: Visits, end: End, event: Any) -> None:
    stopped = []

    async def app(scope: Any, _receive: Any, send: Any) -> None:
        scope["state"]["in"] = True
        headers = [(b"content-type", b"text/event-stream")]
        await send({"type": "http.response.start", "status": 200, "headers": headers})
        await send({"type": "http.response.body", "body": b"data: 1\n\n", "more_body": True})
        asyncio.get_running_loop().call_later(0.01, scope["state"][VISIT].finish, end)
        try:
            await asyncio.Event().wait()
        except asyncio.CancelledError:
            stopped.append(True)
            raise

    wire = Wire()
    await _through(visits, app, _get("/api/sessions/s1/events/stream"), wire)
    status, body, more = _read(wire)
    assert (status, more, stopped) == (200, False, [True])
    first, last = body.decode().removesuffix("\n\n").split("\n\n")
    assert (first, json.loads(last.removeprefix("data: "))) == ("data: 1", event)


async def test_a_request_that_waits_is_judged_when_something_changes(visits: Visits) -> None:
    visits._judge.verdict = End(4403, "x", status=404, detail="unknown session: s1")  # type: ignore[attr-defined]

    async def app(scope: Any, _receive: Any, _send: Any) -> None:
        scope["state"]["in"] = True
        asyncio.get_running_loop().call_later(0.01, visits.session_changed, "s1")
        await asyncio.Event().wait()

    wire = Wire()
    await _through(visits, app, _get(), wire)
    assert _read(wire) == (404, b'{"detail": "unknown session: s1"}', False)


@pytest.mark.parametrize(("kind", "watched"), [("http", True), ("websocket", False), ("http", False)])
async def test_a_request_is_looked_at_in_time_once_it_is_known_who_asks(kind: str, watched: bool) -> None:
    # A socket is looked at from its first word on, and most requests are not watched at all.
    visit, looks = object(), MagicMock()
    state = SimpleNamespace() if kind == "http" and not watched else SimpleNamespace(**{VISIT: visit})
    app = SimpleNamespace(state=SimpleNamespace(uterm_visits=looks))
    await somebody_came(SimpleNamespace(state=state, scope={"type": kind}, app=app))  # type: ignore[arg-type]
    assert looks.look_again_in_time.mock_calls == ([call(visit)] if watched else [])


async def test_a_refused_request_that_has_gone_need_not_be_told(visits: Visits) -> None:
    wire = Wire(broken=True)
    await _through(visits, _answers(b"secret", ends_before=0), _get(), wire)
    assert wire.sent == []


async def test_what_a_route_raises_is_raised(visits: Visits) -> None:
    async def app(*_given: Any) -> None:
        raise RuntimeError("broken")

    with pytest.raises(RuntimeError, match="broken"):
        await _through(visits, app, _get(), Wire())
    assert not list(visits)


async def test_a_request_that_is_cancelled_takes_its_route_with_it(visits: Visits) -> None:
    stopped = []

    async def app(*_given: Any) -> None:
        try:
            await asyncio.Event().wait()
        finally:
            for _ in range(5):
                await asyncio.sleep(0)
            stopped.append(True)

    running = asyncio.create_task(_through(visits, app, _get(), Wire()))
    await asyncio.sleep(0.01)
    running.cancel()
    with pytest.raises(asyncio.CancelledError):
        await running
    assert (stopped, list(visits)) == ([True], [])
