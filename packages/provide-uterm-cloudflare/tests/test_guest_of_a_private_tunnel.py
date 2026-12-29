#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever holds a link to a session may watch it, as on the hosted server.

A tunnel that somebody who signed in creates is private, and its guests have no
name that could be its owner's.
"""

from __future__ import annotations

import pytest
from cf_session_doubles import Edge, Registry, signed_in

from provide.uterm.tunnel.token_hash import hash_token

SHARE = "the-token-of-the-share-link"


def _edge(visibility: str = "private") -> Edge:
    return Edge(
        "s1",
        Registry({"s1": {"visibility": visibility, "owner": "somebody", "share_token_hash": hash_token(SHARE)}}),
    )


def _guest(token: str = SHARE, session: str = "s1") -> dict[str, str]:
    return {"cookie": f"uterm_tunnel_{session}={token}"}


@pytest.mark.parametrize("visibility", ["private", "operator", "public"])
async def test_a_guest_watches(visibility: str) -> None:
    edge = _edge(visibility)
    guest = await edge.join("/ws/browser/s1/term", _guest())
    hello = guest.take()[0]
    assert (hello["type"], hello["role"], hello["can_hijack"]) == ("hello", "viewer", False)
    status, body = await edge.ask("/api/sessions/s1", headers=_guest())
    assert (status, body["session_id"]) == (200, "s1")


async def test_a_guest_changes_nothing() -> None:
    edge = _edge()
    status, _ = await edge.ask("/api/sessions/s1", method="PATCH", body={"visibility": "public"}, headers=_guest())
    assert status == 403


@pytest.mark.parametrize("headers", [_guest("made-up"), _guest(session="s2"), {}])
async def test_nobody_else_is_a_guest(headers: dict[str, str]) -> None:
    edge = _edge()
    assert (await edge.ask("/api/sessions/s1", headers=headers))[0] == 401
    stranger = {**headers, **signed_in("viewer", "a-stranger")}
    assert (await edge.ask("/api/sessions/s1", headers=stranger))[0] == 403
