#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Ends the sockets and the answers whose right has ended.

ASGI middleware rather than a ``close`` from outside: a close waits for the other
end to agree, and until it does the socket goes on being read. Here the route
sees a disconnect at once and does what it does for any, the release of a lease
included; nothing more goes out; and only then is the other end told why.

The rules are in :mod:`provide.uterm.server.withdrawal`.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import re
from typing import TYPE_CHECKING, Any

from starlette.requests import HTTPConnection  # noqa: TC002 -- FastAPI reads the annotation

from provide.uterm.server.withdrawal import CHANGED_CLOSE_CODE, LINK_ENDED_CLOSE_CODE, SIGNED_OUT_CLOSE_CODE, VISIT
from provide.uterm.server.withdrawal_judge import AGENT, CONSOLE, READER, TERMINAL

if TYPE_CHECKING:
    from provide.uterm.server.withdrawal import End, Visit, Visits

_SOCKETS = (
    (re.compile(r"/ws/browser/([\w\-]+)/term"), TERMINAL),
    (re.compile(r"/worker/([\w\-]+)/hijack/[0-9a-f\-]+/gui/vnc"), CONSOLE),
    (re.compile(r"/tunnel/([\w\-]+)"), AGENT),
)
_LAST_EVENTS = {
    LINK_ENDED_CLOSE_CODE: "viewer_access_revoked",
    CHANGED_CLOSE_CODE: "access_changed",
    SIGNED_OUT_CLOSE_CODE: "sign_in_ended",
}
# What is answered bit by bit, or only once something happens.
_REQUESTS = (
    (re.compile(r"/api/sessions/([\w\-]+)/(?:events/stream|events/watch|snapshot)"), READER),
    (re.compile(r"/worker/([\w\-]+)/hijack/[0-9a-f\-]+/snapshot"), READER),
)


async def somebody_came(connection: HTTPConnection) -> None:
    """A dependency behind the one that finds out who it is."""
    visit = getattr(connection.state, VISIT, None)
    if visit is not None and connection.scope["type"] == "http":
        connection.app.state.uterm_visits.look_again_in_time(visit)


def route_path(scope: Any) -> str:
    """The path below any mount or root path: what the app's routes match on.

    Under a mount (or a server root path) ``scope["path"]`` carries the prefix
    and ``scope["root_path"]`` names it. Starlette's ``get_route_path`` does
    the same, but is not exported.
    """
    path: str = scope["path"]
    root: str | None = scope.get("root_path")
    return path[len(root) :] if root and path.startswith(root + "/") else path


def _door(scope: Any) -> tuple[str, str] | None:
    """The session and the kind of door that a connection is at."""
    doors: tuple[tuple[re.Pattern[str], str], ...]
    if scope["type"] == "websocket":
        doors = _SOCKETS
    elif scope["type"] == "http" and scope["method"] == "GET":
        doors = _REQUESTS
    else:
        return None
    path = route_path(scope)
    return next(((match[1], kind) for form, kind in doors if (match := form.fullmatch(path))), None)


class OpenDoors:
    """Watches over whatever stays open."""

    def __init__(self, app: Any, visits: Visits) -> None:
        self.app = app
        self._visits = visits

    async def __call__(self, scope: Any, receive: Any, send: Any) -> None:
        door = _door(scope)
        if door is None:
            await self.app(scope, receive, send)
            return
        # The same mapping that ``connection.state`` writes to.
        state: dict[str, Any] = scope.setdefault("state", {})
        visit = state[VISIT] = self._visits.open(*door, state)
        watched = self._socket if scope["type"] == "websocket" else self._request
        try:
            await watched(visit, scope, receive, send)
        finally:
            self._visits.close(visit)

    # -- sockets -------------------------------------------------------------

    async def _socket(self, visit: Visit, scope: Any, receive: Any, send: Any) -> None:
        sent: set[str] = set()

        async def guarded_receive() -> Any:
            if "websocket.accept" not in sent:
                return await receive()
            await self._visits.settle(visit)
            message = await _unless_ended(visit, receive())
            return {"type": "websocket.disconnect", "code": 1005} if message is None else message

        async def guarded_send(message: Any) -> None:
            # A socket is opened or refused as ever: the end of one that was
            # opened too late says why it ended.
            if "websocket.accept" in sent:
                await self._visits.settle(visit)
                if visit.end is not None:
                    return
            sent.add(message["type"])
            await send(message)

        try:
            await self.app(scope, guarded_receive, guarded_send)
        finally:
            if visit.end is not None and "websocket.accept" in sent and "websocket.close" not in sent:
                # Whoever has gone away already need not be told.
                with contextlib.suppress(Exception):
                    await send({"type": "websocket.close", "code": visit.end.code, "reason": visit.end.reason})

    # -- requests ------------------------------------------------------------

    async def _request(self, visit: Visit, scope: Any, receive: Any, send: Any) -> None:
        answer = _Answer(self._visits, visit, send)
        running = asyncio.ensure_future(self.app(scope, receive, answer.send))
        ended = asyncio.ensure_future(self._until_it_ends(visit))
        try:
            await asyncio.wait({running, ended}, return_when=asyncio.FIRST_COMPLETED)
            if visit.end is not None and answer.can_end():
                running.cancel()
                await asyncio.wait({running})
                await answer.end(visit.end)
            else:
                await running
        finally:
            tasks = (running, ended)
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)

    async def _until_it_ends(self, visit: Visit) -> None:
        """A request waits without a word, so that it is judged as soon as something changes."""
        await visit.changed.wait()
        await self._visits.settle(visit)
        await visit.ended.wait()


async def _unless_ended(visit: Visit, coming: Any) -> Any:
    """What *coming* brings, or None once *visit* has ended."""
    message, ended = asyncio.ensure_future(coming), asyncio.ensure_future(visit.ended.wait())
    try:
        await asyncio.wait({message, ended}, return_when=asyncio.FIRST_COMPLETED)
        return message.result() if visit.end is None else None
    finally:
        message.cancel()
        ended.cancel()


# How far an answer is. Nothing has gone out yet; or it is a stream, which can
# end at any time; or it goes out, all of it or as much as there will be.
_AHEAD, _STREAMS, _PASSES = "ahead", "streams", "passes"


class _Answer:
    """What a route answers, held back until there is something in it."""

    def __init__(self, visits: Visits, visit: Visit, send: Any) -> None:
        self._visits, self._visit, self._send = visits, visit, send
        self._start: Any = None
        self._state = _AHEAD

    async def send(self, message: Any) -> None:
        starts = message["type"] == "http.response.start"
        lets_in = starts and message["status"] < 400
        if lets_in:
            await self._visits.settle(self._visit)
            if not _is_event_stream(message):
                # Whoever is let in waits now, and may no longer be by then.
                self._start = message
                return
        if self._visit.end is not None and self.can_end():
            # There will be another answer: whoever makes this one is stopped.
            await asyncio.Event().wait()
        if self._start is not None:
            start, self._start = self._start, None
            self._state = _PASSES
            await self._send(start)
        elif starts:
            self._state = _STREAMS if lets_in else _PASSES
        elif not message.get("more_body"):
            self._state = _PASSES
        await self._send(message)

    def can_end(self) -> bool:
        """Whether it can still be said that this has ended."""
        return self._state in (_AHEAD, _STREAMS)

    async def end(self, end: End) -> None:
        if self._state == _STREAMS:
            body, start = last_event(end), None
        else:
            body = json.dumps({"detail": end.detail}).encode()
            headers = [(b"content-type", b"application/json"), (b"content-length", str(len(body)).encode())]
            start = {"type": "http.response.start", "status": end.status, "headers": headers}
        # Whoever has gone away already need not be told.
        with contextlib.suppress(Exception):
            if start is not None:
                await self._send(start)
            await self._send({"type": "http.response.body", "body": body})


def last_event(end: End) -> bytes:
    """What an event stream says before it stops."""
    event = {"type": _LAST_EVENTS[end.code], "reason": end.reason}
    return f"data: {json.dumps(event)}\n\n".encode()


def _is_event_stream(start: Any) -> bool:
    return any(
        name.lower() == b"content-type" and bytes(value).startswith(b"text/event-stream")
        for name, value in start.get("headers", ())
    )
