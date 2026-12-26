#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A policy is asked about whoever the connection was let in as, without asking anew who that is."""

from __future__ import annotations

from pathlib import Path
from typing import Any
from unittest import mock

import pytest

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.auth_webhook import WebhookIdentityProvider
from provide.uterm.server.bridge.hub.ext import PolicyContext, PolicyDecision
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.tunnel.token_hash import hash_token

from .tenant_helpers import ALICE, WORKER_TOKEN, heard, is_type, session, shared_server, worker_of

SESSIONS = [session("s1", "public", owner="alice", tenant_id="acme", input_mode="open")]
IDP = {
    "identity_provider": "webhook",
    "webhook_idp_url": "https://idp.example/who",
    "webhook_idp_secret": "x" * 32,
    "worker_bearer_token": WORKER_TOKEN,
}


class Gate:
    """Lets everything through and remembers whom it was asked about."""

    def __init__(self) -> None:
        self.asked: list[PolicyContext] = []

    async def intercept_input(self, _data: str, context: PolicyContext) -> PolicyDecision:
        self.asked.append(context)
        return PolicyDecision(action="allow")


def _typed(client: Any, who: dict[str, str], *keys: str) -> list[PolicyContext]:
    """What the policy was told of whoever typed *keys* at the terminal of ``s1``."""
    gate = client.app.state.uterm_hub._policy_gate = Gate()
    with (
        worker_of(client, "s1") as worker,
        client.websocket_connect("/ws/browser/s1/term", headers=who) as browser,
    ):
        heard(browser, is_type("hello"))
        for key in keys:
            browser.send_text(encode_control_frame({"type": "input", "data": f"{key}\r"}))
        heard(worker, lambda frame: keys[-1] in str(frame))
    return gate.asked


def test_an_identity_provider_is_asked_once_however_much_is_typed(tmp_path: Path) -> None:
    alice = Principal(subject_id="alice", tenant_id="acme", roles=frozenset({"operator"}))
    # What it would say later is of another sign-in than the one that was let in.
    who = mock.AsyncMock(side_effect=[alice] + [None] * 20)
    with (
        mock.patch.object(WebhookIdentityProvider, "resolve_principal", who),
        shared_server(tmp_path, sessions=SESSIONS, auth=IDP) as client,
    ):
        asked = _typed(client, {"authorization": "Bearer t"}, "first", "second", "third")
    assert who.await_count == 1
    assert [(context.client_id, context.tenant_id, context.role) for context in asked] == [
        ("alice", "acme", "operator")
    ] * 3


@pytest.mark.parametrize(("own", "name"), [({}, "share:s1:operator"), (ALICE, "alice")])
def test_whoever_holds_a_link_has_a_name(tmp_path: Path, own: dict[str, str], name: str) -> None:
    with shared_server(tmp_path, sessions=SESSIONS) as client:
        client.app.state.uterm_tunnel_tokens["s1"] = {
            "tunnel_type": "terminal",
            "control_token_hash": hash_token("drive-it"),
        }
        asked = _typed(client, own | {"cookie": "uterm_tunnel_s1=drive-it"}, "typed")
    assert [context.client_id for context in asked] == [name]
