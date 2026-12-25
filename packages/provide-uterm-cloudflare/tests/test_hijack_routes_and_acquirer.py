#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whose hijack the routes of the REST API are about.

As on the hosted server the id of a hijack is what sends, steps and reads, and
releasing takes more: whoever acquired it, or an admin of the deployment. A
guest with a control link is an admin of the one session it is for, and does
not end what somebody else holds.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, signed_in

from provide.uterm.tunnel.token_hash import hash_token

GUEST = {"cookie": "uterm_tunnel_s1=driver"}


async def _hijacked(by: dict[str, str]) -> tuple[Edge, str]:
    """A tunnel's session that is hijacked over the API. @returns it and the id."""
    entry = {"visibility": "private", "owner": "alice", "control_token_hash": hash_token("driver")}
    edge = Edge(registry=Registry({"s1": entry}))
    await edge.worker()
    status, lease = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=by)
    assert status == 200
    return edge, lease["hijack_id"]


async def _ask(edge: Edge, hijack_id: str, what: str, by: dict[str, str], **body: Any) -> tuple[int, Any]:
    method = "GET" if what in {"snapshot", "events"} else "POST"
    return await edge.ask(f"/worker/s1/hijack/{hijack_id}/{what}", method=method, body=body, headers=by)


async def test_a_guest_does_not_release_what_somebody_else_acquired() -> None:
    edge, hijack_id = await _hijacked(signed_in("admin", "alice"))
    assert await _ask(edge, hijack_id, "release", GUEST) == (403, {"error": "not_lease_owner"})
    assert edge.runtime.hijack.session is not None
    assert (await _ask(edge, hijack_id, "release", signed_in("admin", "alice")))[0] == 200


async def test_an_admin_of_the_deployment_does() -> None:
    edge, hijack_id = await _hijacked(signed_in("admin", "alice"))
    assert (await _ask(edge, hijack_id, "release", signed_in("admin", "carol")))[0] == 200


@pytest.mark.parametrize("by", [GUEST, signed_in("admin", "carol")], ids=["guest", "admin"])
async def test_what_a_guest_acquired_goes_by_its_id(by: dict[str, str]) -> None:
    edge, hijack_id = await _hijacked(GUEST)
    assert (await _ask(edge, hijack_id, "release", by))[0] == 200


@pytest.mark.parametrize("what", ["snapshot", "events"])
async def test_only_the_id_of_the_hijack_reads(what: str) -> None:
    edge, hijack_id = await _hijacked(signed_in("admin", "alice"))
    edge.runtime.last_snapshot = {"type": "snapshot", "screen": "the secret screen"}
    admin = signed_in("admin", "alice")

    assert (await _ask(edge, hijack_id, what, admin))[0] == 200
    refused = (404, {"error": "invalid or expired hijack session"})
    assert await _ask(edge, "aaaaaaaa-0000-0000-0000-000000000000", what, admin) == refused
    assert edge.runtime.hijack.session is not None
    edge.runtime.hijack.session.lease_expires_at = 0.0
    assert await _ask(edge, hijack_id, what, admin) == refused


@pytest.mark.parametrize(("what", "body"), [("step", {}), ("send", {"keys": "ls\r"})])
async def test_only_the_id_of_the_hijack_drives(what: str, body: dict[str, str]) -> None:
    edge, hijack_id = await _hijacked(signed_in("admin", "alice"))
    assert (await _ask(edge, "aaaaaaaa-0000-0000-0000-000000000000", what, GUEST, **body))[0] == 403
    assert (await _ask(edge, hijack_id, what, GUEST, **body))[0] == 200
