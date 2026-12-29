#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever may not have a socket is told so in the answer to the handshake, by a real server.

One that is opened and closed again looks, to anything that stops at the
handshake, as if they had been let in. See ``docs/decisions/ard-websocket-auth-refusal.md``.
"""

from __future__ import annotations

import json
import logging
import time
from collections.abc import Iterator
from typing import Any

import pytest
import uvicorn
from websockets.exceptions import InvalidStatus
from websockets.sync.client import connect

from .tenant_helpers import NOWHERE, WORKER_TOKEN, person, shared_server

#: Made here: a ``TestClient`` adds headers of its handshake to those that it is given.
_ALICE = person("alice")
_OTHER_BOSS = person("boss", "admin", "globex")
_HOLDS_ANOTHER = {"Authorization": "Bearer " + "x" * 40}
_NOT_YOURS = (403, {"detail": "insufficient privileges"})
_NO_WORKER = (401, {"detail": "authentication required"})


@pytest.fixture(scope="module")
def served(tmp_path_factory: pytest.TempPathFactory) -> Iterator[tuple[Any, str]]:
    with shared_server(tmp_path_factory.mktemp("server")) as client:
        app = client.app
        # Its lifespan is the client's.
        server = uvicorn.Server(uvicorn.Config(app, port=0, log_level="error", lifespan="off"))
        serving = client.portal.start_task_soon(server.serve)
        deadline = time.monotonic() + 30
        while not server.started and time.monotonic() < deadline:
            time.sleep(0.01)
        port = server.servers[0].sockets[0].getsockname()[1]
        yield app, f"ws://127.0.0.1:{port}"
        server.should_exit = True
        serving.result(timeout=30)


def _refusal(url: str, headers: dict[str, str]) -> tuple[int, Any]:
    with pytest.raises(InvalidStatus) as refused, connect(url, additional_headers=headers):
        pass
    return refused.value.response.status_code, json.loads(refused.value.response.body or b"null")


@pytest.mark.parametrize("session_id", ["acmes", NOWHERE])
def test_a_terminal_that_is_not_for_them(served: tuple[Any, str], session_id: str) -> None:
    """Which of the two it is, that it is another's or that there is none, is not said."""
    assert _refusal(f"{served[1]}/ws/browser/{session_id}/term", _OTHER_BOSS) == _NOT_YOURS


def test_a_terminal_of_which_nobody_can_say_whose_it_is(
    served: tuple[Any, str], monkeypatch: pytest.MonkeyPatch
) -> None:
    """That may be another by the next time, so it is no 403, after which nobody would ask again."""

    async def away(*_: Any) -> str:
        raise RuntimeError("the policy service does not answer")

    monkeypatch.setattr(served[0].state.uterm_hub, "_resolve_browser_role", away)
    assert _refusal(f"{served[1]}/ws/browser/acmes/term", _ALICE) == (503, {"detail": "browser role resolution failed"})


@pytest.mark.parametrize("path", ["/ws/worker/acmes/term", "/tunnel/acmes"])
@pytest.mark.parametrize("brought", [{}, _HOLDS_ANOTHER], ids=["no token", "another token"])
def test_a_person_is_no_worker(served: tuple[Any, str], path: str, brought: dict[str, str]) -> None:
    assert _refusal(served[1] + path, _ALICE | brought) == _NO_WORKER


def test_whoever_may_is_let_in(served: tuple[Any, str]) -> None:
    worker = {"Authorization": f"Bearer {WORKER_TOKEN}"}
    for path, headers in (
        ("/ws/browser/acmes/term", _ALICE),
        ("/ws/worker/acmes/term", worker),
        ("/tunnel/w2", worker),
    ):
        with connect(served[1] + path, additional_headers=headers) as socket:
            assert socket.response is not None
            assert socket.response.status_code == 101


def test_a_refusal_is_no_error_of_the_server(served: tuple[Any, str], caplog: pytest.LogCaptureFixture) -> None:
    with caplog.at_level(logging.ERROR, logger="uvicorn.error"):
        _refusal(f"{served[1]}/ws/browser/acmes/term", _OTHER_BOSS)
        _refusal(f"{served[1]}/tunnel/acmes", _ALICE)
    assert caplog.records == []
