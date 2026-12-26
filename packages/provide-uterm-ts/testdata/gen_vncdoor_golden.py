#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for who gets to a console over the VNC socket.

``WS /worker/{id}/hijack/{lease}/gui/vnc`` asks for a lease and for all that
``POST /worker/{id}/gui/attach`` asks for: the capability
``graphical.session.attach``, and ``session.control.hijack`` on the session, by
who the caller is or by a control link. A lease does not stand for the rights,
for it outlives the one that it was taken by.

There is one session, ``s1``, private and of ``alice``. Each of ``cases`` has

* ``who``: the caller's ``subject``, ``role`` and ``scopes`` (none: not narrowed), or
  null for nobody signed in, and ``link``: the tunnel link that comes along.
* ``session``: whether the server knows the session. Its worker is there either way.
* ``lease``: ``live``, ``expired``, or ``none`` where there is none under the id, and
  ``lease_of``: the subject it belongs to, of ``lease_tenant``, null for a lease
  of nobody's.
* ``session_tenant``: the session's tenant. Whoever asks is of acme.
* ``policy``: null for the server's own rules; else what a policy service (the
  webhook authorization provider) answers for each action, no to one that is not
  listed. ``error`` is a service that cannot be reached.

and what comes of it: ``dialled``, whether the console was dialled, and ``close``,
the code and reason the socket is closed with. The console cannot be reached, so
whoever is let in is closed with 1013. Nobody at all gets no socket, but the HTTP
status 401 and no reason. ``attach`` is the status of
``POST gui/attach`` by the same caller. It asks for no role and no lease, and a
tunnel link counts for nothing there: the socket's path is one of those below
``hijack/`` that a link opens, that one is not.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_vncdoor_golden.py
"""

from __future__ import annotations

import json
import os
import tempfile
import time
from dataclasses import replace
from pathlib import Path
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest import mock

if TYPE_CHECKING:
    from provide.uterm.server.authorization import AuthorizationService

OUT = Path(__file__).resolve().parent / "vncdoor_golden.json"

ATTACH, DRIVE = "graphical.session.attach", "session.control.hijack"
HIJACK_ID = "00000000-0000-0000-0000-0000000000ab"
SHARE, CONTROL = "share", "control"

ROOT = {"subject": "root", "role": "admin", "scopes": []}
ALICE = {"subject": "alice", "role": "operator", "scopes": []}
BOB = {"subject": "bob", "role": "operator", "scopes": []}
EVE = {"subject": "eve", "role": "viewer", "scopes": []}


def _case(who: dict[str, Any] | None, link: str | None = None, **more: Any) -> dict[str, Any]:
    lease_of = who["subject"] if who else None
    case = {"who": who, "link": link, "session": True, "lease": "live", "lease_of": lease_of, "policy": None}
    case |= {"session_tenant": "acme", "lease_tenant": "acme"}
    return {**case, **more}


CASES = [
    # By who the caller is and by a link.
    *(_case(who, link) for link in (None, SHARE, CONTROL) for who in (ROOT, ALICE, BOB, EVE, None)),
    # The lease.
    *(_case(ROOT, lease=lease) for lease in ("expired", "none")),
    *(_case(ROOT, lease_of=subject) for subject in ("alice", None)),
    _case(BOB, CONTROL, lease_of="alice"),
    # Scopes narrow a role, and a link does not give back what they took.
    *(_case({**ROOT, "scopes": scopes}) for scopes in ([DRIVE], [ATTACH], [ATTACH, DRIVE], ["*"])),
    *(_case({**BOB, "scopes": scopes}, CONTROL) for scopes in ([DRIVE], [ATTACH])),
    # A session that the server does not know.
    *(_case(who, link, session=False) for who, link in ((ROOT, None), (BOB, CONTROL))),
    # What is wrong first is said first.
    _case(BOB, lease="none"),
    _case(BOB, lease_of="alice"),
    _case(EVE, lease="none"),
    _case(ROOT, session=False, lease="none"),
    # What is another tenant's: the lease of somebody of that name, and the session.
    _case(ROOT, lease_tenant="globex"),
    *(
        _case(who, link, session_tenant=tenant)
        for tenant in ("globex", None)
        for who, link in ((ROOT, None), (ALICE, None), (ROOT, CONTROL), (ALICE, CONTROL), (BOB, SHARE))
    ),
    _case(ROOT, session_tenant="globex", policy={ATTACH: True, DRIVE: True}),
    # A policy service.
    *(
        _case(ROOT, policy=policy)
        for policy in (
            {ATTACH: True, DRIVE: True},
            {ATTACH: False, DRIVE: True},
            {ATTACH: True, DRIVE: False},
            {},
            "error",
        )
    ),
    _case(BOB, policy={ATTACH: True, DRIVE: True}),
    _case(BOB, CONTROL, policy={ATTACH: False, DRIVE: True}),
    _case(EVE, policy={ATTACH: True, DRIVE: True}),
]


def _policy(answers: dict[str, bool] | str) -> Any:
    """What answers for the policy service, in place of the network."""

    async def send(_method: str, _url: str, *, content: bytes, **_: Any) -> Any:
        if isinstance(answers, str):
            raise ConnectionError("no such service")
        allow = answers.get(json.loads(content)["action"], False)
        return SimpleNamespace(status_code=200, json=lambda: {"allow": allow})

    return mock.patch("provide.uterm.server._http.send_checked", send)


def _run(case: dict[str, Any], home: str) -> dict[str, Any]:
    from starlette.testclient import TestClient, WebSocketDenialResponse
    from starlette.websockets import WebSocketDisconnect

    from provide.uterm.server import create_server_app, default_server_config
    from provide.uterm.server.auth import LocalIdentityProvider
    from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
    from provide.uterm.server.bridge.models import HijackSession
    from provide.uterm.server.graphical_targets import GraphicalTargetDefinition
    from provide.uterm.server.models import SessionDefinition
    from provide.uterm.tunnel.token_hash import hash_token

    config = default_server_config()
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "w" * 40
    config.profiles.directory = Path(home) / "profiles"
    config.recording.directory = Path(home) / "recordings"
    session = SessionDefinition(
        session_id="s1", connector_type="shell", auto_start=False, owner="alice", visibility="private"
    ).model_copy(update={"tenant_id": case["session_tenant"]})
    config.sessions = [session] if case["session"] else []
    app = create_server_app(config, api_only=True)
    app.state.uterm_tunnel_tokens["s1"] = {f"{link}_token_hash": hash_token(link) for link in (SHARE, CONTROL)}
    target = GraphicalTargetDefinition(target_id="gt-mem", tenant_id="acme", protocol="memory", width=2, height=2)
    app.state.uterm_graphical_targets.add_static(target)
    hub = app.state.uterm_hub
    hub.vnc_upstream_factory = mock.AsyncMock(return_value=None)
    if case["policy"] is not None:
        policy: AuthorizationService = app.state.uterm_authz
        policy._provider = WebhookAuthorizationProvider("https://policy.example/decide")

    who, link = case["who"], case["link"]
    headers = {}
    if who is not None:
        names = {"principal": who["subject"], "role": who["role"], "tenant": "acme"}
        headers = {f"x-uterm-{name}": value for name, value in names.items()}
    if link is not None:
        headers["cookie"] = f"uterm_tunnel_s1={link}"
    signed_in = LocalIdentityProvider._principal_from_header_auth

    def narrowed(*args: Any) -> Any:
        return replace(signed_in(*args), scopes=frozenset(who["scopes"] if who else ()))

    with (
        mock.patch.object(LocalIdentityProvider, "_principal_from_header_auth", narrowed),
        _policy(case["policy"] or {}),
        TestClient(app, raise_server_exceptions=False) as client,
    ):
        assert client.portal is not None
        client.portal.call(hub.register_worker, "s1", mock.AsyncMock())
        path = f"/worker/s1/hijack/{HIJACK_ID}/gui/vnc?target_id=gt-mem"
        if case["lease"] != "none":
            now = time.monotonic()
            hub.registry.get("s1").hijack_session = HijackSession(
                hijack_id=HIJACK_ID,
                owner="page",
                acquired_by=case["lease_of"] and f"{case['lease_tenant']}/{case['lease_of']}",
                acquired_at=now - 120,
                lease_expires_at=now + (600 if case["lease"] == "live" else -60),
                last_heartbeat=now - 60,
            )
        close: list[Any] | None = None
        try:
            with client.websocket_connect(path, headers=headers) as socket:
                socket.receive_text()
        except WebSocketDenialResponse as refused:
            close = [refused.status_code, None]
        except WebSocketDisconnect as ended:
            close = [ended.code, ended.reason]
        attach = client.post("/worker/s1/gui/attach", json={"target_id": "gt-mem"}, headers=headers)
    return {**case, "dialled": hub.vnc_upstream_factory.called, "close": close, "attach": attach.status_code}


def main() -> None:
    # Nothing here may touch the token that a server of this machine's user has.
    with tempfile.TemporaryDirectory() as home:
        os.environ["UTERM_DEV_TOKEN_PATH"] = str(Path(home) / "dev_token")
        rows = [_run(case, home) for case in CASES]
    OUT.write_text(json.dumps({"cases": rows}, indent=2) + "\n")
    print(f"wrote {OUT} ({len(rows)} cases)")


if __name__ == "__main__":
    main()
