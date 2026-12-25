#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A shared link is redeemed with a request that the edge can read.

``js.Request`` is a class of JavaScript: calling it raises, and a Python dict
says nothing to it.
"""

from __future__ import annotations

import json
import logging
import sys
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

import pytest
from cf_session_doubles import ORIGIN, Edge, Registry, js_request_modules, request, signed_in
from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.entry import Default


async def _share_link(registry: Registry, namespace: Any) -> tuple[Any, str, str]:
    worker: Any = Default(
        None,
        SimpleNamespace(
            AUTH_MODE="jwt",
            JWT_JWKS_URL=JWKS_URL,
            WORKER_BEARER_TOKEN="w" * 40,
            SESSION_REGISTRY=registry,
            SESSION_RUNTIME=namespace,
        ),
    )
    made = await worker.fetch(request("/api/tunnels", method="POST", body={}, headers=signed_in("admin")))
    tunnel = json.loads(made.body)
    return worker, tunnel["tunnel_id"], tunnel["share_url"].removeprefix(ORIGIN)


async def test_a_share_link_lets_its_guest_in() -> None:
    registry = Registry()
    edges: dict[str, Edge] = {}

    def get(name: str) -> Any:
        edges.setdefault(name, Edge(name, registry))
        return edges[name].runtime

    worker, tunnel_id, link = await _share_link(registry, SimpleNamespace(idFromName=str, get=get))
    with patch.dict(sys.modules, js_request_modules()):
        opened = await worker.fetch(request(link))
        again = await worker.fetch(request(link))
    assert opened.status == 302
    assert opened.headers["Set-Cookie"].startswith(f"uterm_tunnel_{tunnel_id}=")
    assert again.status == 404


async def test_a_redemption_that_fails_is_told_to_the_operator(caplog: pytest.LogCaptureFixture) -> None:
    def broken(_name: str) -> Any:
        raise RuntimeError("no object to be had")

    worker, tunnel_id, link = await _share_link(Registry(), SimpleNamespace(idFromName=str, get=broken))
    with caplog.at_level(logging.WARNING):
        assert (await worker.fetch(request(link))).status == 404
    assert f"tunnel_id={tunnel_id}" in caplog.text
    assert link.split("invite=")[1] not in caplog.text
