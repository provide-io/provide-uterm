#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A profile that cannot be read takes nobody else's away."""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import Registry, request
from provide.uterm.cloudflare.api._profiles import route_profiles

from provide.uterm.server.bridge.identity import Principal

BROKEN = ["{", "[]", "7", "null", '"text"']


async def _ask(entry: str, path: str, method: str = "GET") -> tuple[int, Any]:
    registry = Registry()
    registry.data["profile:good"] = json.dumps({"profile_id": "good", "owner": "alice"})
    registry.data["profile:bad"] = entry
    env = SimpleNamespace(SESSION_REGISTRY=registry)
    answer: Any = await route_profiles(request(path, method=method, body={}), env, path, method, Principal("alice"))
    return answer.status, json.loads(answer.body)


@pytest.mark.parametrize("entry", BROKEN)
async def test_the_others_are_listed(entry: str) -> None:
    assert await _ask(entry, "/api/profiles") == (200, [{"profile_id": "good", "owner": "alice"}])


@pytest.mark.parametrize("entry", BROKEN)
@pytest.mark.parametrize(("method", "suffix"), [("GET", ""), ("PUT", ""), ("DELETE", ""), ("POST", "/connect")])
async def test_it_is_not_known(entry: str, method: str, suffix: str) -> None:
    assert await _ask(entry, f"/api/profiles/bad{suffix}", method) == (404, {"detail": "unknown profile: bad"})
