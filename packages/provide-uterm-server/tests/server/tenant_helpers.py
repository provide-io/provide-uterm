#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A server that two tenants share, and people of the same name in both."""

from __future__ import annotations

from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

from starlette.testclient import TestClient

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping

WORKER_TOKEN = "test-bearer-token-32-chars-long-x"
#: No session has this id.
NOWHERE = "nowhere"


def person(subject: str, role: str = "operator", tenant: str | None = "acme") -> dict[str, str]:
    """The headers of somebody who signed in at the proxy in front of the server."""
    headers = {"x-uterm-principal": subject, "x-uterm-role": role}
    return headers if tenant is None else headers | {"x-uterm-tenant": tenant}


ALICE = person("alice")
BOSS = person("boss", "admin")
NAMESAKE = person("alice", tenant="globex")
OTHER_BOSS = person("boss", "admin", "globex")
NO_TENANT = person("alice", tenant=None)
ROOT = person("root", "admin", None)
#: Nobody of these is of the tenant acme, and none administers the server.
OUTSIDERS = {"namesake": NAMESAKE, "other boss": OTHER_BOSS, "no tenant": NO_TENANT}


def session(session_id: str, visibility: str = "private", **settings: Any) -> dict[str, Any]:
    return {
        "session_id": session_id,
        "connector_type": "shell",
        "visibility": visibility,
        "auto_start": False,
        **settings,
    }


SESSIONS = [
    session("acmes", presence=True, owner="alice", tenant_id="acme"),
    session("acmes-operators", "operator", owner="alice", tenant_id="acme"),
    session("acmes-public", "public", presence=True, owner="alice", tenant_id="acme"),
    session("nobodys", owner="alice"),
    session("nobodys-operators", "operator"),
]


@contextmanager
def shared_server(at: Path, **config: Any) -> Iterator[TestClient]:
    """The server; no session of it runs anything."""
    settings = {
        "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": WORKER_TOKEN},
        "sessions": SESSIONS,
        "profiles": {"directory": str(at / "profiles")},
        "recording": {"directory": str(at / "recordings")},
        "session_persistence": {"previous_keep_days": 7, "state_dir": str(at / "capture")},
    } | config
    runtime = "provide.uterm.server.runtime.HostedSessionRuntime"
    with mock.patch(f"{runtime}.start", mock.AsyncMock()), mock.patch(f"{runtime}.restart", mock.AsyncMock()):
        app = create_server_app(config_from_mapping(settings), api_only=True)
        client = TestClient(app, raise_server_exceptions=False)
        # The suite signs every client in as an admin (``conftest_part1.py``).
        client.headers.clear()
        with client:
            yield client


@contextmanager
def worker_of(client: TestClient, session_id: str, input_mode: str = "open") -> Iterator[Any]:
    """Whoever runs the session: what is typed into it comes out here."""
    headers = {"authorization": f"Bearer {WORKER_TOKEN}"}
    with client.websocket_connect(f"/ws/worker/{session_id}/term", headers=headers) as worker:
        worker.send_text(encode_control_frame({"type": "worker_hello", "input_mode": input_mode}))
        yield worker


def heard(ws: Any, until: Callable[[Any], bool], most: int = 40) -> list[Any]:
    """What *ws* got, up to the first frame that *until* holds for, which has to come."""
    decoder = ControlFrameDecoder()
    frames: list[Any] = []
    for _ in range(most):
        for event in decoder.feed(ws.receive_text()):
            frames.append(getattr(event, "control", None) or event.data)
            if until(frames[-1]):
                return frames
    raise AssertionError(f"it did not come: {frames}")


def is_type(kind: str) -> Callable[[Any], bool]:
    return lambda frame: isinstance(frame, dict) and frame.get("type") == kind


def authz_in_tenant() -> mock.MagicMock:
    """A double of the authorizer, for which whoever asks is of the tenant of what they ask about, and may run programs."""
    double = mock.MagicMock(name="authz")
    double.belongs = double.can_know_of = double.reaches = mock.AsyncMock(return_value=True)
    double.can_run_programs = mock.AsyncMock(return_value=True)
    return double
