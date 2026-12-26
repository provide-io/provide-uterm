#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``security.ushell_block_private_addresses``: where ``fetch``, ``render`` and ``cast`` of a hosted shell may go."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.models import SessionDefinition
from provide.uterm.server.ushell_web import ushell_send
from provide.uterm.shell._http import USER_AGENT, RequestError, request
from tests.helpers.loopback_proxy import Proxy, Target, listening, read_head

if TYPE_CHECKING:
    from provide.uterm.server.config_schema import ServerConfig

REFUSED = "the address is internal or cannot be found (security.ushell_block_private_addresses)"
PROMPT = "\x1b[32m❯\x1b[0m "  # noqa: RUF001  # the shell's own
CORPUS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "ushellegress_golden.json").read_text("utf-8")
)


class Page(Target):
    """Answers every request with *reply*, which says when it is over by closing."""

    def __init__(self, reply: bytes = b"HTTP/1.1 200 OK\r\n\r\nhello") -> None:
        super().__init__()
        self.reply = reply

    async def serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        head = await read_head(reader)
        length = next((int(line[15:]) for line in head.lower().split("\r\n") if line.startswith("content-length:")), 0)
        self.requests.append(head + (await reader.readexactly(length)).decode())
        writer.write(self.reply)
        await writer.drain()
        writer.close()


def _config(tmp_path: Path, **security: Any) -> ServerConfig:
    config = config_from_mapping({"auth": {"mode": "dev_token"}, "security": security})
    config.profiles.directory = tmp_path / "profiles"
    config.recording.directory = tmp_path / "recordings"
    return config


async def _typed(config: ServerConfig, line: str, **connector_config: Any) -> str:
    """What a ``ushell`` that this server hosts writes when *line* is typed."""
    config.sessions = [
        SessionDefinition(
            session_id="one", connector_type="ushell", connector_config=connector_config, auto_start=False
        )
    ]
    registry = create_server_app(config).state.uterm_registry
    connector = await registry._runtime_for(registry._sessions["one"])._start_connector()
    _echo, *frames = await connector.handle_input(f"{line}\r")
    async with asyncio.timeout(10):
        while not frames or not str(frames[-1]["data"]).endswith(PROMPT):
            frames += await connector.poll_messages()
    await connector.stop()
    return "".join(str(frame["data"]) for frame in frames)


@pytest.mark.parametrize("security", [{}, {"ushell_block_private_addresses": False}])
async def test_off_a_shell_reaches_what_the_server_does(tmp_path: Path, security: dict[str, Any]) -> None:
    page = Page()
    async with listening(page):
        shown = await _typed(_config(tmp_path, **security), f"fetch http://127.0.0.1:{page.port}/")
    assert "HTTP 200" in shown
    assert "hello" in shown


@pytest.mark.parametrize("command", ["fetch", "render", "cast"])
async def test_on_a_shell_does_not_reach_this_machine_and_goes_on(tmp_path: Path, command: str) -> None:
    page = Page()
    config = _config(tmp_path, ushell_block_private_addresses=True)
    async with listening(page):
        shown = await _typed(config, f"{command} http://127.0.0.1:{page.port}/")
    assert REFUSED in shown
    assert shown.endswith(PROMPT)
    assert page.requests == []


async def test_a_session_cannot_say_how_its_requests_are_made(tmp_path: Path) -> None:
    page = Page()
    async with listening(page):
        url = f"fetch http://127.0.0.1:{page.port}/"
        assert "hello" in await _typed(_config(tmp_path), url, send="mine")
        assert REFUSED in await _typed(_config(tmp_path, ushell_block_private_addresses=True), url, send=None)


async def test_on_with_a_proxy_the_requests_leave_through_it(tmp_path: Path) -> None:
    page = Page()
    proxy = Proxy(page)
    async with listening(page, proxy):
        config = _config(
            tmp_path, ushell_block_private_addresses=True, egress_proxy_url=f"http://127.0.0.1:{proxy.port}"
        )
        assert "hello" in await _typed(config, "fetch http://web.example/x")
        assert REFUSED in await _typed(config, f"fetch http://127.0.0.1:{page.port}/")
    [asked] = proxy.requests
    assert asked.startswith("GET http://web.example/x HTTP/1.1\r\n")


@pytest.fixture
def public_is_here(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """Names resolve to loopback, which counts as public; returns the names that were asked for."""
    asked: list[str] = []

    async def resolve(name: str) -> tuple[str, ...]:
        asked.append(name)
        return ("10.0.0.5",) if name == "inside.example" else ("127.0.0.1",)

    monkeypatch.setattr("provide.uterm.server.webhooks._resolve_host", resolve)
    monkeypatch.setattr(
        "provide.uterm.server.webhooks._address_allowed", lambda address, **_options: address == "127.0.0.1"
    )
    return asked


def _send(tmp_path: Path) -> Any:
    return ushell_send(_config(tmp_path, ushell_block_private_addresses=True).security)


async def test_a_request_goes_to_the_checked_address_as_the_shell_asked_it(
    tmp_path: Path, public_is_here: list[str]
) -> None:
    page = Page()
    async with listening(page):
        url = f"http://web.example:{page.port}/x?y=1"
        answer = await request("POST", url, body="é", max_bytes=100, timeout_s=5, send=_send(tmp_path))
    assert (answer.status, answer.body, answer.more, answer.location) == (200, b"hello", False, None)
    assert public_is_here == ["web.example"]
    head, _, body = page.requests[0].partition("\r\n\r\n")
    assert head.startswith("POST /x?y=1 HTTP/1.1\r\n")
    lines = head.lower().split("\r\n")
    assert f"host: web.example:{page.port}" in lines
    assert "accept-encoding: identity" in lines
    assert f"user-agent: {USER_AGENT}" in lines
    assert body == "é"


async def test_a_redirect_is_checked_again(tmp_path: Path, public_is_here: list[str]) -> None:
    page = Page(b"HTTP/1.1 302 Found\r\nLocation: http://inside.example/\r\nContent-Length: 0\r\n\r\n")
    async with listening(page):
        with pytest.raises(RequestError) as caught:
            await request("GET", f"http://web.example:{page.port}/", max_bytes=9, timeout_s=5, send=_send(tmp_path))
    assert str(caught.value) == REFUSED
    assert public_is_here == ["web.example", "inside.example"]
    assert len(page.requests) == 1


@pytest.mark.parametrize(("most", "body", "more"), [(4, b"hell", True), (5, b"hello", False)])
@pytest.mark.usefixtures("public_is_here")
async def test_no_more_of_a_body_is_read_than_asked_for(tmp_path: Path, most: int, body: bytes, more: bool) -> None:
    page = Page()
    async with listening(page):
        answer = await _send(tmp_path)("GET", f"http://web.example:{page.port}/", None, most, 5)
    assert (answer.body, answer.more) == (body, more)


@pytest.mark.usefixtures("public_is_here")
async def test_a_request_that_fails_is_a_line_on_the_terminal(tmp_path: Path) -> None:
    page = Page(b"this is no HTTP\r\n\r\n")
    async with listening(page):
        with pytest.raises(RequestError, match="."):
            await _send(tmp_path)("GET", f"http://web.example:{page.port}/", None, 5, 5)
    with pytest.raises(RequestError, match="."):  # nobody listens there any more
        await _send(tmp_path)("GET", f"http://web.example:{page.port}/", None, 5, 5)


@pytest.mark.parametrize(
    "row", [r for r in CORPUS["rows"] if r["block"] and r["dialled"] == []], ids=lambda row: row["name"]
)
async def test_a_refused_row_of_the_corpus_dials_nothing(
    tmp_path: Path, row: dict[str, Any], monkeypatch: pytest.MonkeyPatch
) -> None:
    async def resolve(name: str) -> tuple[str, ...]:
        if name not in CORPUS["hosts"]:
            raise OSError("no such host")
        return tuple(CORPUS["hosts"][name])

    monkeypatch.setattr("provide.uterm.server.webhooks._resolve_host", resolve)
    monkeypatch.setattr("provide.uterm.server._http.async_client", lambda **_options: pytest.fail("dialled"))
    config = _config(tmp_path, ushell_block_private_addresses=True, egress_proxy_url=row["proxy"])
    assert await _typed(config, row["line"]) == row["output"]


def test_a_value_that_is_no_boolean_is_refused() -> None:
    with pytest.raises(ValueError, match="valid boolean"):
        config_from_mapping({"security": {"ushell_block_private_addresses": "perhaps"}})
