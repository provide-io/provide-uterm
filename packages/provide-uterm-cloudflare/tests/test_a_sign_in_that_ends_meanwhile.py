#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A token is looked at more than once in a request, and may run out in between."""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_session_doubles import Fleet, signed_in
from provide.uterm.cloudflare.auth.jwt import JwtValidationError
from provide.uterm.cloudflare.entry import auth


@pytest.fixture
def runs_out(monkeypatch: pytest.MonkeyPatch) -> None:
    """Have the token be good the first time only."""
    real, looks = auth.decode_jwt, []

    async def decode(*args: Any) -> Any:
        looks.append(args)
        if len(looks) > 1:
            raise JwtValidationError("Signature has expired")
        return await real(*args)

    monkeypatch.setattr(auth, "decode_jwt", decode)


def _fleet() -> Fleet:
    fleet = Fleet()
    fleet.registry.say("s1", owner="alice", visibility="private")
    fleet.registry.say("s2", owner="alice", visibility="public")
    return fleet


@pytest.mark.usefixtures("runs_out")
async def test_lists_what_is_public() -> None:
    answer = await _fleet().ask("/api/sessions", signed_in("viewer", "eve"))
    assert [row["session_id"] for row in json.loads(answer.body)] == ["s2"]


@pytest.mark.usefixtures("runs_out")
async def test_makes_no_shell() -> None:
    fleet = _fleet()
    assert (await fleet.ask("/api/connect", signed_in(), "POST", {"connector_type": "ushell"})).status == 403


@pytest.mark.usefixtures("runs_out")
async def test_changes_no_tokens_of_a_tunnel() -> None:
    fleet = _fleet()
    before = dict(fleet.registry.data)
    assert (await fleet.ask("/api/tunnels/s1/tokens", signed_in("viewer", "eve"), "DELETE")).status == 403
    assert (await fleet.ask("/api/tunnels/s1/tokens/rotate", signed_in("viewer", "eve"), "POST")).status == 401
    assert fleet.registry.data == before
