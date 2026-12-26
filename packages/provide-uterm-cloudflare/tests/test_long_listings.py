#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A listing goes to its end. The registry hands out a thousand keys at a time."""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import Registry, request
from provide.uterm.cloudflare.api._profiles import route_profiles
from provide.uterm.cloudflare.state.registry import list_kv_sessions

from provide.uterm.server.bridge.identity import Principal

NAMES = [f"n{number}" for number in range(5)]


@pytest.fixture(params=[2, 5, 1000])
def registry(request: pytest.FixtureRequest) -> Registry:
    found = Registry({name: {"session_id": name, "visibility": "public"} for name in NAMES})
    found.data.update({f"profile:{name}": json.dumps({"profile_id": name, "owner": "alice"}) for name in NAMES})
    found.page_size = request.param
    return found


async def test_of_sessions(registry: Registry) -> None:
    listed = await list_kv_sessions(SimpleNamespace(SESSION_REGISTRY=registry))
    assert [session["session_id"] for session in listed] == NAMES


async def test_of_profiles(registry: Registry) -> None:
    env = SimpleNamespace(SESSION_REGISTRY=registry)
    answer: Any = await route_profiles(request("/api/profiles"), env, "/api/profiles", "GET", Principal("alice"))
    assert [profile["profile_id"] for profile in json.loads(answer.body)] == NAMES
