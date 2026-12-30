#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who is let in through a gateway, and whose connection ends, without a server around it.

A connection that does not end when it should makes a test with a real socket wait
for ever. So these run before the others when ``gateway_login`` is mutated.
"""

from __future__ import annotations

from dataclasses import replace
from typing import Any
from unittest import mock

import pytest
from starlette.requests import HTTPConnection

from provide.uterm.control.plane.ssh_key import SshKeyRecord
from provide.uterm.server import gateway_login
from provide.uterm.server.app import gateways
from provide.uterm.server.app.gateways import _knock
from provide.uterm.server.gateway_login import GatewayLogin, GatewayLogins, Knock, KnockRefusedError
from provide.uterm.server.gateway_pass import GatewayPass, PassRefusedError
from provide.uterm.server.models import AuthConfig
from provide.uterm.server.ssh_keys import SshKeys
from provide.uterm.server.withdrawal import End, Visit
from provide.uterm.server.ws_denial import WebSocketAuthDenied

from .gateway_helpers import KEYS, NOW, PUBLIC_URL, STARTED_AT, fingerprint


def _record(key: str) -> SshKeyRecord:
    return SshKeyRecord(
        fingerprint=fingerprint(key),
        public_key="",
        key_type="ssh-ed25519",
        name=key,
        subject_id="alice",
        tenant_id="acme",
        role="operator",
        created_at=NOW,
        created_by="alice",
        last_seen_at=NOW,
    )


@pytest.fixture
def audited() -> Any:
    with mock.patch.object(gateway_login, "audit_event") as audit_event:
        yield audit_event


class Logins:
    """The people with three keys, all of them inside."""

    def __init__(self) -> None:
        self.records: dict[str, SshKeyRecord | None] = {
            fingerprint(key): _record(key) for key in ("one", "two", "three")
        }
        auth = AuthConfig.model_validate({"gateways": [{"id": "office", "public_key": KEYS["office"]["public_pem"]}]})
        keys = SshKeys(None, max_idle_days=30, clock=lambda: NOW)
        self.logins = GatewayLogins(auth, PUBLIC_URL, keys, clock=lambda: STARTED_AT, session_tenant=self._tenant)
        keys.look_up_all = self._look_up_all  # type: ignore[method-assign]
        self.visits = {}
        for key, record in self.records.items():
            assert record is not None
            said = GatewayPass("office", PUBLIC_URL, int(NOW), int(NOW) + 30, "0" * 32, "open", key, "192.0.2.7", "s1")
            self.visits[key] = Visit("s1", "terminal", {})
            self.logins.opened(GatewayLogin(said, record, "operator"), self.visits[key])

    @staticmethod
    def _tenant(session_id: str) -> str | None:
        return "acme" if session_id == "s1" else None

    async def _look_up_all(self, fingerprints: set[str]) -> dict[str, SshKeyRecord | None]:
        return {name: self.records[name] for name in fingerprints}

    def change(self, key: str, **changes: Any) -> None:
        record = self.records[fingerprint(key)]
        assert record is not None
        self.records[fingerprint(key)] = replace(record, **changes)

    def ends(self) -> list[End | None]:
        return [visit.end for visit in self.visits.values()]


@pytest.mark.parametrize(
    ("changes", "reason", "told"),
    [
        (None, "unknown_key", "this SSH key was removed"),
        ({"created_at": NOW + 1}, "unknown_key", "this SSH key was removed"),
        ({"tenant_id": "globex"}, "unknown_key", "this SSH key was removed"),
        ({"subject_id": "bob"}, "unknown_key", "this SSH key was removed"),
        ({"expires_at": NOW}, "expired_key", "this SSH key has expired"),
        ({"last_seen_at": 0.0}, "idle_key", "sign in to the web page to use this SSH key again"),
        ({"role": "viewer"}, "role_changed", "your role has changed: connect again"),
        ({"role": "viewer", "expires_at": NOW}, "expired_key", "this SSH key has expired"),
        ({"role": "admin"}, None, None),
    ],
)
async def test_only_what_ended_is_ended_and_says_why(
    audited: Any, changes: dict[str, Any] | None, reason: str | None, told: str | None
) -> None:
    server = Logins()
    if changes is None:
        server.records[fingerprint("two")] = None
    else:
        server.change("two", **changes)
    await server.logins.recheck()
    assert server.ends() == [None, None if told is None else End(4403, told), None]
    if reason is None:
        audited.assert_not_called()
        return
    audited.assert_called_once_with(
        "gateway.closed",
        principal="alice",
        tenant_id="acme",
        session_id="s1",
        session_tenant_id="acme",
        source_ip="",
        detail={
            "reason": reason,
            "gateway": "office",
            "fingerprint": fingerprint("two"),
            "address": "192.0.2.7",
            "act": "open",
        },
    )


@pytest.mark.usefixtures("audited")
async def test_only_the_named_keys_are_looked_at() -> None:
    server = Logins()
    for key in ("one", "three"):
        server.change(key, role="viewer")
    await server.logins.recheck([])
    await server.logins.recheck([fingerprint("three")])
    assert [end is not None for end in server.ends()] == [False, False, True]
    await server.logins.recheck()
    assert [end is not None for end in server.ends()] == [True, False, True]


async def test_what_was_not_verified_leaves_nothing_but_the_reason(audited: Any) -> None:
    with pytest.raises(KnockRefusedError) as refused:
        await Logins().logins.admit(Knock(["UtermGateway x"], False, ("sessions", None), "192.0.2.1"))
    assert refused.value.status == 401
    audited.assert_called_once_with(
        "gateway.refused",
        principal="",
        tenant_id=None,
        session_id="",
        session_tenant_id=None,
        source_ip="192.0.2.1",
        detail={"reason": "malformed"},
    )


@pytest.mark.parametrize(("client", "peer"), [(("192.0.2.1", 5), "192.0.2.1"), (None, "")])
def test_a_knock_says_who_sent_it_if_that_is_known(client: Any, peer: str) -> None:
    scope = {"type": "http", "method": "POST", "path": "/api/gateway/key", "headers": [], "client": client}
    assert _knock(HTTPConnection(scope), ["x"]) == Knock(["x"], False, ("key", None), peer)


async def test_a_refusal_after_verification_retains_the_audit_context(audited: Any) -> None:
    logins = Logins().logins
    said = GatewayPass(
        "office", PUBLIC_URL, int(NOW), int(NOW) + 30, "0" * 32, "open", fingerprint("one"), "192.0.2.7", "s1"
    )
    refusal = PassRefusedError("expired", said)
    with mock.patch.object(logins._verifier, "verify", side_effect=refusal), pytest.raises(KnockRefusedError):
        await logins.admit(Knock([], False, ("open", "s1"), "192.0.2.1"))
    audited.assert_called_once_with(
        "gateway.refused",
        principal="",
        tenant_id=None,
        session_id="s1",
        session_tenant_id="acme",
        source_ip="192.0.2.1",
        detail={
            "reason": "expired",
            "gateway": "office",
            "fingerprint": fingerprint("one"),
            "address": "192.0.2.7",
            "act": "open",
        },
    )


async def test_no_gateway_configured_leaves_the_request_to_the_application() -> None:
    connection = HTTPConnection({"type": "http", "headers": []})
    count = mock.Mock()
    assert await gateways.admit_through_gateway(connection, None, count) is False
    count.assert_not_called()


async def test_a_websocket_refusal_records_its_status_and_metric() -> None:
    connection = HTTPConnection({"type": "websocket", "path": "/", "headers": []})
    count = mock.Mock()
    logins = mock.Mock(admit=mock.AsyncMock(side_effect=KnockRefusedError(429)))
    with (
        mock.patch("provide.uterm.server.gateway_pass.carries_pass", return_value=True),
        mock.patch.object(gateways, "_knock"),
        mock.patch.object(gateways, "logger") as logger,
        pytest.raises(WebSocketAuthDenied),
    ):
        await gateways.admit_through_gateway(connection, logins, count)
    logger.info.assert_called_once_with("gateway_login_refused status=%d", 429)
    count.assert_called_once_with("auth_failures_ws_total")
