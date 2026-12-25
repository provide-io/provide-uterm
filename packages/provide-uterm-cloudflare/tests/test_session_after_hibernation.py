#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session goes on after its object slept, which it does after some ten seconds.

The sockets stay open meanwhile. The runtime that wakes knows of them only what
their attachments and the database say.
"""

from __future__ import annotations

import pytest
from cf_session_doubles import Edge, for_everybody, signed_in

SNAPSHOT = {"type": "snapshot", "screen": "the screen", "ts": 1.0}


class _Clock:
    def __init__(self, monkeypatch: pytest.MonkeyPatch) -> None:
        self.now = 1_000_000.0
        monkeypatch.setattr("time.time", lambda: self.now)
        monkeypatch.setattr("time.monotonic", lambda: self.now - 900_000.0)


async def test_input_reaches_the_worker_and_output_the_browsers() -> None:
    edge = Edge(registry=for_everybody())
    worker, browser, raw = await edge.worker(), await edge.browser(), await edge.raw()
    await edge.say(browser, {"type": "hijack_request"})
    for socket in (worker, browser, raw):
        socket.take()
    edge.wake()
    await edge.runtime.webSocketMessage(browser, "pwd\r")
    assert [frame.get("data") for frame in worker.take()] == ["pwd\r"]
    edge.wake()
    await edge.runtime.webSocketMessage(worker, "/root")
    assert [frame["data"] for frame in browser.take()] == ["/root"]
    assert raw.sent == ["/root"]
    edge.wake()
    status, session = await edge.ask("/api/sessions/s1", headers=signed_in())
    assert (status, session["connected"], session["lifecycle_state"]) == (200, True, "running")


async def test_a_worker_that_was_replaced_stays_so() -> None:
    edge = Edge()
    old = await edge.worker()
    await edge.worker()
    # The close did not get through to it.
    old.closed = None
    edge.sockets.reverse()
    runtime = edge.wake()
    assert runtime.worker_ws is not None and runtime.worker_ws is not old


async def test_a_deleted_session_takes_nobody_up() -> None:
    edge = Edge(registry=for_everybody())
    browser = await edge.browser()
    browser.lists_when_closed = True
    assert (await edge.ask("/api/sessions/s1", method="DELETE", headers=signed_in()))[0] == 200
    assert edge.wake().browser_sockets == {}


@pytest.mark.parametrize("settings", [{}, {"RESUME_ENABLED": "false"}])
async def test_a_hijack_stays_with_its_browser(settings: dict[str, str], monkeypatch: pytest.MonkeyPatch) -> None:
    """Also where its resume token ran out meanwhile, or where there is none."""
    clock = _Clock(monkeypatch)
    edge = Edge(HIJACK_LEASE_S="3600", **settings)
    worker, browser, other = await edge.worker(), await edge.browser(), await edge.browser()
    await edge.say(browser, {"type": "hijack_request"})
    worker.take(), browser.take(), other.take()
    clock.now += 1000
    edge.wake()
    await edge.say(other, {"type": "hijack_release"})
    assert other.take()[0]["message"] == "not_owner"
    await edge.say(browser, {"type": "hijack_release"})
    assert [frame["action"] for frame in worker.take()] == ["resume"]


@pytest.mark.parametrize("slept", [True, False])
async def test_a_lease_that_ran_out_lets_the_worker_go_on(slept: bool, monkeypatch: pytest.MonkeyPatch) -> None:
    clock = _Clock(monkeypatch)
    edge = Edge(HIJACK_LEASE_S="30")
    worker, browser = await edge.worker(), await edge.browser()
    await edge.say(browser, {"type": "hijack_request"})
    assert edge.alarm == (clock.now + 30) * 1000
    worker.take(), browser.take()
    clock.now += 30
    if slept:
        edge.wake()
    await edge.runtime.alarm()
    assert [frame["action"] for frame in worker.take()] == ["resume"]
    assert [(frame["type"], frame["hijacked"]) for frame in browser.take()] == [("hijack_state", False)]
    assert edge.database.execute("SELECT hijack_id FROM session_state").fetchall() == [(None,)]
    assert edge.alarm == (clock.now + 60) * 1000


async def test_an_alarm_is_set_for_what_comes_first(monkeypatch: pytest.MonkeyPatch) -> None:
    """A worker alone sets none: the object would be woken every minute for nothing."""
    clock = _Clock(monkeypatch)
    edge = Edge(HIJACK_LEASE_S="100")
    await edge.worker()
    assert edge.alarm is None
    await edge.say(await edge.browser(), {"type": "hijack_request"})
    assert edge.alarm == (clock.now + 100) * 1000
    await edge.runtime.alarm()
    assert edge.alarm == (clock.now + 60) * 1000
    clock.now += 60
    await edge.runtime.alarm()
    assert edge.alarm == (clock.now + 40) * 1000


async def test_a_heartbeat_that_comes_too_late_lets_the_worker_go_on(monkeypatch: pytest.MonkeyPatch) -> None:
    clock = _Clock(monkeypatch)
    edge = Edge(registry=for_everybody())
    worker = await edge.worker()
    _, lease = await edge.ask(
        "/worker/s1/hijack/acquire", method="POST", body={"owner": "tool", "lease_s": 30}, headers=signed_in()
    )
    worker.take()
    clock.now += 31
    status, _ = await edge.ask(
        f"/worker/s1/hijack/{lease['hijack_id']}/heartbeat", method="POST", body={}, headers=signed_in()
    )
    assert status in {404, 409}
    assert [frame["action"] for frame in worker.take()] == ["resume"]


async def test_the_alarm_knows_whose_session_it_is() -> None:
    """Also in a runtime that does not tell the object its name."""
    edge = Edge(registry=for_everybody())
    await edge.worker()
    edge.registry.data.clear()
    edge.knows_its_name = False
    await edge.wake().alarm()
    entry = edge.registry.entry("s1")
    assert entry is not None and entry["connected"] is True


async def test_a_shell_of_the_edge_starts_again() -> None:
    """What it held is gone with the runtime, and it answers nevertheless."""
    edge = Edge("ushell-1")
    browser = await edge.browser()
    browser.take()
    edge.wake()
    for _ in range(2):
        await edge.runtime.webSocketMessage(browser, "help\r")
        shown = "".join(str(frame.get("data", "")) for frame in browser.take())
        assert "help" in shown


async def test_no_token_is_kept_that_ran_out(monkeypatch: pytest.MonkeyPatch) -> None:
    """Every browser that comes gets one, and so does every one that comes back."""
    clock = _Clock(monkeypatch)
    edge = Edge()
    for _ in range(3):
        await edge.browser()
        clock.now += 301
    assert edge.rows()["resume_tokens"] == 1

    staying = await edge.browser()
    token = staying.take()[0]["resume_token"]
    await edge.browser()
    clock.now += 100
    await edge.say(await edge.browser(), {"type": "resume", "token": token})
    clock.now += 250
    assert edge.rows()["resume_tokens"] == 3
    await edge.browser()
    assert edge.rows()["resume_tokens"] == 3
