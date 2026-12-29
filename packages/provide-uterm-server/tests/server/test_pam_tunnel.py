#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The bridge from a session at the hub to a tunnel. ``test_pam_relayed_login`` has both ends real."""

from __future__ import annotations

import asyncio
from typing import Any
from unittest.mock import AsyncMock

import pytest

from provide.uterm.server import pam_tunnel
from provide.uterm.server.bridge.hub import InMemoryResumeStore, TermHub
from provide.uterm.server.bridge.hub.screen_for_one import show_those_who_wait
from provide.uterm.server.bridge.models import WorkerTermState
from provide.uterm.server.pam_tunnel import PamTunnelBridge
from provide.uterm.tunnel.protocol import CHANNEL_DATA, CHANNEL_HTTP, FLAG_EOF, TunnelFrame

CLEAR = "\x1b[H\x1b[2J"


class _Tunnel:
    """The client of a tunnel, without the network."""

    def __init__(self, url: str, *, token: str, egress_proxy_url: str | None) -> None:
        self.made = (url, token, egress_proxy_url)
        self.size: tuple[int, int] | None = None
        self.shown = ""
        self.typed: asyncio.Queue[TunnelFrame | None] = asyncio.Queue()
        self.connect = AsyncMock()
        self.closed = False

    async def open_terminal(self, *, cols: int, rows: int) -> None:
        self.size = (cols, rows)

    async def send_data(self, data: bytes) -> None:
        if self.closed:
            raise ConnectionError("closed")
        self.shown += data.decode()

    async def recv(self) -> TunnelFrame:
        frame = await self.typed.get()
        if frame is None:
            raise ConnectionError("closed")
        return frame

    async def close(self) -> None:
        self.closed = True
        self.typed.put_nowait(None)


@pytest.fixture
def hub(monkeypatch: pytest.MonkeyPatch) -> TermHub:
    monkeypatch.setattr(pam_tunnel, "TunnelClient", _Tunnel)
    hub = TermHub(resume_store=InMemoryResumeStore())
    hub.registry._workers["s1"] = WorkerTermState(worker_ws=AsyncMock())
    return hub


async def _started(hub: TermHub, *, writable: bool = True) -> tuple[PamTunnelBridge, _Tunnel]:
    bridge = PamTunnelBridge("wss://x/t", "tok", hub, "s1", writable=writable, egress_proxy_url="http://proxy")
    await bridge.start()
    tunnel: Any = bridge._tunnel
    return bridge, tunnel


async def _eventually(done: Any) -> None:
    async with asyncio.timeout(5):
        while not done():
            await asyncio.sleep(0)


def _browsers(hub: TermHub) -> list[Any]:
    state = hub.registry.get("s1")
    return [] if state is None else list(state.browsers)


async def _screen(hub: TermHub, screen: str) -> None:
    await hub.broadcast("s1", {"type": "snapshot", "screen": screen})


async def test_it_opens_a_terminal_and_asks_for_what_is_on_the_screen(hub: TermHub) -> None:
    bridge, tunnel = await _started(hub)
    tunnel.connect.assert_awaited_once()
    assert tunnel.made == ("wss://x/t", "tok", "http://proxy")
    assert tunnel.size == (80, 24)
    [browser] = _browsers(hub)
    assert browser.state.uterm_principal.subject_id == "pam-relay:s1"
    worker: Any = hub.registry._workers["s1"].worker_ws
    assert "snapshot_req" in worker.send_text.await_args.args[0]
    assert '"join:' in worker.send_text.await_args.args[0]  # nobody else is shown the answer
    await bridge.stop()


async def test_a_session_that_is_still_starting_is_not_asked(hub: TermHub) -> None:
    hub.registry._workers["s1"].worker_ws = None
    bridge, tunnel = await _started(hub)
    await _screen(hub, "ready")
    assert tunnel.shown == f"{CLEAR}ready"
    await bridge.stop()


async def test_a_session_that_tells_only_its_screen_is_drawn_every_time(hub: TermHub) -> None:
    bridge, tunnel = await _started(hub)
    await _screen(hub, "a\nb")
    await hub.broadcast("s1", {"type": "analysis", "formatted": "nothing for a terminal"})
    await _screen(hub, "a\nb\nc")
    await bridge.stop()
    assert tunnel.shown == f"{CLEAR}a\r\nb{CLEAR}a\r\nb\r\nc"


async def test_a_session_that_tells_its_output_is_drawn_once(hub: TermHub) -> None:
    bridge, tunnel = await _started(hub)
    await _screen(hub, "a")
    await hub.broadcast("s1", {"type": "term", "data": "b\r\n"})
    await _screen(hub, "ab")
    assert tunnel.shown == f"{CLEAR}ab\r\n"
    await bridge.stop()


async def test_after_output_was_dropped_the_screen_is_drawn_anew(hub: TermHub, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.server.bridge.browser_outbox.MAX_WAITING_CHARS", 8)
    bridge, tunnel = await _started(hub)
    worker: Any = hub.registry._workers["s1"].worker_ws
    await show_those_who_wait(hub, "s1", {"type": "snapshot", "screen": ""}, worker)
    taken, sent = asyncio.Event(), tunnel.send_data

    async def slowly(data: bytes) -> None:
        await taken.wait()
        await sent(data)

    monkeypatch.setattr(tunnel, "send_data", slowly)
    for text in ("first ", "second ", "third"):
        await hub.broadcast("s1", {"type": "term", "data": text})
    worker.send_text.reset_mock()
    taken.set()
    await _eventually(lambda: worker.send_text.await_count)
    await show_those_who_wait(hub, "s1", {"type": "snapshot", "screen": "all of it"}, worker)
    await _eventually(lambda: "all of it" in tunnel.shown)
    assert tunnel.shown == f"{CLEAR}first {CLEAR}all of it"
    await bridge.stop()


@pytest.mark.parametrize(("writable", "typed"), [(True, ["a", "é"]), (False, [])])
async def test_what_is_typed_over_there(
    hub: TermHub, writable: bool, typed: list[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    sent = AsyncMock()
    monkeypatch.setattr(hub, "send_worker", sent)
    bridge, tunnel = await _started(hub, writable=writable)
    sent.reset_mock()
    for frame in (
        TunnelFrame(CHANNEL_HTTP, 0, b"no"),
        TunnelFrame(CHANNEL_DATA, 0, b"a\xc3"),
        TunnelFrame(CHANNEL_DATA, 0, b"\xa9"),
        TunnelFrame(CHANNEL_DATA, FLAG_EOF, b""),
    ):
        tunnel.typed.put_nowait(frame)
    await _eventually(lambda: tunnel.closed)
    assert [(call.args[0], call.args[1]["type"], call.args[1]["data"]) for call in sent.await_args_list] == [
        ("s1", "input", text) for text in typed
    ]
    await bridge.stop()


@pytest.mark.parametrize("frame", [None, TunnelFrame(CHANNEL_DATA, FLAG_EOF, b"")])
async def test_when_the_tunnel_ends_the_session_has_a_browser_less(hub: TermHub, frame: TunnelFrame | None) -> None:
    bridge, tunnel = await _started(hub)
    tunnel.typed.put_nowait(frame)
    await _eventually(lambda: not _browsers(hub))
    assert tunnel.closed
    await bridge.stop()


async def test_when_the_hub_closes_the_browser_the_tunnel_ends(hub: TermHub) -> None:
    bridge, tunnel = await _started(hub)
    [browser] = _browsers(hub)
    await browser.close()
    assert tunnel.closed
    await _eventually(lambda: not _browsers(hub))
    await bridge.stop()


async def test_stopped_it_leaves_nothing_behind(hub: TermHub) -> None:
    bridge, tunnel = await _started(hub)
    tokens: Any = hub.resume_store
    assert len(tokens) == 0
    await bridge.stop()
    await bridge.stop()
    assert tunnel.closed
    assert (_browsers(hub), hub._ws_to_resume_token, hub._principal_browser_counts) == ([], {}, {})


async def test_a_hub_that_keeps_no_resume_tokens_does_as_well(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(pam_tunnel, "TunnelClient", _Tunnel)
    hub = TermHub()
    bridge, _tunnel = await _started(hub)
    assert len(_browsers(hub)) == 1
    await bridge.stop()


async def test_a_tunnel_that_cannot_be_had_leaves_no_browser(hub: TermHub, monkeypatch: pytest.MonkeyPatch) -> None:
    bridge = PamTunnelBridge("wss://x/t", "tok", hub, "s1", writable=True)
    monkeypatch.setattr(bridge._tunnel, "connect", AsyncMock(side_effect=OSError("refused")))
    with pytest.raises(OSError, match="refused"):
        await bridge.start()
    await bridge.stop()
    assert _browsers(hub) == []
