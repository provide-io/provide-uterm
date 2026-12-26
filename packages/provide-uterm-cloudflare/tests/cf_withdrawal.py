#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session whose links and whose people come and go, on a clock that a test sets."""

from __future__ import annotations

import json
import sys
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, Socket, bearer, request
from cf_tokens import signed
from provide.uterm.cloudflare.do.session_runtime import runtime

from provide.uterm.tunnel.token_hash import hash_token

CORPUS: dict[str, Any] = json.loads(
    (Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "withdrawn_golden.json").read_text("utf-8")
)
#: How long the sign-in of somebody lasts here, and the links of a session.
SIGNED_IN_S, LINKS_LAST_S = 1_000, 45
#: How much later than its ``exp`` the Worker still takes a token.
SKEW_S = 30
TOKENS = {"watch": "the-token-to-watch", "drive": "the-token-to-drive"}


class Clock:
    """Both clocks of the Worker, which go on only when they are told to. Those of the event loop go on."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch) -> None:
        # A real moment, for the library that reads a token has a clock of its own.
        self.now = self.started = float(int(time.time()))
        self._monotonic = 5_000.0
        clocks = SimpleNamespace(time=lambda: self.now, monotonic=lambda: self._monotonic, time_ns=time.time_ns)
        for name, module in list(sys.modules.items()):
            if name.startswith("provide.uterm.") and getattr(module, "time", None) is time:
                monkeypatch.setattr(module, "time", clocks)
        monkeypatch.setattr(runtime, "monotonic", clocks.monotonic)

    def wait(self, seconds: float) -> None:
        self.now += seconds
        self._monotonic += seconds


def ending(name: str) -> tuple[int, str]:
    end = CORPUS["ends"][name]
    return end["code"], end["reason"]


def links(**more: Any) -> dict[str, Any]:
    return {
        "share_token_hash": hash_token(TOKENS["watch"]),
        "control_token_hash": hash_token(TOKENS["drive"]),
        **more,
    }


def session(clock: Clock, name: str = "of the operators", **more: Any) -> Edge:
    """A session of alice's with its links."""
    entry = CORPUS["sessions"][name] | links(expires_at=clock.now + LINKS_LAST_S) | more
    return Edge(registry=Registry({"s1": entry}), JWT_CLOCK_SKEW_SECONDS=str(SKEW_S))


def sign_in(clock: Clock, subject: str, role: str, tenant: str | None, ends_in_s: float) -> dict[str, str]:
    of = {} if tenant is None else {"tenant_id": tenant}
    return bearer(signed({"sub": subject, "roles": [role], "exp": clock.now + ends_in_s - SKEW_S, **of}))


def shown(clock: Clock, who: str, link: str | None = None) -> dict[str, str]:
    """What somebody of the corpus shows, who signed in just now or came with a link, or both."""
    person = CORPUS["people"][who]
    own = (
        {}
        if person["subject"] == "anonymous"
        else sign_in(clock, person["subject"], person["role"], person["tenant"], SIGNED_IN_S)
    )
    return own if link is None else {"cookie": f"uterm_tunnel_s1={TOKENS[link]}", **own}


async def come(edge: Edge, clock: Clock, who: str, link: str | None = None) -> Socket:
    return await edge.join("/ws/browser/s1/term", shown(clock, who, link))


async def change_links(edge: Edge, clock: Clock) -> None:
    """Tell the object, as the Worker does, that the tokens are about to be others or none."""
    told = request(
        "/_internal/tunnel-invite/s1/credentials",
        method="POST",
        body={"credentials_at": clock.now},
        headers={"X-Provide-Uterm-Internal": "worker-invite-redemption-v1"},
    )
    assert (await edge.runtime.fetch(told)).status == 200


async def ring_in_time(edge: Edge, clock: Clock) -> None:
    """Have the alarm go off that is set, at the moment that it is set to."""
    assert edge.alarm is not None
    clock.wait(max(0.0, edge.alarm / 1000 - clock.now))
    edge.alarm = None
    await edge.runtime.alarm()


async def is_held(edge: Edge, clock: Clock) -> bool:
    _, record = await edge.ask("/api/sessions/s1", headers=shown(clock, "the system's admin"))
    return bool(record["hijacked"])


def fates(sockets: dict[str, Socket]) -> dict[str, Any]:
    return {name: "stays" if socket.closed is None else socket.closed for name, socket in sockets.items()}
