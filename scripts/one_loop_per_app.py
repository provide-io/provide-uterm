#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Keep a test from serving one app on two event loops at once.

A ``TestClient`` that is not entered starts a loop of its own for every socket and
every request. The locks, events and tasks of an app belong to one loop, so two
sockets of a test, or a request while a socket is open, then fail or hang now and
then, and the app is not at fault. Entered, the client has one loop for all::

    with TestClient(app) as client, client.websocket_connect("/ws") as ws:

The ``conftest.py`` files run this file by path and use the fixture.
"""

from __future__ import annotations

import contextlib
from collections import Counter
from typing import TYPE_CHECKING, Any

import pytest
from starlette.testclient import TestClient

if TYPE_CHECKING:
    from collections.abc import Iterator


class TwoLoopsError(BaseException):
    """No ``Exception``: a test that expects its app to fail must not be content with this."""


@pytest.fixture(autouse=True)
def one_loop_per_app(monkeypatch: pytest.MonkeyPatch) -> None:
    """Have every ``TestClient`` refuse a second loop for an app that is being served."""
    loops: Counter[int] = Counter()
    enter, leave, factory = TestClient.__enter__, TestClient.__exit__, TestClient._portal_factory

    def begin(client: TestClient) -> None:
        if loops[id(client.app)]:
            raise TwoLoopsError("this app is being served on another event loop: enter one TestClient and use it")
        loops[id(client.app)] += 1

    def entered(self: TestClient) -> TestClient:
        begin(self)
        try:
            return enter(self)
        except BaseException:
            loops[id(self.app)] -= 1
            raise

    def left(self: TestClient, *args: Any) -> None:
        try:
            leave(self, *args)
        finally:
            loops[id(self.app)] -= 1

    @contextlib.contextmanager
    def one_portal(self: TestClient) -> Iterator[Any]:
        if self.portal is not None:
            yield self.portal
            return
        begin(self)
        try:
            with factory(self) as portal:
                yield portal
        finally:
            loops[id(self.app)] -= 1

    monkeypatch.setattr(TestClient, "__enter__", entered)
    monkeypatch.setattr(TestClient, "__exit__", left)
    monkeypatch.setattr(TestClient, "_portal_factory", one_portal)
