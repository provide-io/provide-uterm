#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for a lease and the connections that come and go under it.

A server has one session. ``first`` connects to it, a ``worker`` or a
``tunnel``, and says that input is typed under a lease; then a browser of an
admin does. The lease is ``taken`` by ``rest`` or by the ``browser``. ``then``
connects while the first is ``how``: ``still there``, or it was with a lease
that has ``expired``, or it is ``gone``. A null ``then`` is nobody. The newcomer
``says`` the mode of input that it wants, or nothing.

``first_got`` is what the first is sent for the lease, ``then_got`` what the
newcomer is sent when it connects, in order, and ``then_got_after_hello`` what
follows on what it says. ``first_ended`` is the code with which the first was
closed. ``watcher_got`` are the frames of the browser, from the newcomer on, that
tell of workers and leases, each with who has the lease. ``mode`` and ``leased``
are how the session is then.

``how`` can also be ``in between``, of a lease taken by the ``browser``: the
first has been told to pause when the newcomer takes its place, and only then is
the lease the browser's. ``then_got`` is told once the browser has it.

``asked`` are requests that follow, one after the other, each with its answer and
with what the connection that stands is sent for it: over REST a ``status`` and
an ``error``, null for none; a browser that has the lease asks over its
connection, and what it ``gets`` back is told instead.

What a connection is sent is ``["frame", type, action]``, or ``["text", characters]``
for a worker that is typed to, and ``["bytes", channel, characters]`` for a tunnel.
``pause`` is the frame that tells a newcomer of the lease, whole but for its time
and, of a lease taken by ``rest``, the id of the lease.

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_workerlease_golden.py
"""

from __future__ import annotations

import asyncio
import json
import time
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any

from starlette.testclient import TestClient

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.server import create_server_app, default_server_config
from provide.uterm.server.models import SessionDefinition
from provide.uterm.tunnel.protocol import CHANNEL_DATA, decode_frame, encode_control, encode_frame

OUT = Path(__file__).with_name("workerlease_golden.json")

TOKEN = "w" * 40
ADMIN = {"x-uterm-principal": "root", "x-uterm-role": "admin"}
ANOTHER = {"x-uterm-principal": "two", "x-uterm-role": "admin"}
TOLD = ("hijack_state", "worker_connected", "worker_disconnected")
#: The last thing that a connection is sent when it is asked what it got so far.
MARK = "that is all"

STILL_THERE, EXPIRED, GONE, BETWEEN = "still there", "expired", "gone", "in between"


class Peer:
    """The other end of a connection: a browser's, a worker's or a tunnel's."""

    def __init__(self, server: Server, path: str, headers: dict[str, str]) -> None:
        self.server = server
        self.tunnel = path.startswith("/tunnel/")
        self.decoder = ControlFrameDecoder()
        self.socket = server.closing.enter_context(server.client.websocket_connect(path, headers=headers))
        self.whole: list[dict[str, Any]] = []

    def says(self, frame: dict[str, Any]) -> None:
        if self.tunnel:
            self.socket.send_bytes(encode_control(frame))
        else:
            self.socket.send_text(encode_control_frame(frame))

    def got(self) -> list[list[Any]]:
        """All that it was sent since it was last asked."""
        self.server.mark(self)
        every: list[list[Any]] = []
        while True:
            message = self.socket.receive()
            assert message["type"] == "websocket.send", message
            for item in self._items(message):
                if MARK in item:
                    return every
                every.append(item)

    def _items(self, message: dict[str, Any]) -> list[list[Any]]:
        if message.get("bytes") is not None:
            frame = decode_frame(message["bytes"])
            return [["bytes", frame.channel, frame.payload.decode()]]
        items: list[list[Any]] = []
        for event in self.decoder.feed(message["text"]):
            frame = getattr(event, "control", None)
            if frame is None:
                items.append(["text", event.data])  # type: ignore[union-attr]
                continue
            self.whole.append(frame)
            if frame["type"] == "hijack_state":
                items.append(["hijack_state", frame["owner"], frame["input_mode"]])
            elif frame["type"] == "error":
                items.append(["error", frame["message"]])
            else:
                items.append(["frame", frame["type"], frame.get("action")])
        return items

    def ended(self) -> int | None:
        """The code with which the server closed it."""
        while True:
            message = self.socket.receive()
            if message["type"] == "websocket.close":
                return int(message["code"])


class Server:
    def __init__(self, folder: Path) -> None:
        config = default_server_config()
        config.auth.mode = "header"
        config.auth.header_mode_acknowledged = True
        config.auth.worker_bearer_token = TOKEN
        config.profiles.directory, config.recording.directory = folder / "profiles", folder / "recordings"
        config.sessions = [
            SessionDefinition(
                session_id="s1", connector_type="shell", auto_start=False, owner="root", visibility="private"
            )
        ]
        self.closing = ExitStack()
        app = create_server_app(config, api_only=True)
        self.client = self.closing.enter_context(TestClient(app, raise_server_exceptions=False))
        self.hub = app.state.uterm_hub
        self.go_on: asyncio.Event | None = None

    def wait_after_the_pause(self) -> None:
        """Let whoever asks for the lease wait, once the worker is told, for ``go_on``."""
        send_worker, self.go_on = self.hub.send_worker, asyncio.Event()
        go_on = self.go_on

        async def then_wait(*args: Any, **how: Any) -> bool:
            sent: bool = await send_worker(*args, **how)
            await go_on.wait()
            return sent

        self.hub.send_worker = then_wait

    @property
    def state(self) -> Any:
        return self.hub.registry.get("s1")

    def worker(self, kind: str) -> Peer:
        before = self.state.worker_ws if self.state is not None else None
        path = "/tunnel/s1" if kind == "tunnel" else "/ws/worker/s1/term"
        peer = Peer(self, path, {"authorization": f"Bearer {TOKEN}"})
        # It is served from the moment on at which the leases are watched for it.
        self.until(lambda: self.state is not None and self.state.worker_ws not in (None, before))
        self.settle()
        return peer

    def until(self, true: Any) -> None:
        end = time.monotonic() + 10
        while not true():
            assert time.monotonic() < end, "it does not come about"
            time.sleep(0.002)

    def settle(self) -> None:
        """Let everything that goes on in the server come to rest."""
        assert self.client.portal is not None
        for _ in range(5):
            time.sleep(0.004)
            self.client.portal.call(self.at_rest)

    async def at_rest(self) -> None:
        async with self.state.owned_input_fence, self.hub._lock:
            pass

    def mark(self, peer: Peer) -> None:
        """Send *peer* the mark, behind all that the server has sent it."""
        self.settle()
        assert self.client.portal is not None
        self.client.portal.call(self._mark, peer.browser_end if isinstance(peer, Browser) else self.state.worker_ws)

    async def _mark(self, ws: Any) -> None:
        if self.state.is_tunnel_worker and ws is self.state.worker_ws:
            await ws.send_bytes(encode_frame(CHANNEL_DATA, MARK.encode()))
        else:
            await ws.send_text(encode_control_frame({"type": MARK}))


class Browser(Peer):
    def __init__(self, server: Server) -> None:
        super().__init__(server, "/ws/browser/s1/term", ADMIN)
        server.until(lambda: server.state is not None and server.state.browsers)
        (self.browser_end,) = server.state.browsers
        self.got()


def rest(server: Server, stands: Peer, what: str, hijack_id: str) -> dict[str, Any]:
    path = "/acquire" if what == "acquire" else f"/{hijack_id}/{what}"
    body = {"heartbeat": {"lease_s": 60}, "send": {"keys": "x"}, "acquire": {"owner": "two"}}.get(what, {})
    answer = server.client.post(f"/worker/s1/hijack{path}", json=body, headers=ANOTHER if what == "acquire" else ADMIN)
    return {
        "ask": what,
        "status": answer.status_code,
        "error": None if answer.status_code == 200 else answer.json()["error"],
        "got": stands.got(),
    }


def by_browser(browser: Browser, stands: Peer, what: str) -> dict[str, Any]:
    if what == "input":
        browser.says({"type": "input", "data": "x"})
    else:
        browser.says({"type": f"hijack_{what}"})
    browser.says({"type": "ping"})
    gets: list[list[Any]] = []
    while ["frame", "pong", None] not in gets:
        gets += browser.got()
    gets.remove(["frame", "pong", None])
    return {"ask": what, "gets": gets, "got": stands.got()}


def case(folder: Path, first: str, taken: str, how: str, then: str | None, says: str | None) -> dict[str, Any]:
    """One row; the module's docstring says what it tells."""
    row: dict[str, Any] = {"first": first, "taken": taken, "how": how, "then": then, "says": says}
    server = Server(folder)
    with server.closing:
        stands = server.worker(first)
        hello(stands, "hijack")
        browser = Browser(server)
        stands.got()
        hijack_id = ""
        if taken == "rest":
            answer = server.client.post("/worker/s1/hijack/acquire", json={"owner": "me", "lease_s": 60}, headers=ADMIN)
            assert answer.status_code == 200, answer.text
            hijack_id = answer.json()["hijack_id"]
        elif how == BETWEEN:
            server.wait_after_the_pause()
            browser.says({"type": "hijack_request"})
        else:
            browser.says({"type": "hijack_request"})
            server.until(lambda: server.state.hijack_owner is not None)
        row["first_got"] = stands.got()
        browser.got()
        if how == EXPIRED:
            if taken == "rest":
                server.state.hijack_session.lease_expires_at = time.monotonic() - 1
            else:
                server.state.hijack_owner_expires_at = time.monotonic() - 1
        if how == GONE:
            stands.socket.close(1000)
            server.until(lambda: server.state.worker_ws is None)
        if then is not None:
            before, stands = stands, server.worker(then)
            if server.go_on is not None:
                assert server.state.hijack_owner is None
                assert server.client.portal is not None
                server.client.portal.call(server.go_on.set)
                server.until(lambda: server.state.hijack_owner is not None)
            row["then_got"] = stands.got()
            row["first_ended"] = before.ended() if how != GONE else None
            hello(stands, says)
            row["then_got_after_hello"] = stands.got()
            row["watcher_got"] = [item for item in browser.got() if item[0] == "hijack_state" or item[1] in TOLD]
        row["mode"] = server.state.input_mode
        row["leased"] = server.hub.is_hijacked(server.state)
        if taken == "rest":
            asks = ("heartbeat", "send", "step", "acquire", "release")
            row["asked"] = [rest(server, stands, what, hijack_id) for what in asks]
        else:
            row["asked"] = [rest(server, stands, "acquire", "")] if row["leased"] else []
            row["asked"] += [by_browser(browser, stands, what) for what in ("input", "step", "release")]
        if then == "worker" and row["leased"]:
            (pause,) = [frame for frame in stands.whole if frame.get("action") == "pause"]
            assert isinstance(pause.pop("ts"), float)
            assert pause.pop("hijack_id", "") == hijack_id
            row["pause"] = pause
    return row


def hello(peer: Peer, mode: str | None) -> None:
    if mode is None:
        return
    if peer.tunnel:
        peer.says({"type": "open", "input_mode": mode, "tunnel_type": "terminal"})
    else:
        peer.says({"type": "worker_hello", "input_mode": mode})


CASES: list[tuple[str, str, str, str | None, str | None]] = (
    [(first, taken, STILL_THERE, None, None) for first in ("worker", "tunnel") for taken in ("rest", "browser")]
    + [
        (first, taken, how, then, says)
        for taken in ("rest", "browser")
        for first in ("worker", "tunnel")
        for how in (STILL_THERE, EXPIRED, GONE)
        for then in ("worker", "tunnel")
        for says in ((None, "hijack", "open") if how == STILL_THERE else ("hijack",))
    ]
    + [(first, "browser", BETWEEN, then, "hijack") for first in ("worker", "tunnel") for then in ("worker", "tunnel")]
)


def main() -> None:
    rows = []
    for number, chosen in enumerate(CASES):
        with TemporaryDirectory() as folder:
            rows.append(case(Path(folder) / str(number), *chosen))
    OUT.write_text(json.dumps({"rows": rows}, indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
