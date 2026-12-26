#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a newer sign-in and the end of a tunnel's tokens do, for ``gen_withdrawn_golden.py``."""

from __future__ import annotations

import time
from typing import Any

import jwt
from starlette.testclient import TestClient

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.app import create_server_app
from provide.uterm.server.app.factory_sweeps import sweep_tunnel_tokens
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.gui_session import MemoryGraphicalSession
from provide.uterm.server.withdrawal import Visits
from provide.uterm.server.withdrawal_judge import AGENT
from provide.uterm.tunnel.token_hash import hash_token

NOW = 1_800_000_000.0
JWT_KEY = "not-a-secret-only-for-this-corpus-xx"  # pragma: allowlist secret
#: What a proxy vouches for, so that it is the role that decides.
SCOPE = {"scope": "*"}
WORKER = {"authorization": "Bearer not-a-secret-only-for-this-corpus"}


def forgotten() -> list[dict[str, Any]]:
    rows = []
    for ends_in_s in (None, 60, 0, -1, -86400):
        for agent in (None, "tunnel", "every worker"):
            tokens: dict[str, dict[str, object]] = {"s1": {"worker_token_hash": hash_token("run")}}
            if ends_in_s is not None:
                tokens["s1"]["expires_at"] = NOW + ends_in_s
            visits: Any = Visits(None)  # type: ignore[arg-type]
            visits.open("s1", "terminal", {})
            if agent == "tunnel":
                visits.open("s1", AGENT, {})
            sweep_tunnel_tokens(tokens, visits, now=NOW)
            rows.append({"expires_in_s": ends_in_s, "agent": agent, "forgotten": not tokens})
    return rows


def newer_sign_ins() -> list[dict[str, Any]]:
    first = {"issuer": "one", "tenant": "acme", "subject": "alice", "good_until": NOW}
    others: list[dict[str, Any]] = [
        {},
        {"good_until": NOW + 1},
        {"good_until": NOW - 1},
        {"good_until": None},
        {"good_until": NOW + 1, "issuer": "another"},
        {"good_until": NOW + 1, "issuer": None},
        {"good_until": NOW + 1, "tenant": "globex"},
        {"good_until": NOW + 1, "tenant": None},
        {"good_until": NOW + 1, "subject": "bob"},
        {"good_until": NOW + 1, "subject": "Alice"},
    ]
    pairs = [(first, first | other) for other in others]
    nowhere = first | {"tenant": None, "issuer": None}
    pairs += [(first | {"good_until": None}, first), (nowhere, nowhere | {"good_until": NOW + 1})]
    return [{"before": old, "newer": new, "carries": _principal(new).outlasts(_principal(old))} for old, new in pairs]


def _principal(said: dict[str, Any]) -> Principal:
    issuer = {} if said["issuer"] is None else {"iss": said["issuer"]}
    return Principal(said["subject"], tenant_id=said["tenant"], claims=issuer, signed_in_until=said["good_until"])


def _by(subject: str, ends_in_s: int, *, link: str | None = None, **more: Any) -> dict[str, Any]:
    return {"subject": subject, "role": "admin", "tenant": "acme", "ends_in_s": ends_in_s, "link": link} | more


#: What a request that uses a lease has for a body.
USES: dict[str, dict[str, Any]] = {
    "heartbeat": {"lease_s": 600},
    "send": {"keys": "x"},
    "step": {},
    "gui/click": {"x": 1, "y": 1},
    "gui/type": {"text": "x"},
    "gui/key": {"key_name": "Enter"},
    "gui/drag": {"start_x": 1, "start_y": 1, "end_x": 2, "end_y": 2},
}
READS = ("snapshot?wait_ms=50", "events", "gui/screenshot")


class _Server:
    """A server that takes a JWT, with a worker for its one session, and one lease of it."""

    def __init__(self) -> None:
        config = {
            "auth": {
                "mode": "jwt",
                "jwt_public_key_pem": JWT_KEY,
                "jwt_algorithms": ["HS256"],
                "jwt_issuer": "i",
                "jwt_audience": "a",
                "clock_skew_seconds": 0,
                "worker_bearer_token": "not-a-secret-only-for-this-corpus",
            },
            "sessions": [
                {"session_id": "s1", "visibility": "operator", "owner": "alice", "tenant_id": "acme"}
                | {"connector_type": "shell", "auto_start": False, "input_mode": "hijack"}
            ],
        }
        self._app = create_server_app(config_from_mapping(config), api_only=True)
        self._app.state.uterm_tunnel_tokens["s1"] = {"control_token_hash": hash_token("drive")}
        self._client = TestClient(self._app)
        self._now = int(time.time())
        self._lease = ""

    def run(self, name: str, *steps: tuple[str, dict[str, Any] | None]) -> dict[str, Any]:
        hello = {"type": "worker_hello", "input_mode": "hijack", "protocol_version": 1, "capabilities": {}}
        with self._client, self._client.websocket_connect("/ws/worker/s1/term", headers=WORKER) as worker:
            worker.send_text(encode_control_frame(hello))
            worker.receive_text()
            self._app.state.uterm_hub.registry.get("s1").graphical_session = MemoryGraphicalSession(9, 9)
            return {"name": name, "steps": [self._step(how, by) for how, by in steps]}

    def _step(self, how: str, by: dict[str, Any] | None) -> dict[str, Any]:
        step: dict[str, Any] = {"how": how, "by": by}
        if by is None:
            self._app.state.uterm_tunnel_tokens.clear()
            self._client.portal.call(self._app.state.uterm_visits.session_changed, "s1")
        else:
            claims = {
                "sub": by["subject"],
                "roles": [by["role"]],
                "tenant_id": by["tenant"],
                "iss": "i",
                "aud": "a",
            } | SCOPE
            token = jwt.encode(claims | {"exp": self._now + by["ends_in_s"]}, JWT_KEY, algorithm="HS256")
            headers = {"authorization": f"Bearer {token}"}
            if by["link"] is not None:
                headers["cookie"] = f"uterm_tunnel_s1={by['link']}"
            path = "acquire" if how == "acquire" else f"{self._lease}/{how}"
            body = {"acquire": {"lease_s": 600}, "gui/click with no such button": {"button": "x"}} | USES
            asks: dict[str, Any] = {"method": "GET"} if how in READS else {"method": "POST", "json": body[how]}
            path = path.removesuffix(" with no such button")
            answer = self._client.request(url=f"/worker/s1/hijack/{path}", headers=headers, **asks)
            step["status"] = answer.status_code
            if how == "acquire":
                self._lease = answer.json()["hijack_id"]
        return step | {"lasts_s": self._client.portal.call(self._lasts_s)}

    async def _lasts_s(self) -> float | None:
        """Until when the lease is good by the sign-in that it is held with; None once it has ended."""
        visits = self._app.state.uterm_visits
        leases = [visit for visit in visits.of("s1") if visit.door == "lease"]
        for lease in leases:
            await visits._look(lease, _Patience())
        if not leases or leases[0].end is not None:
            return None
        ends: float = leases[0].state["uterm_principal"].signed_in_until
        return ends - self._now


class _Patience:
    """Everybody answers here."""

    def answered(self) -> None: ...


def leases() -> list[dict[str, Any]]:
    alice, longer = _by("alice", 1000), _by("alice", 2000)
    revoke: tuple[str, None] = ("the links are revoked", None)
    return [
        _Server().run(name, ("acquire", steps[0][1]), *steps[1:])
        for name, *steps in (
            *((f"{how} with a newer sign-in", ("", alice), (how, longer)) for how in USES),
            ("reading does not use it", ("", alice), *((how, longer) for how in READS)),
            ("nor does what is refused", ("", alice), ("gui/click with no such button", longer)),
            ("an older sign-in does not shorten it", ("", alice), ("heartbeat", longer), ("send", alice)),
            ("the same person, who may no more", ("", alice), ("heartbeat", longer | {"role": "operator"})),
            ("another person", ("", alice), *((how, _by("bob", 2000)) for how in USES)),
            (
                "somebody of the same name in another tenant",
                ("", alice),
                ("heartbeat", _by("alice", 2000, tenant="globex")),
                ("heartbeat", _by("alice", 2000, tenant="globex", link="drive")),
            ),
            (
                "what was held with a link is held without it",
                ("", alice | {"link": "drive"}),
                ("heartbeat", longer),
                revoke,
            ),
            (
                "it is judged by the roles of the newer sign-in",
                ("", alice),
                ("heartbeat", longer | {"role": "operator", "link": "drive"}),
                revoke,
            ),
            (
                "it is not judged by those of an older one",
                ("", longer),
                ("heartbeat", alice | {"role": "operator", "link": "drive"}),
                revoke,
            ),
            (
                "what is held with a link ends with it",
                ("", _by("eve", 1000, tenant="globex", link="drive", role="viewer")),
                ("heartbeat", _by("eve", 2000, tenant="globex", link="drive", role="viewer")),
                revoke,
            ),
        )
    ]
