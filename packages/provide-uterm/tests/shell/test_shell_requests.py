#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What `fetch`, `render` and `cast` may ask, how long they wait and how much they read."""

from __future__ import annotations

import asyncio
import io
import json
import socket
import sys
import threading
import time
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any

import pytest
from PIL import Image

from provide.uterm.shell._http import _Sockets
from provide.uterm.shell.commands import AnimatedResult, CommandDispatcher

from .web import web_server

if TYPE_CHECKING:
    from http.server import BaseHTTPRequestHandler
    from pathlib import Path

    from .web import Web

EACH_COMMAND = pytest.mark.parametrize("command", ["fetch", "render", "cast"])
MARK = "❯"  # noqa: RUF001
RECORDING = b'{"version": 2}\n[0.0, "o", "hello"]\n[0.5, "o", "world"]\n'


async def output(line: str) -> str:
    """What *line* writes, which is no animation."""
    result = await CommandDispatcher({}).dispatch(line)
    assert isinstance(result, list), result
    return "".join(result)


def png(size: tuple[int, int] = (2, 2)) -> bytes:
    data = io.BytesIO()
    Image.new("RGB", size, (255, 0, 0)).save(data, format="PNG")
    return data.getvalue()


# ---------------------------------------------------------------------------
# Which URLs
# ---------------------------------------------------------------------------


@EACH_COMMAND
async def test_no_command_opens_a_file(command: str, tmp_path: Path) -> None:
    there = tmp_path / "secret"
    there.write_bytes(png() if command == "render" else RECORDING)

    said = {await output(f"{command} file://{path}") for path in (there, tmp_path / "missing", tmp_path)}

    assert len(said) == 1, "the answer tells which files there are"
    assert "unsupported URL scheme (use http:// or https://)" in said.pop()


@EACH_COMMAND
@pytest.mark.parametrize(
    "url", ["ftp://127.0.0.1/x", "data:,x", "FILE:///etc/passwd", "/etc/passwd", "localhost", "gopher://127.0.0.1"]
)
async def test_no_command_speaks_anything_but_http(command: str, url: str) -> None:
    assert "unsupported URL scheme (use http:// or https://)" in await output(f"{command} {url}")


@EACH_COMMAND
async def test_no_command_is_sent_to_a_file(command: str, web: Web, tmp_path: Path) -> None:
    there = tmp_path / "secret"
    there.write_bytes(png() if command == "render" else RECORDING)
    url = web.page("/moved", b"", 302, Location=there.as_uri())

    assert "unsupported URL scheme (use http:// or https://)" in await output(f"{command} {url}")


@EACH_COMMAND
async def test_a_url_without_a_host_is_refused(command: str) -> None:
    assert "invalid URL" in await output(f"{command} http:///path")


@EACH_COMMAND
async def test_a_url_with_an_impossible_port_is_refused(command: str) -> None:
    assert "invalid URL" in await output(f"{command} http://localhost:port/")


async def test_a_redirect_is_followed(web: Web) -> None:
    web.page("/there", b"arrived")
    url = web.page("/here", b"", 301, Location="there")

    assert "HTTP 200\x1b[0m\r\narrived" in await output(f"fetch {url}")


async def test_a_redirect_to_a_place_with_a_space_is_followed(web: Web) -> None:
    web.page("/over%20there", b"arrived")
    url = web.page("/here", b"", 302, Location="/over there")

    assert "arrived" in await output(f"fetch {url}")


@pytest.mark.parametrize(
    ("status", "then"),
    [(301, ("GET", b"")), (302, ("GET", b"")), (303, ("GET", b"")), (307, ("POST", b"x y")), (308, ("POST", b"x y"))],
)
async def test_a_redirect_says_whether_the_body_is_sent_again(web: Web, status: int, then: tuple[str, bytes]) -> None:
    web.page("/there", b"arrived")
    url = web.page("/here", b"", status, Location="/there")

    assert "arrived" in await output(f"fetch -X POST {url} x y")

    assert [(method, path, sent) for method, path, _agent, sent in web.asked] == [
        ("POST", "/here", b"x y"),
        (then[0], "/there", then[1]),
    ]


async def test_redirects_without_end_are_given_up(web: Web) -> None:
    url = web.page("/round", b"", 302, Location="/round")

    assert "too many redirects" in await output(f"fetch {url}")
    assert len(web.asked) == 11


async def test_a_redirect_to_nowhere_is_an_answer(web: Web) -> None:
    url = web.page("/lost", b"no address", 302)

    assert "HTTP 302\x1b[0m\r\nno address" in await output(f"fetch {url}")


# ---------------------------------------------------------------------------
# What comes back
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(("status", "color"), [(200, 32), (404, 33), (500, 31)])
async def test_fetch_shows_the_answer_of_any_status(web: Web, status: int, color: int) -> None:
    url = web.page("/page", b"two\nlines", status)

    assert (
        await output(f"fetch {url}") == f"\x1b[{color}mHTTP {status}\x1b[0m\r\ntwo\r\nlines\r\n\x1b[32m{MARK}\x1b[0m "
    )


@pytest.mark.parametrize("command", ["render", "cast"])
async def test_an_error_page_is_neither_picture_nor_recording(command: str, web: Web) -> None:
    web.page("/odd", b"", 599)

    assert "cannot fetch: HTTP Error 404: Not Found" in await output(f"{command} {web.url}/missing")
    assert "cannot fetch: HTTP Error 599\r\n" in await output(f"{command} {web.url}/odd")


@EACH_COMMAND
async def test_a_command_says_who_asks(command: str, web: Web) -> None:
    await output(f"{command} {web.url}/missing")

    assert [agent for _method, _path, agent, _sent in web.asked] == ["provide-uterm/1.0"]


async def test_fetch_refuses_a_method_that_is_none(web: Web) -> None:
    assert "invalid method: A/B" in await output(f"fetch -X a/b {web.url}/")
    assert web.asked == []


async def test_fetch_reads_no_more_than_it_shows(web: Web) -> None:
    def endless(request: BaseHTTPRequestHandler) -> None:
        request.send_response(200)
        request.end_headers()
        try:
            while True:
                request.wfile.write(b"x" * 65536)
        except OSError:
            ended.set()

    ended = threading.Event()
    web.pages["/endless"] = endless

    said = await output(f"fetch {web.url}/endless")

    assert f"\r\n{'x' * 800} …\r\n" in said
    assert await asyncio.to_thread(ended.wait, 5)


@pytest.mark.parametrize("command", ["render", "cast"])
async def test_an_answer_that_is_too_long_is_refused(command: str, web: Web, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.shell._http.MAX_DOWNLOAD_BYTES", 1 << 20)
    url = web.page("/long", b" " * ((1 << 20) + 1))

    assert "cannot fetch: longer than 1 MiB" in await output(f"{command} {url}")


async def test_an_answer_of_the_greatest_length_is_read(web: Web, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.shell._http.MAX_DOWNLOAD_BYTES", len(RECORDING))

    result = await CommandDispatcher({}).dispatch(f"cast {web.page('/exact', RECORDING)}")

    assert isinstance(result, AnimatedResult)


async def test_a_host_that_does_not_answer_is_an_error() -> None:
    with web_server() as gone:
        refused = gone.url

    assert "Connection refused" in await output(f"fetch {refused}")
    assert "cannot fetch: " in await output(f"render {refused}")
    assert "cannot fetch: " in await output(f"cast {refused}")


# ---------------------------------------------------------------------------
# How long
# ---------------------------------------------------------------------------


@EACH_COMMAND
async def test_others_are_served_while_a_command_waits(command: str, web: Web) -> None:
    body = png() if command == "render" else RECORDING
    others = threading.Event()
    served: list[bool] = []

    def after_the_others(request: BaseHTTPRequestHandler) -> None:
        served.append(others.wait(5))
        request.send_response(200)
        request.end_headers()
        request.wfile.write(body)

    web.pages["/slow"] = after_the_others

    async def other() -> None:
        while not web.asked:
            await asyncio.sleep(0.01)
        others.set()

    await asyncio.gather(CommandDispatcher({}).dispatch(f"{command} {web.url}/slow"), other())

    assert served == [True]


@EACH_COMMAND
@pytest.mark.parametrize("part", ["headers", "body"])
async def test_an_answer_byte_by_byte_has_an_end(
    command: str, part: str, web: Web, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("provide.uterm.shell._http.FETCH_TIMEOUT_S", 0.3)
    monkeypatch.setattr("provide.uterm.shell._http.MEDIA_TIMEOUT_S", 0.3)
    ended = threading.Event()

    def drip(request: BaseHTTPRequestHandler) -> None:
        request.wfile.write(b"HTTP/1.1 200 OK\r\n" + (b"X-Slow: " if part == "headers" else b"\r\n"))
        try:
            for _ in range(100):
                request.wfile.write(b"x")
                time.sleep(0.05)
        except OSError:
            ended.set()

    web.pages["/drip"] = drip
    before = time.monotonic()

    said = await output(f"{command} {web.url}/drip")

    assert "timed out" in said
    assert time.monotonic() - before < 2
    assert await asyncio.to_thread(ended.wait, 3), "the request goes on behind the answer"


async def test_a_command_that_is_ended_ends_its_request(web: Web) -> None:
    ended = threading.Event()

    def wait_for_the_end(request: BaseHTTPRequestHandler) -> None:
        if request.connection.recv(1) == b"":
            ended.set()

    web.pages["/wait"] = wait_for_the_end
    command = asyncio.create_task(CommandDispatcher({}).dispatch(f"fetch {web.url}/wait"))
    while not web.asked:
        await asyncio.sleep(0.01)

    command.cancel()
    with pytest.raises(asyncio.CancelledError):
        await command

    assert await asyncio.to_thread(ended.wait, 5)


async def test_a_connection_that_nobody_waits_for_any_more_is_closed(web: Web) -> None:
    sockets = _Sockets()
    sockets.end()
    made = socket.create_connection(("127.0.0.1", int(web.url.rpartition(":")[2])))

    with pytest.raises(TimeoutError):
        sockets.hold(made)

    assert made.fileno() == -1


async def test_https_is_spoken_where_the_url_says_so(web: Web) -> None:
    assert "SSL" in await output(f"fetch {web.url.replace('http:', 'https:')}/")
    assert web.asked == []


# ---------------------------------------------------------------------------
# In a Worker
# ---------------------------------------------------------------------------


class Worker:
    """The `js` module of a Worker, with one page that comes in parts, or one redirect to it."""

    def __init__(self, parts: list[bytes] | None, moved: str = "") -> None:
        self.parts = parts
        self.moved = moved
        self.asked: list[tuple[str, dict[str, Any]]] = []
        self.cancelled = False
        self.AbortSignal = SimpleNamespace(timeout=lambda ms: f"after {ms} ms")

    async def fetch(self, url: str, **options: Any) -> Any:
        self.asked.append((url, options))
        if self.moved and len(self.asked) == 1:
            return SimpleNamespace(status=302, headers={"location": self.moved}, body=None)
        body = None if self.parts is None else SimpleNamespace(getReader=lambda: self)
        return SimpleNamespace(status=200, headers={}, body=body)

    async def read(self) -> Any:
        assert self.parts is not None
        if not self.parts:
            return SimpleNamespace(done=True)
        part = self.parts.pop(0)
        return SimpleNamespace(done=False, value=SimpleNamespace(to_py=lambda: part))

    async def cancel(self) -> None:
        self.cancelled = True


async def test_a_worker_asks_with_its_own_fetch(monkeypatch: pytest.MonkeyPatch) -> None:
    worker = Worker([b"a", b"b"])
    monkeypatch.setitem(sys.modules, "js", worker)

    assert "HTTP 200\x1b[0m\r\nab\r\n" in await output("fetch http://host.test/x")
    assert worker.asked == [("http://host.test/x", {"method": "GET", "redirect": "manual", "signal": "after 10000 ms"})]
    assert not worker.cancelled


async def test_a_worker_sends_the_method_and_the_body(monkeypatch: pytest.MonkeyPatch) -> None:
    worker = Worker(None)
    monkeypatch.setitem(sys.modules, "js", worker)

    assert "HTTP 200\x1b[0m\r\n\r\n" in await output("fetch -X post http://host.test/x some text")
    ((_url, options),) = worker.asked
    assert (options["method"], options["body"]) == ("POST", "some text")


async def test_a_worker_is_not_sent_to_another_scheme(monkeypatch: pytest.MonkeyPatch) -> None:
    worker = Worker([b"a"], moved="ftp://host.test/x")
    monkeypatch.setitem(sys.modules, "js", worker)

    assert "unsupported URL scheme" in await output("cast http://host.test/x")
    assert len(worker.asked) == 1


async def test_a_worker_stops_reading_an_answer_that_is_too_long(monkeypatch: pytest.MonkeyPatch) -> None:
    worker = Worker([b"x" * (1 << 20), b"x", b"never read"])
    monkeypatch.setitem(sys.modules, "js", worker)
    monkeypatch.setattr("provide.uterm.shell._http.MAX_DOWNLOAD_BYTES", 1 << 20)

    assert "cannot fetch: longer than 1 MiB" in await output("cast http://host.test/x")
    assert worker.parts == [b"never read"]
    assert worker.cancelled


async def test_a_worker_works_without_threads(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setitem(sys.modules, "js", Worker([RECORDING]))
    monkeypatch.setattr("sys.platform", "emscripten")
    monkeypatch.setattr("asyncio.to_thread", None)

    assert isinstance(await CommandDispatcher({}).dispatch("cast http://host.test/x"), AnimatedResult)


# ---------------------------------------------------------------------------
# Flags
# ---------------------------------------------------------------------------

NO_SIZES = ["x", "0", "-1", "1.5", "1_0", "٣", "1001", "1000000000", "9" * 40, "nan"]
NO_SPEEDS = ["x", "0", "0.0", "-1", "nan", "inf", "-inf", "1e999", "1_0", "٣", "1000.1", "9" * 40, "."]


@pytest.mark.parametrize(
    ("command", "flag", "value"),
    [("render", flag, value) for flag in ("--cols", "--rows") for value in NO_SIZES]
    + [("render", "--rows", "501")]
    + [(command, "--fps", value) for command in ("render", "cast") for value in NO_SPEEDS],
)
async def test_a_number_that_is_none_is_an_error(command: str, flag: str, value: str, web: Web) -> None:
    said = await output(f"{command} {flag} {value} {web.url}/")

    assert said == f"\x1b[31merror:\x1b[0m invalid {flag} value: {value}\r\n\x1b[32m{MARK}\x1b[0m "
    assert web.asked == []


async def test_the_greatest_numbers_are_taken(web: Web) -> None:
    picture = await output(f"render --cols 1000 --rows 500 {web.page('/picture', png())}")
    assert picture.count("▄") == 500_000

    recording = await CommandDispatcher({}).dispatch(f"cast --fps 1000 {web.page('/recording', RECORDING)}")
    assert isinstance(recording, AnimatedResult)
    assert recording.fps == 1000


# ---------------------------------------------------------------------------
# Recordings and pictures out of measure
# ---------------------------------------------------------------------------


def recording(*events: Any, header: Any = None) -> bytes:
    lines = [header or {"version": 2}, *events]
    return "\n".join(json.dumps(line, ensure_ascii=False) for line in lines).encode()


async def cast(web: Web, body: bytes) -> list[str]:
    result = await CommandDispatcher({}).dispatch(f"cast --fps 10 {web.page('/recording', body)}")
    return result.frames if isinstance(result, AnimatedResult) else result


async def test_a_recording_without_end_is_refused(web: Web) -> None:
    said = await cast(web, recording([0, "o", "a"], [1e12, "o", "b"]))

    assert "cast file is too long (more than 1000000 frames)" in said[0]


@pytest.mark.parametrize("time_of_none", [float("nan"), float("inf"), float("-inf"), "x", None, 10**400])
async def test_an_event_at_no_time_is_skipped(web: Web, time_of_none: Any) -> None:
    frames = await cast(web, recording([0, "o", "a"], [time_of_none, "o", "never"], [0.1, "o", "b"]))

    assert frames == ["\x1b[2J\x1b[H", "a", "b"]


async def test_an_event_before_the_start_is_at_the_start(web: Web) -> None:
    frames = await cast(web, recording([-5, "o", "a"], [0.1, "o", "b"]))

    assert frames == ["\x1b[2J\x1b[H", "a", "b"]


async def test_an_event_may_hold_a_line_separator(web: Web) -> None:
    frames = await cast(web, recording([0, "o", "a\u2028b\x85c"]))

    assert frames == ["\x1b[2J\x1b[H", "a\u2028b\x85c"]


async def test_a_header_that_is_no_object_is_an_error(web: Web) -> None:
    assert "invalid cast header: header is not an object" in (await cast(web, recording(header=[2])))[0]


async def test_a_picture_that_is_faster_than_the_greatest_speed_is_slowed(web: Web, monkeypatch: Any) -> None:
    monkeypatch.setattr("provide.uterm.shell._render.image_to_ansi_frames", lambda *_a, **_k: (["a", "b"], 5000.0))

    result = await CommandDispatcher({}).dispatch(f"render {web.page('/fast', b'')}")

    assert isinstance(result, AnimatedResult)
    assert result.fps == 1000


# ---------------------------------------------------------------------------
# A command that fails
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("fault", [RuntimeError("out of paper"), SystemExit(3), ZeroDivisionError()])
async def test_a_fault_in_a_command_is_an_error_line(fault: BaseException, monkeypatch: Any) -> None:
    async def broken(_arg: str, **_options: Any) -> list[str]:
        raise fault

    monkeypatch.setattr("provide.uterm.shell.commands.dispatcher.cmd_fetch", broken)

    said = await output("fetch http://127.0.0.1/")

    text = str(fault) or type(fault).__name__
    assert said == f"\x1b[31merror:\x1b[0m fetch failed: {text}\r\n\x1b[32m{MARK}\x1b[0m "


async def test_the_end_of_the_session_is_not_a_fault(monkeypatch: Any) -> None:
    async def ended(_arg: str, **_options: Any) -> list[str]:
        raise asyncio.CancelledError

    monkeypatch.setattr("provide.uterm.shell.commands.dispatcher.cmd_fetch", ended)

    with pytest.raises(asyncio.CancelledError):
        await CommandDispatcher({}).dispatch("fetch http://127.0.0.1/")
