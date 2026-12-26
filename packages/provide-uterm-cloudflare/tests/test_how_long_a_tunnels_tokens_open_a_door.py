#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Until when a tunnel's tokens let somebody in, and from where: the agent's like a guest's.

``tunnelinvites_golden.json`` has it under ``doors``, as the hosted server says.
"""

from __future__ import annotations

import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Registry, bearer, request, signed_in
from provide.uterm.cloudflare.api._tunnel_api import handle_tunnel_rotate_tokens
from provide.uterm.cloudflare.do.session_runtime import auth

from provide.uterm.tunnel.token_hash import hash_token

CORPUS: list[dict[str, Any]] = json.loads(
    (Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "tunnelinvites_golden.json").read_text("utf-8")
)["doors"]
KINDS = ("worker", "share", "control")
HERE, ELSEWHERE = {"CF-Connecting-IP": "203.0.113.7"}, {"CF-Connecting-IP": "198.51.100.9"}


def _tunnel(stored: dict[str, Any], *, ip_binding: bool) -> Edge:
    digests = {f"{kind}_token_hash": hash_token(kind) for kind in KINDS}
    entry = {"session_id": "s1", "visibility": "private", "owner": "alice", **digests, **stored}
    return Edge(registry=Registry({"s1": entry}), TUNNEL_IP_BINDING="true" if ip_binding else "false")


async def _status(edge: Edge, kind: str, address: dict[str, str]) -> int:
    if kind in ("share", "control"):
        headers = {"cookie": f"uterm_tunnel_s1={kind}"}
        return (await edge.knock("/ws/browser/s1/term", {**headers, **address}))[0]
    token = WORKER_BEARER if kind == "global" else kind
    return (await edge.knock("/tunnel/s1", {**bearer(token), **address}))[0]


@pytest.mark.parametrize("row", CORPUS, ids=lambda row: row["name"])
async def test_a_token_opens_the_door_when_it_does_on_the_hosted_server(
    row: dict[str, Any], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(auth, "time", SimpleNamespace(time=lambda: row["now"]))
    address = {} if row["address"] is None else {"CF-Connecting-IP": row["address"]}
    got = {}
    for kind in row["let_in"]:
        status = await _status(_tunnel(row["stored"], ip_binding=row["ip_binding"]), kind, address)
        got[kind] = status == 101
        assert status in (101, 403 if kind == "worker" else 401)
    assert got == row["let_in"]


@pytest.mark.parametrize("path", ["/ws/worker/s1/term", "/ws/raw/s1/term"])
@pytest.mark.parametrize(("expires_at", "status"), [(1.0, 403), (None, 101)])
async def test_the_agents_token_is_judged_alike_wherever_it_is_taken(
    path: str, expires_at: float | None, status: int
) -> None:
    edge = _tunnel({"expires_at": expires_at}, ip_binding=False)
    assert (await edge.knock(path, bearer("worker")))[0] == status


async def test_other_tokens_are_for_the_address_that_asked_for_them() -> None:
    edge = _tunnel({"expires_at": None, "issued_ip": HERE["CF-Connecting-IP"]}, ip_binding=True)
    env = SimpleNamespace(SESSION_REGISTRY=edge.registry)
    asked = request("/api/tunnels/s1/tokens/rotate", method="POST", headers={**signed_in(), **ELSEWHERE})
    answer: Any = await handle_tunnel_rotate_tokens(asked, env, "s1")
    token = bearer(json.loads(answer.body)["worker_token"])
    edge.wake()
    assert (await edge.knock("/tunnel/s1", {**token, **HERE}))[0] == 403
    assert (await edge.knock("/tunnel/s1", {**token, **ELSEWHERE}))[0] == 101
