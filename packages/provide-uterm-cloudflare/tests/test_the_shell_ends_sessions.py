#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``sessions kill`` in the shell: the session's own object ends it, and the shell says what became of it."""

from __future__ import annotations

import asyncio
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, Socket, signed_in
from cf_shell_viewer import SHELL, Viewer

from provide.uterm.shell._output import PROMPT, error_msg, success_msg


class Deployment:
    """A shell, and the objects of other sessions that it reaches."""

    def __init__(self) -> None:
        self.registry = Registry()
        self.registry.say(SHELL, visibility="private", owner="carol")
        self.edge = Edge(SHELL, self.registry)
        self.others: dict[str, Edge] = {}
        self.answers: Any = None
        self.edge.runtime.env.SESSION_RUNTIME = SimpleNamespace(idFromName=lambda name: name, get=self._get)

    def session(self, name: str) -> Edge:
        return self.others.setdefault(name, Edge(name, self.registry))

    def _get(self, name: str) -> Any:
        return SimpleNamespace(fetch=self.answers or self.session(name).runtime.fetch)

    async def run(self, line: str) -> str:
        """What is said to a line, without the line."""
        viewer = await Viewer.of(self.edge)
        before = len(viewer.shown)
        await viewer.type(f"{line}\r")
        return viewer.shown[before:].partition("\r\n")[2]


@pytest.fixture
def deployment() -> Deployment:
    return Deployment()


async def _browser(edge: Edge) -> Socket:
    return await edge.join(f"/ws/browser/{edge.name}/term", signed_in("admin", "dave"))


async def test_it_ends_for_everybody(deployment: Deployment) -> None:
    deployment.registry.say("s2", visibility="public")
    browser = await _browser(deployment.session("s2"))
    assert await deployment.run("sessions kill s2") == success_msg("ended s2") + PROMPT
    assert browser.closed == (1001, "session deleted")
    assert deployment.registry.entry("s2") is None
    assert await deployment.run("sessions kill s2") == error_msg("session not found: s2") + PROMPT


async def test_one_that_only_the_registry_or_only_its_object_knows(deployment: Deployment) -> None:
    deployment.registry.say("listed", visibility="public")
    assert "ended listed" in await deployment.run("sessions kill listed")
    assert deployment.registry.entry("listed") is None
    await deployment.session("kept").worker()
    await deployment.registry.delete("session:kept")
    assert "ended kept" in await deployment.run("sessions kill kept")


async def test_one_that_never_was_leaves_nothing_behind(deployment: Deployment) -> None:
    assert await deployment.run("sessions kill none") == error_msg("session not found: none") + PROMPT
    assert deployment.session("none").rows() == {}


async def test_it_says_what_went_wrong(deployment: Deployment) -> None:
    async def refuses(_request: object) -> Any:
        return SimpleNamespace(status=503)

    deployment.registry.say("s2", visibility="public")
    deployment.answers = refuses
    assert await deployment.run("sessions kill s2") == error_msg("s2 answered 503") + PROMPT
    assert deployment.registry.entry("s2") is not None


async def test_it_may_be_its_own_end(deployment: Deployment) -> None:
    viewer = await Viewer.of(deployment.edge)
    await viewer.type(f"sessions kill {SHELL}\r")
    async with asyncio.timeout(5):
        while viewer.socket.closed is None:
            await asyncio.sleep(0.001)
    assert viewer.socket.closed == (1001, "session deleted")
    assert (await deployment.edge.ask(f"/api/sessions/{SHELL}", headers=signed_in()))[0] == 404
    assert deployment.registry.entry(SHELL) is None


async def test_a_deployment_without_a_registry(deployment: Deployment) -> None:
    del deployment.edge.runtime.env.SESSION_REGISTRY
    await deployment.session("s2").worker()
    assert "ended s2" in await deployment.run("sessions kill s2")
