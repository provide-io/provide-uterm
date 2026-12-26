#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The shell in the place of a worker: what it shows goes where a worker's output goes, and it outlives a sleep."""

from __future__ import annotations

import asyncio
import json
from collections.abc import Callable
from typing import Any
from unittest.mock import AsyncMock

import pytest
from cf_session_doubles import Edge, for_everybody, signed_in
from cf_shell_viewer import ADMIN, SHELL, Viewer
from provide.uterm.cloudflare.do import ushell

from provide.uterm.shell import _http
from provide.uterm.shell._output import BANNER, CLEAR_SCREEN, PROMPT
from provide.uterm.shell.commands import AnimatedResult

CTRL_C = "\x03"
PATH = f"/api/sessions/{SHELL}"
TOKEN = "AKIA" + "IOSFODNN7EXAMPLE"  # what the documentation of AWS has for an example


@pytest.fixture
def edge() -> Edge:
    return Edge(SHELL, for_everybody(SHELL))


@pytest.fixture
def film(monkeypatch: pytest.MonkeyPatch) -> Callable[..., None]:
    """Have the web answer with a recording that shows these."""

    def show(*pictures: str) -> None:
        lines = [{"version": 2, "width": 4, "height": 1}, *([number / 10, "o", p] for number, p in enumerate(pictures))]
        body = "\n".join(map(json.dumps, lines)).encode()
        monkeypatch.setattr(_http, "_send", AsyncMock(return_value=_http.Answer(200, body)))

    return show


async def _until(true: Callable[[], Any]) -> None:
    async with asyncio.timeout(10):
        while not true():
            await asyncio.sleep(0.002)


def _events(edge: Edge, kind: str) -> list[dict[str, Any]]:
    events = edge.runtime.store.list_events_since(SHELL, 0)
    return [event["data"] for event in events if event["type"] == kind]


async def _told(edge: Edge, method: str = "GET", path: str = "") -> tuple[int, Any]:
    return await edge.ask(PATH + path, method=method, headers=ADMIN)


# --- what moves -------------------------------------------------------------------


async def test_a_recording_plays_and_has_the_prompt_after_it(edge: Edge, film: Any) -> None:
    film("one", "two")
    viewer = await Viewer.of(edge)
    await viewer.type("cast --fps 50 http://web.example/x\r")
    await _until(lambda: viewer.shown.endswith(f"two{PROMPT}"))
    late = await Viewer.of(edge)
    assert late.shown.startswith(CLEAR_SCREEN)
    assert viewer.shown.endswith(late.shown)


async def test_one_that_repeats_plays_until_somebody_ends_it(edge: Edge, film: Any) -> None:
    film("one", "two")
    viewer = await Viewer.of(edge)
    await viewer.type("cast --fps 50 --loop http://web.example/x\r")
    await _until(lambda: viewer.shown.count("one") > 2)
    await viewer.type(CTRL_C)
    ended = viewer.shown
    assert ended.endswith(f"^C\r\n{PROMPT}")
    await asyncio.sleep(0.1)
    assert viewer.shown == ended
    assert edge.runtime._ushell.connector._animation_task is None


async def test_nothing_is_kept_for_a_browser_that_does_not_read(film: Any) -> None:
    film("x" * 500, "y" * 500)
    edge = Edge(
        SHELL,
        BACKPRESSURE_HIGH_WATER_BYTES="4096",
        BACKPRESSURE_LOW_WATER_BYTES="1024",
        BACKPRESSURE_ACK_GRACE_S="30",
    )
    slow = await Viewer.of(edge)
    await edge.say(slow.socket, {"type": "ack", "bytes": 0})
    await slow.type("cast --fps 50 --loop http://web.example/x\r")
    await _until(lambda: edge.runtime._flow.paused)
    connector = edge.runtime._ushell.connector
    await asyncio.sleep(0.2)
    assert len(connector._pending_frames) <= 1
    sent = len(slow.socket.sent)
    await asyncio.sleep(0.2)
    assert len(slow.socket.sent) == sent
    await edge.say(slow.socket, {"type": "ack", "bytes": 1 << 30})
    await _until(lambda: len(slow.socket.sent) > sent + 5)
    await slow.type(CTRL_C)


async def test_it_ends_with_the_last_who_leaves(edge: Edge, film: Any) -> None:
    film("one")
    first, second = await Viewer.of(edge), await Viewer.of(edge)
    await first.type("cast --fps 50 --loop http://web.example/x\r")
    playing = edge.runtime._ushell.connector._animation_task
    await edge.hang_up(first.socket)
    assert (await _told(edge))[1]["connected"] is True
    await edge.hang_up(second.socket)
    await asyncio.sleep(0)
    assert playing.cancelled()
    status = (await _told(edge))[1]
    assert (status["connected"], status["lifecycle_state"]) == (False, "stopped")
    assert _events(edge, "worker_disconnected")[-1]["worker_id"] == SHELL
    assert edge.registry.entry(SHELL)["connected"] is False
    # And nothing of it is there for whoever comes next.
    assert (await Viewer.of(edge)).shown == BANNER + PROMPT


# --- where it goes ----------------------------------------------------------------


async def test_what_it_shows_is_an_event_without_its_secrets(edge: Edge) -> None:
    fired: list[dict[str, Any]] = []
    edge.runtime._spawn_webhook_delivery = fired.append  # type: ignore[method-assign]
    viewer = await Viewer.of(edge)
    await viewer.type(f"help {TOKEN}\r")
    assert TOKEN in viewer.shown
    printed = [event["data"] for event in _events(edge, "term")]
    assert printed[0] == BANNER + PROMPT
    assert "[AWS_ACCESS_KEY_REDACTED]" in "".join(printed)
    assert TOKEN not in "".join(printed)
    assert [event["data"]["data"] for event in fired if event["type"] == "term"] == printed


async def test_more_than_an_event_holds_is_several(edge: Edge, film: Any) -> None:
    long = "".join(f"{number:07}\n" for number in range(3000))
    film(long)
    viewer = await Viewer.of(edge)
    await viewer.type("cast --fps 50 http://web.example/x\r")
    await _until(lambda: viewer.shown.endswith(PROMPT) and "0002999" in viewer.shown)
    assert long in "".join(event["data"] for event in _events(edge, "term"))


async def test_it_says_what_it_makes_of_its_screen(edge: Edge) -> None:
    viewer = await Viewer.of(edge)
    await viewer.type("he")
    status, answer = await _told(edge, "POST", "/analyze")
    assert status == 200
    assert "current_line: 'he'" in answer["analysis"]


# --- its end, and its beginning ---------------------------------------------------


async def test_whoever_disconnects_it_ends_it_until_somebody_starts_it(edge: Edge) -> None:
    viewer = await Viewer.of(edge)
    assert (await _told(edge, "POST", "/disconnect"))[1]["connected"] is False
    assert viewer.shown == BANNER + PROMPT
    await viewer.type("help\r")
    assert viewer.shown == BANNER + PROMPT
    status, answer = await _told(edge, "POST", "/connect")
    assert (status, answer["connected"], answer["lifecycle_state"]) == (200, True, "running")
    assert viewer.shown == BANNER + PROMPT
    await viewer.type("help clear\r")
    assert (await _told(edge, "POST", "/connect"))[0] == 200
    assert "erase" in viewer.shown
    assert (await Viewer.of(edge)).shown == viewer.shown


async def test_a_restart_shows_everybody_another(edge: Edge) -> None:
    viewer = await Viewer.of(edge)
    await viewer.type("help clear\rhe")
    status, answer = await _told(edge, "POST", "/restart")
    assert (status, answer["connected"], answer["restarted"]) == (200, True, True)
    assert viewer.shown == BANNER + PROMPT
    await viewer.type("lp\r")
    assert "unknown command" in viewer.shown
    assert (await Viewer.of(edge)).shown == viewer.shown


async def test_there_is_none_for_nobody(edge: Edge) -> None:
    viewer = await Viewer.of(edge)
    await edge.hang_up(viewer.socket)
    assert await _told(edge, "POST", "/connect") == (409, {"error": "no_worker"})
    assert (await _told(edge, "POST", "/restart"))[1]["connected"] is False
    assert (await _told(edge, "POST", "/analyze"))[0] == 409


async def test_it_goes_with_the_session(edge: Edge, film: Any) -> None:
    film("one")
    viewer = await Viewer.of(edge)
    await viewer.type("cast --fps 50 --loop http://web.example/x\r")
    playing = edge.runtime._ushell.connector._animation_task
    assert (await _told(edge, "DELETE"))[0] == 200
    await asyncio.sleep(0.05)
    assert playing.cancelled()
    assert edge.runtime._ushell is None
    assert set(edge.rows()) <= {"runtime_activations", "session_state"}


# --- after the object slept -------------------------------------------------------


async def test_after_a_sleep_everybody_sees_the_same(edge: Edge) -> None:
    first = await Viewer.of(edge)
    await first.type("help clear\rhelp cle")
    before = first.shown
    edge.wake()
    late = await Viewer.of(edge)
    assert late.shown == before
    await late.type("ar\r")
    assert late.shown == first.shown
    assert first.shown.count("terminal screen") == 2
    assert late.shown.count(BANNER) == 1
    assert (await _told(edge))[1]["connected"] is True


@pytest.mark.parametrize("path", ["/clear", "/snapshot"])
async def test_a_request_finds_it_after_a_sleep(edge: Edge, path: str) -> None:
    first = await Viewer.of(edge)
    await first.type("help clear\r")
    before = first.shown
    edge.wake()
    status, answer = await _told(edge, "GET" if path == "/snapshot" else "POST", path)
    assert status == 200
    if path == "/snapshot":
        assert answer["snapshot"]["screen"] == before
        assert "typed" not in answer["snapshot"]
    else:
        assert first.shown.endswith(CLEAR_SCREEN + PROMPT)
        assert (await Viewer.of(edge)).shown == CLEAR_SCREEN + PROMPT


@pytest.mark.parametrize("wakes", ["a key", "a viewer", "the alarm"])
async def test_what_was_cut_off_is_followed_by_a_prompt_for_everybody(edge: Edge, film: Any, wakes: str) -> None:
    film("one", "two", "three")
    first = await Viewer.of(edge)
    await first.type("cast --fps 50 --loop http://web.example/x\r")
    await _until(lambda: first.shown.count("one") > 1)
    await edge.runtime._ushell.stop()
    await asyncio.sleep(0)
    edge.wake()
    before = len(_events(edge, "term"))
    if wakes == "a key":
        await first.type("help clear\r")
    elif wakes == "the alarm":
        await edge.runtime.alarm()
    late = await Viewer.of(edge)
    assert late.shown == first.shown
    assert f"\r\n{PROMPT}" in late.shown
    assert "--loop http" in late.shown
    assert _events(edge, "term")[before]["data"] == f"\r\n{PROMPT}"
    await late.type("help clear\r")
    assert late.shown == first.shown
    assert "terminal screen" in late.shown


async def test_a_picture_that_moves_is_not_put_away_each_time(edge: Edge, film: Any) -> None:
    film("one")
    viewer = await Viewer.of(edge)
    saved: list[Any] = []
    save = edge.runtime.store.save_snapshot
    edge.runtime.store.save_snapshot = lambda _id, snapshot: saved.append(snapshot) or save(_id, snapshot)  # type: ignore[method-assign]
    await viewer.type("cast --fps 1000 --loop http://web.example/x\r")
    await _until(lambda: viewer.shown.count("one") > 20)
    # That something goes on is known at once.
    assert [snapshot["typed"] for snapshot in saved] == [None]
    await viewer.type(CTRL_C)
    assert [snapshot["typed"] for snapshot in saved] == [None, ""]


async def test_a_line_and_what_became_of_it_are_never_both_there(edge: Edge, film: Any) -> None:
    film("one")
    viewer = await Viewer.of(edge)
    await viewer.type("cast --fps 50 --loop http://web.example/x")
    await viewer.type("\r")
    await edge.runtime._ushell.stop()
    await asyncio.sleep(0)
    edge.wake()
    # It would be run once more.
    await viewer.type("\r")
    assert edge.runtime._ushell.connector.typed == ""


async def test_a_shell_whose_people_left_while_it_slept_does_not_go_on(edge: Edge) -> None:
    viewer = await Viewer.of(edge)
    await viewer.type("help clear\r")
    viewer.socket.close(1006, "")
    assert edge.wake()._ushell is None
    assert (await Viewer.of(edge)).shown == BANNER + PROMPT


async def test_it_ends_with_the_last_who_leaves_while_it_sleeps(edge: Edge) -> None:
    viewer = await Viewer.of(edge)
    viewer.socket.close(1000, "")
    edge.wake()
    await edge.hang_up(viewer.socket)
    assert _events(edge, "worker_disconnected")[-1]["worker_id"] == SHELL
    assert edge.registry.entry(SHELL)["connected"] is False


async def test_only_an_admin_is_shown_it(edge: Edge) -> None:
    await Viewer.of(edge)
    status, _socket = await edge.knock(f"/ws/browser/{SHELL}/term", signed_in("operator"))
    assert status == 403


async def test_without_the_package_there_is_no_shell(edge: Edge, monkeypatch: pytest.MonkeyPatch) -> None:
    viewer = await Viewer.of(edge)
    with monkeypatch.context() as missing:
        missing.setattr(ushell, "_load_connector", lambda *_, **__: None)
        assert edge.wake()._ushell is None
        assert (await _told(edge, "POST", "/connect"))[0] == 409
    assert viewer.shown == BANNER + PROMPT


@pytest.mark.parametrize("answers", [lambda: ["late", PROMPT], lambda: AnimatedResult(["late"], fps=1000, loop=True)])
async def test_a_command_that_outlives_the_shell_says_nothing(edge: Edge, answers: Callable[[], Any]) -> None:
    viewer = await Viewer.of(edge)
    connector = edge.runtime._ushell.connector
    begun, ended = asyncio.Event(), asyncio.Event()

    async def dispatch(_line: str) -> Any:
        begun.set()
        await ended.wait()
        return answers()

    connector._dispatcher.dispatch = dispatch
    typing = asyncio.create_task(viewer.type("slow\r"))
    await begun.wait()
    await ushell.end_shell(edge.runtime)
    ended.set()
    await typing
    await asyncio.sleep(0.05)
    assert connector._animation_task is None
    assert "late" not in viewer.shown
