#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A Durable Object on the bench: its storage, its registry, its sockets.

The storage outlives the runtime, as it does at the edge, so that a second
runtime over the same one is the session after a hibernation.
"""

from __future__ import annotations

import json
import sqlite3
import sys
from collections.abc import Awaitable, Callable, Iterator
from contextlib import contextmanager
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

from cf_js_values import JsBytes, JsNull, sql_exec
from cf_lifecycle_ws import decode
from cf_tokens import JWKS_URL, signed
from provide.uterm.cloudflare.do.session_runtime import SessionRuntime
from provide.uterm.cloudflare.entry import Default

from provide.uterm.control_channel import encode_control_frame

WORKER_BEARER = "the-bearer-every-worker-of-the-deployment-has"
ORIGIN = "https://uterm.example.test"


class Registry:
    """The fleet registry, that can fail to answer."""

    def __init__(self, entries: dict[str, dict[str, Any]] | None = None) -> None:
        self.data = {f"session:{name}": json.dumps(entry) for name, entry in (entries or {}).items()}
        self.fails = False
        self.reads = 0
        self.page_size = 1000

    async def get(self, key: str) -> str | JsNull:
        self.reads += 1
        if self.fails:
            raise RuntimeError("the registry is out of reach")
        return self.data.get(key, JsNull())

    async def put(self, key: str, value: str) -> None:
        self.data[key] = value

    async def delete(self, key: str) -> None:
        self.data.pop(key, None)

    async def list(self, prefix: str = "", cursor: str = "0") -> SimpleNamespace:
        """The keys, a page at a time."""
        keys = sorted(key for key in self.data if key.startswith(prefix))
        end = int(cursor) + self.page_size
        page = [SimpleNamespace(name=key) for key in keys[int(cursor) : end]]
        if end >= len(keys):
            return SimpleNamespace(keys=page, list_complete=True)
        return SimpleNamespace(keys=page, list_complete=False, cursor=str(end))

    def entry(self, name: str) -> dict[str, Any] | None:
        raw = self.data.get(f"session:{name}")
        return None if raw is None else json.loads(raw)

    def say(self, name: str, **fields: Any) -> None:
        self.data[f"session:{name}"] = json.dumps({"session_id": name, **fields})


def for_everybody(name: str = "s1", **fields: Any) -> Registry:
    """A registry with a session that anybody who signed in may see."""
    return Registry({name: {"session_id": name, "visibility": "public", "owner": None, **fields}})


class Socket:
    """The server's end of a WebSocket. Its attachment outlives the runtime."""

    def __init__(self) -> None:
        self.attachment: Any = None
        self.sent: list[Any] = []
        self.closed: tuple[int, str] | None = None
        self.fails = False
        # The runtime goes on listing a socket for a while that is closing.
        self.lists_when_closed = False
        self.refused_sends = 0

    @property
    def readyState(self) -> int:  # noqa: N802
        """As in every browser: 1 is open, 2 is closing."""
        return 1 if self.closed is None else 2

    def serializeAttachment(self, value: Any) -> None:  # noqa: N802
        self.attachment = value

    def deserializeAttachment(self) -> Any:  # noqa: N802
        return self.attachment

    def send(self, message: str | JsBytes) -> None:
        assert isinstance(message, (str, JsBytes)), "a socket takes any other object of Python for text"
        if self.closed is not None:
            self.refused_sends += 1
            raise RuntimeError("Can't call WebSocket send() after close().")
        if self.fails:
            raise RuntimeError("the socket is gone")
        self.sent.append(message)

    def close(self, code: int, reason: str) -> None:
        self.closed = (code, reason)

    def take(self) -> list[dict[str, Any]]:
        """The frames that were sent since the last look."""
        sent, self.sent = self.sent, []
        return [frame for message in sent for frame in decode(message)]


class Edge:
    """What is there for as long as the session is, whatever runtime runs."""

    def __init__(self, name: str = "s1", registry: Registry | None = None, **settings: str) -> None:
        self.name = name
        self.knows_its_name = True
        self.database = sqlite3.connect(":memory:")
        self.registry = registry if registry is not None else Registry()
        self.sockets: list[Socket] = []
        self.alarm: int | None = None
        self.settings = settings
        self.runtime = self.wake()

    def wake(self) -> SessionRuntime:
        """The session in a new runtime, which knows only what was put away."""

        def set_alarm(at: int) -> None:
            # What it gives back is a promise, which goes on without being awaited.
            self.alarm = at

        async def get_alarm() -> int | None:
            return self.alarm

        context = SimpleNamespace(
            storage=SimpleNamespace(
                sql=SimpleNamespace(exec=sql_exec(self.database)), setAlarm=set_alarm, getAlarm=get_alarm
            ),
            id=SimpleNamespace(name=self.name if self.knows_its_name else None),
            getWebSockets=lambda: [
                socket for socket in self.sockets if socket.closed is None or socket.lists_when_closed
            ],
            acceptWebSocket=self.sockets.append,
            waitUntil=lambda _work: None,
        )
        env = SimpleNamespace(
            AUTH_MODE="jwt",
            JWT_JWKS_URL=JWKS_URL,
            WORKER_BEARER_TOKEN=WORKER_BEARER,
            SESSION_REGISTRY=self.registry,
            **self.settings,
        )
        self.runtime = SessionRuntime(context, env)
        return self.runtime

    def rows(self) -> dict[str, int]:
        """How much each table of the session's database holds."""
        tables = self.database.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall()
        counts = {name: self.database.execute(f"SELECT COUNT(*) FROM {name}").fetchone()[0] for (name,) in tables}  # noqa: S608
        return {name: count for name, count in counts.items() if count and not name.startswith("sqlite_")}

    async def ask(
        self, path: str, *, method: str = "GET", body: object = None, headers: dict[str, str] | None = None
    ) -> tuple[int, Any]:
        """Make a request of the object. @returns the status and the body."""
        with _js(WebSocketPair=None):
            response = await self.runtime.fetch(request(path, method=method, body=body, headers=headers))
        return response.status, json.loads(response.body) if response.body else None

    async def join(self, path: str, headers: dict[str, str]) -> Socket:
        """Open a WebSocket to the object."""
        status, server = await self.knock(path, headers)
        assert status == 101
        return server

    async def knock(self, path: str, headers: dict[str, str]) -> tuple[int, Socket]:
        """Ask for a WebSocket to the object. @returns the status and the server's end."""
        server = Socket()
        pair = SimpleNamespace(new=lambda: SimpleNamespace(object_values=lambda: (object(), server)))
        with _js(WebSocketPair=pair):
            response = await self.runtime.fetch(request(path, headers={**headers, "Upgrade": "websocket"}))
        return response.status, server

    async def say(self, socket: Socket, frame: dict[str, Any]) -> None:
        """Have the other end of a socket send a control frame."""
        await self.runtime.webSocketMessage(socket, encode_control_frame(frame))

    async def hang_up(self, socket: Socket, code: int = 1000) -> None:
        """Have the other end of a socket close it."""
        socket.close(code, "")
        await self.runtime.webSocketClose(socket, code, "")

    async def worker(self) -> Socket:
        """A worker that was told what every worker is: to go on printing, and to show its screen."""
        worker = await self.arriving_worker()
        worker.sent = [
            message for message in worker.sent if '"flow_resume"' not in message and '"snapshot_req"' not in message
        ]
        return worker

    async def arriving_worker(self) -> Socket:
        return await self.join(f"/ws/worker/{self.name}/term", bearer(WORKER_BEARER))

    async def raw(self) -> Socket:
        return await self.join(f"/ws/raw/{self.name}/term", bearer(WORKER_BEARER))

    async def browser(self, role: str = "admin", subject: str = "someone") -> Socket:
        """A browser of whose coming the worker shows nothing: that it was asked for its screen."""
        browser = await self.arriving_browser(role, subject)
        for socket in self.sockets:
            socket.sent = [message for message in socket.sent if '"join:' not in str(message)]
        return browser

    async def arriving_browser(self, role: str = "admin", subject: str = "someone") -> Socket:
        return await self.join(f"/ws/browser/{self.name}/term", signed_in(role, subject))


class Fleet:
    """The Worker before real objects."""

    def __init__(self, **settings: str) -> None:
        self.registry = Registry()
        self.objects: dict[str, Edge] = {}
        env = SimpleNamespace(
            AUTH_MODE="jwt",
            JWT_JWKS_URL=JWKS_URL,
            WORKER_BEARER_TOKEN=WORKER_BEARER,
            SESSION_REGISTRY=self.registry,
            SESSION_RUNTIME=SimpleNamespace(idFromName=lambda name: name, get=self._object),
            **settings,
        )
        self.worker = Default(None, env)

    def _object(self, name: str) -> Any:
        if name not in self.objects:
            self.objects[name] = Edge(name, self.registry)
        return SimpleNamespace(fetch=self.objects[name].runtime.fetch)

    async def ask(self, path: str, headers: dict[str, str], method: str = "GET", body: object = None) -> Any:
        return await self.worker.fetch(request(path, method=method, body=body, headers=headers))


@contextmanager
def _js(**names: Any) -> Iterator[None]:
    with patch.dict(sys.modules, {"js": SimpleNamespace(**names)}):
        yield


def bearer(token: str) -> dict[str, str]:
    return {"Authorization": f"Bearer {token}"}


def signed_in(role: str = "admin", subject: str = "someone", tenant: str | None = None) -> dict[str, str]:
    of = {} if tenant is None else {"tenant_id": tenant}
    return bearer(signed({"sub": subject, "roles": [role], "exp": 4_102_444_800, **of}))


class Stream:
    """A request's body, of which only so much is there as somebody asks for."""

    def __init__(self, text: Callable[[], Awaitable[str]], part_bytes: int = 65_536) -> None:
        self._text, self._part_bytes = text, part_bytes
        self.read_bytes = 0
        self.cancelled = False

    def getReader(self) -> Any:  # noqa: N802
        return SimpleNamespace(read=self._read, cancel=self._cancel)

    async def _read(self) -> Any:
        whole = (await self._text()).encode()
        part = whole[self.read_bytes : self.read_bytes + self._part_bytes]
        self.read_bytes += len(part)
        return SimpleNamespace(done=not part, value=SimpleNamespace(to_py=lambda: memoryview(part)))

    async def _cancel(self) -> None:
        self.cancelled = True


def stream_of(text: str) -> Stream:
    async def whole() -> str:
        return text

    return Stream(whole)


class Text(str):
    """A body that is sent as it is."""

    __slots__ = ()


def request(
    path: str, *, method: str = "GET", body: object = None, headers: dict[str, str] | None = None
) -> SimpleNamespace:
    async def text() -> str:
        if isinstance(body, Text):
            return str(body)
        return "" if body is None else json.dumps(body)

    sent = {"Content-Type": "application/json", **(headers or {})}
    return SimpleNamespace(
        url=ORIGIN + path, method=method, headers=sent, text=text, body=None if body is None else Stream(text)
    )
