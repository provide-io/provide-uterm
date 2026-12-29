#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A browser that reads slowly holds up nobody else, and what waits for it has a bound."""

from __future__ import annotations

import asyncio
import importlib.util
import json
import socket
from contextlib import suppress
from pathlib import Path
from typing import Any
from unittest.mock import MagicMock

import pytest
import uvicorn
import websockets
from fastapi import FastAPI
from starlette.websockets import WebSocket, WebSocketDisconnect

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.bridge import browser_outbox
from provide.uterm.server.bridge.browser_outbox import FAR_BEHIND_CHARS, MAX_WAITING_CHARS, BrowserOutbox, SessionPace
from provide.uterm.server.bridge.hub import TermHub

_GENERATOR = Path(__file__).parents[3] / "provide-uterm-ts/testdata/gen_slowbrowser_golden.py"
# A frame that never comes is a failure, and not a run that hangs.
pytestmark = pytest.mark.timeout(5)

_WORKER_TOKEN = "worker-token-of-the-outbox-tests"  # pragma: allowlist secret


class _Connection:
    """The end of the server; a send waits while ``open`` is not set."""

    def __init__(self) -> None:
        self.open = asyncio.Event()
        self.sent: list[dict[str, Any]] = []
        self.fails: Exception | None = None
        self.screen: str | None = "a screen"
        self.may_see = True
        self.refuses_a_close = False
        self.blocks_close = False
        self.close_started = False
        self.asked = 0
        self.pace = SessionPace()
        scope: dict[str, Any] = {"type": "websocket", "path": "/", "headers": [], "query_string": b""}
        self.outbox = BrowserOutbox(
            WebSocket(scope, self._receive, self._send),
            self.pace,
            idle_limit_s=5,
            last_screen=self._last_screen,
            ask_for_screen=self._ask,
        )

    async def accepted(self) -> WebSocket:
        await self.outbox.socket.accept()
        self.sent.clear()
        return self.outbox.socket

    async def writer_done(self) -> None:
        while self.outbox._writer is not None and not self.outbox._writer.done():
            await asyncio.sleep(0.001)

    @property
    def texts(self) -> list[str]:
        return [message.get("text", message["type"]) for message in self.sent]

    async def _receive(self) -> dict[str, Any]:
        return {"type": "websocket.connect"}

    async def _send(self, message: dict[str, Any]) -> None:
        if message["type"] == "websocket.send":
            await self.open.wait()
            if self.fails is not None:
                raise self.fails
        if message["type"] == "websocket.close" and self.blocks_close:
            self.close_started = True
            await asyncio.Event().wait()
        if message["type"] == "websocket.close" and self.refuses_a_close:
            raise RuntimeError("closed already")
        self.sent.append(message)

    async def _last_screen(self) -> str | None:
        if not self.may_see:
            raise PermissionError("the policy could not be asked")
        return self.screen

    async def _ask(self) -> None:
        self.asked += 1


async def test_what_waits_goes_out_before_a_close() -> None:
    connection = _Connection()
    browser = await connection.accepted()
    await browser.send_text("first")
    await browser.send_text("last words")
    closing = asyncio.create_task(browser.close(1000, "session ended"))
    await asyncio.sleep(0.05)
    assert connection.sent == []
    connection.open.set()
    await closing
    assert connection.texts == ["first", "last words", "websocket.close"]


async def test_a_close_does_not_wait_for_long(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(browser_outbox, "_LAST_WORDS_S", 0.05)
    connection = _Connection()
    browser = await connection.accepted()
    await browser.send_text("first")
    await browser.send_text("dropped")
    async with asyncio.timeout(2):
        await browser.close(4410, "revoked")
    assert connection.texts == ["websocket.close"]
    connection.open.set()
    await connection.writer_done()
    assert "dropped" not in connection.texts


async def test_whoever_sends_to_a_browser_that_is_gone_is_told() -> None:
    connection = _Connection()
    connection.fails = OSError("connection lost")
    connection.open.set()
    browser = await connection.accepted()
    with pytest.raises(WebSocketDisconnect):
        await browser.send_text("at once")
    assert connection.outbox._writer is None

    connection = _Connection()
    connection.fails = OSError("connection lost")
    browser = await connection.accepted()
    await browser.send_text("waits")
    connection.open.set()
    await connection.writer_done()
    with pytest.raises(WebSocketDisconnect):
        await browser.send_text("later")
    assert connection.sent == []


async def _with_dropped_output(connection: _Connection) -> WebSocket:
    """A browser that reads again after it missed output, while somebody else keeps up."""
    browser = await connection.accepted()
    connection.pace.look = lambda: None  # type: ignore[method-assign]
    await browser.send_text("first")
    for _ in range(3):
        await browser.send_text("x" * (MAX_WAITING_CHARS // 2))
    connection.open.set()
    await connection.writer_done()
    return browser


async def test_output_that_is_dropped_while_a_send_is_waited_for_is_made_up_for() -> None:
    connection = _Connection()
    browser = await connection.accepted()
    first = asyncio.create_task(browser.send_text("first"))
    await asyncio.sleep(0)
    more = [asyncio.create_task(browser.send_text("x" * (MAX_WAITING_CHARS // 2))) for _ in range(3)]
    await asyncio.sleep(0)
    assert not first.done()
    connection.open.set()
    await asyncio.gather(first, *more)
    await connection.writer_done()
    assert connection.texts == ["first", "a screen"]
    assert connection.asked == 1
    assert connection.outbox.reading
    await browser.send_text("later")
    assert connection.texts[2:] == ["later"]


@pytest.mark.parametrize("steps", [None, 0, 1])
async def test_too_much_while_a_send_is_waited_for_ends_the_connection(
    steps: int | None, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The browser takes the first frame after that, or as many steps of the loop before it."""
    logger = MagicMock()
    monkeypatch.setattr(browser_outbox, "logger", logger)
    connection = _Connection()
    browser = await connection.accepted()
    frame = encode_control_frame({"type": "other", "data": "x" * (MAX_WAITING_CHARS // 2)})
    sends = [asyncio.create_task(browser.send_text("first"))]
    await asyncio.sleep(0)
    await asyncio.sleep(0)
    if steps is not None:
        connection.open.set()
        for _ in range(steps):
            await asyncio.sleep(0)
    sends += [asyncio.create_task(browser.send_text(frame)) for _ in range(2)]
    await asyncio.sleep(0)
    assert connection.outbox._ended
    assert not sends[0].done()
    connection.open.set()
    await asyncio.gather(*sends)
    await connection.writer_done()
    assert connection.sent == [
        {"type": "websocket.send", "text": "first"},
        {"type": "websocket.close", "code": 1013, "reason": "reading too slowly"},
    ]
    logger.warning.assert_not_called()
    assert asyncio.all_tasks() == {asyncio.current_task()}


async def test_a_session_without_a_screen_is_asked_for_one() -> None:
    connection = _Connection()
    connection.screen = None
    browser = await _with_dropped_output(connection)
    await browser.send_text("later")
    assert connection.texts == ["first", "later"]
    assert connection.asked == 1


async def test_a_screen_that_may_not_be_shown_ends_the_connection(monkeypatch: pytest.MonkeyPatch) -> None:
    logger = MagicMock()
    monkeypatch.setattr(browser_outbox, "logger", logger)
    connection = _Connection()
    connection.may_see = False
    browser = await _with_dropped_output(connection)
    assert connection.sent[0]["text"] == "first"
    assert connection.sent[1:] == [{"type": "websocket.close", "code": 1013, "reason": "reading too slowly"}]
    logger.warning.assert_called_once_with("browser_outbox_ended error=%s", "PermissionError")
    with pytest.raises(WebSocketDisconnect) as told:
        await browser.send_text("later")
    assert (told.value.code, told.value.reason) == (1013, "reading too slowly")
    # The route closes it as well when it ends.
    await browser.close()
    assert len(connection.sent) == 2
    assert connection.asked == 0


async def test_a_sender_that_is_cancelled_loses_no_frame() -> None:
    connection = _Connection()
    browser = await connection.accepted()
    sender = asyncio.create_task(browser.send_text("first"))
    await asyncio.sleep(0)
    sender.cancel()
    with pytest.raises(asyncio.CancelledError):
        await sender
    await browser.send_text("second")
    connection.open.set()
    await connection.writer_done()
    assert connection.texts == ["first", "second"]


async def test_nothing_is_sent_once_the_connection_has_ended() -> None:
    connection = _Connection()
    browser = await connection.accepted()
    await browser.send_text("first")
    await browser.send_text("second")
    await connection.outbox.stop()
    assert asyncio.all_tasks() == {asyncio.current_task()}
    connection.open.set()
    await asyncio.sleep(0)
    assert connection.sent == []
    assert connection.pace.outboxes == set()


async def test_a_connection_that_ends_during_a_send_leaves_nothing_behind() -> None:
    connection = _Connection()
    browser = await connection.accepted()
    sender = asyncio.create_task(browser.send_text("first"))
    for _ in range(5):
        await asyncio.sleep(0)
    assert connection.outbox._sending is not None
    await connection.outbox.stop()
    with pytest.raises(WebSocketDisconnect) as told:
        await sender
    assert (told.value.code, told.value.reason) == (1013, "reading too slowly")
    assert asyncio.all_tasks() == {asyncio.current_task()}


@pytest.mark.parametrize("slow", [False, True])
async def test_stalled_close_has_a_deadline(monkeypatch: pytest.MonkeyPatch, slow: bool) -> None:
    monkeypatch.setattr(browser_outbox, "_LAST_WORDS_S", 0.05)
    connection = _Connection()
    connection.blocks_close = True
    try:
        async with asyncio.timeout(1):
            if slow:
                connection.may_see = False
                await _with_dropped_output(connection)
                await connection.writer_done()
            else:
                browser = await connection.accepted()
                await browser.close(4410, "revoked")
        assert connection.close_started
    finally:
        await connection.outbox.stop()
    assert not connection.pace.outboxes


async def test_a_close_that_cannot_go_out_is_no_error() -> None:
    connection = _Connection()
    connection.may_see = False
    connection.refuses_a_close = True
    await _with_dropped_output(connection)
    assert connection.outbox._writer is not None
    await connection.outbox._writer


async def test_frames_that_come_during_a_send_go_out_after_it() -> None:
    connection = _Connection()
    browser = await connection.accepted()
    first = asyncio.create_task(browser.send_text("first"))
    await asyncio.sleep(0)
    second = asyncio.create_task(browser.send_text("second"))
    await asyncio.sleep(0)
    connection.open.set()
    await asyncio.gather(first, second)
    await connection.writer_done()
    await browser.send_text("third")
    assert connection.texts == ["first", "second", "third"]
    assert connection.outbox._writer is None


async def test_one_that_took_something_meanwhile_is_reading(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(browser_outbox, "_HOLD_UP_S", 0.1)
    connection = _Connection()
    browser = await connection.accepted()
    line = "x" * (FAR_BEHIND_CHARS + 1)
    await browser.send_text("first")
    held_up = asyncio.create_task(browser.send_text(line))
    await asyncio.sleep(0.02)
    assert connection.outbox.far_behind
    assert connection.outbox.reading
    await held_up
    assert not connection.outbox.reading
    connection.open.set()
    await connection.writer_done()
    assert connection.outbox.reading
    assert connection.pace.go_on.is_set()


# -- On a real connection ------------------------------------------------------


@pytest.mark.timeout(20)
async def test_a_browser_that_does_not_read_holds_up_nobody() -> None:
    hub = TermHub(resolve_browser_role=lambda _ws, _worker_id: "viewer", worker_token=_WORKER_TOKEN)
    app = FastAPI()
    app.include_router(hub.create_router())
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        server = uvicorn.Server(uvicorn.Config(app, log_level="error"))
        serving = asyncio.create_task(server.serve(sockets=[listener]))
        while not server.started:
            await asyncio.sleep(0.01)
        as_worker = {"Authorization": f"Bearer {_WORKER_TOKEN}"}
        at = f"ws://127.0.0.1:{listener.getsockname()[1]}/ws"
        try:
            async with (
                websockets.connect(f"{at}/worker/w1/term", additional_headers=as_worker) as worker,
                websockets.connect(f"{at}/browser/w1/term", max_queue=None) as reader,
                websockets.connect(f"{at}/browser/w1/term", max_queue=1, compression=None) as sleeper,
            ):
                await worker.send(encode_control_frame({"type": "worker_hello", "input_mode": "open"}))
                await _slept_through(hub, worker, reader, sleeper)
        finally:
            server.should_exit = True
            with suppress(TimeoutError):
                await asyncio.wait_for(serving, 10)
    assert hub.browser_paces == {}


async def _slept_through(hub: TermHub, worker: Any, reader: Any, sleeper: Any) -> None:
    async def until(browser: Any, text: str) -> float:
        """How long it went without a frame until one with *text* came."""
        longest, last = 0.0, asyncio.get_running_loop().time()
        async for frame in browser:
            now = asyncio.get_running_loop().time()
            longest, last = max(longest, now - last), now
            if text in frame:
                break
        return longest

    reading = asyncio.create_task(until(reader, "the end"))
    line = "x" * 60_000
    for _ in range(400):
        await worker.send(line)
    screen = {"type": "snapshot", "screen": "the last screen", "cols": 80, "rows": 24, "cursor": {"x": 0, "y": 0}}
    await worker.send(encode_control_frame(screen))
    await worker.send("the end")
    # Well below the time after which the hub gives up a send.
    assert await reading < 2
    (outbox,) = [outbox for outbox in hub.browser_paces["w1"].outboxes if not outbox.reading]
    assert outbox._waiting.chars <= MAX_WAITING_CHARS
    # It did not miss the end when it wakes up.
    await asyncio.wait_for(until(sleeper, "the last screen"), 20)


@pytest.mark.timeout(60)
def test_the_rows_of_the_corpus() -> None:
    spec = importlib.util.spec_from_file_location("gen_slowbrowser_golden", _GENERATOR)
    assert spec is not None
    assert spec.loader is not None
    generator = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(generator)
    with asyncio.Runner(loop_factory=generator._QuickTime) as runner:
        rows = runner.run(generator.corpus())
    assert rows == json.loads(generator.OUT.read_text(encoding="utf-8"))
