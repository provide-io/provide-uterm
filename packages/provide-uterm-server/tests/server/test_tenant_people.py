#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Sessions belong to a tenant, however somebody signed in, and whatever a policy engine says."""

from __future__ import annotations

import asyncio
import time
from pathlib import Path
from typing import Any
from unittest import mock

import jwt
import pytest
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from pydantic import ValidationError
from starlette.testclient import WebSocketDenialResponse

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.pty.pam_listener import PamEvent
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.bridge.identity import Principal, only_watches
from provide.uterm.server.capture_state import CaptureStateStore
from provide.uterm.server.config_schema_session import SessionDefinition
from provide.uterm.server.models import PamConfig
from provide.uterm.server.pam_integration import _on_open
from provide.uterm.server.profiles import ConnectionProfile

from .gateway_helpers import Server
from .previous_sessions_helpers import capture_definition, end_session
from .tenant_helpers import (
    ALICE,
    BOSS,
    NAMESAKE,
    NO_TENANT,
    NOWHERE,
    OTHER_BOSS,
    ROOT,
    SESSIONS,
    WORKER_TOKEN,
    heard,
    is_type,
    person,
    shared_server,
)

# -- how somebody signed in --------------------------------------------------


def test_the_tenant_of_a_token_decides(tmp_path: Path) -> None:
    key = rsa.generate_private_key(65537, 2048)
    said = {"iss": "provide-uterm", "aud": "provide-uterm-server", "iat": int(time.time()), "exp": time.time() + 600}

    def token(role: str = "operator", **claims: Any) -> dict[str, str]:
        signed = jwt.encode(said | {"sub": "alice", "roles": [role]} | claims, key, algorithm="RS256")
        return {"authorization": f"Bearer {signed}"}

    auth = {
        "mode": "jwt",
        "jwt_public_key_pem": key.public_key().public_bytes(Encoding.PEM, PublicFormat.SubjectPublicKeyInfo).decode(),
        "jwt_algorithms": ["RS256"],
        "worker_bearer_token": WORKER_TOKEN,
    }
    with shared_server(tmp_path, auth=auth) as client:
        own, other, none = token(tenant_id="acme"), token(tenant_id="globex"), token()
        for session_id, answers in {"acmes": (200, 404, 404), "nobodys": (404, 404, 200)}.items():
            at = f"/api/sessions/{session_id}"
            assert tuple(client.get(at, headers=who).status_code for who in (own, other, none)) == answers
        assert client.get("/api/sessions/acmes", headers=token("admin", tenant_id="globex")).status_code == 404
        assert client.get("/api/sessions/acmes", headers=token("admin")).status_code == 200
        # A share made by whoever embeds the terminal names its session, and no tenant.
        shared = token("viewer", sub="share:acmes:blackbetty:1")
        assert client.get("/api/sessions/acmes", headers=shared).status_code == 200
        assert client.get("/api/sessions/acmes-operators", headers=shared).status_code == 404


@pytest.mark.parametrize(
    ("tenant", "roles"),
    [
        ("acme", {"acmes": "operator", "acmes-operators": "operator", "acmes-public": "operator"}),
        ("globex", {"acmes-public": "viewer"}),
        (None, {"acmes-public": "viewer", "nobodys": "operator", "nobodys-operators": "operator"}),
    ],
)
def test_an_ssh_key_opens_what_is_of_its_persons_tenant(tenant: str | None, roles: dict[str, str]) -> None:
    with Server(sessions=SESSIONS) as server:
        assert server.add_key(person("alice", tenant=tenant)).status_code == 200
        assert sorted(one["session_id"] for one in server.sessions().json()["sessions"]) == list(roles)
        for session_id in [one["session_id"] for one in SESSIONS] + [NOWHERE]:
            if session_id not in roles:
                with pytest.raises(WebSocketDenialResponse) as refused:
                    server.open(session_id).__enter__()
                assert (refused.value.status_code, refused.value.json()) == (403, {"detail": "insufficient privileges"})
                continue
            with server.open(session_id) as socket:
                assert heard(socket, is_type("hello"))[-1]["role"] == roles[session_id]


# -- what a policy engine says -------------------------------------------------


class SaysYes:
    """A policy engine that lets everybody do everything, and administers nobody."""

    admins: tuple[str, ...] = ()

    async def capabilities_for(self, principal: Principal) -> frozenset[Any]:
        return frozenset()

    async def is_admin(self, principal: Principal) -> bool:
        return principal.subject_id in self.admins

    async def yes(self, *_: Any) -> bool:
        return True

    has_capability = can_read_session = can_read_recording = can_mutate_session = is_owner = yes
    can_read_profile = can_mutate_profile = yes

    async def resolve_browser_role(self, *_: Any) -> str:
        return "admin"


def _definition(tenant: str | None = "acme", visibility: str = "private") -> SessionDefinition:
    return SessionDefinition(
        session_id="s", display_name="s", connector_type="shell", visibility=visibility, owner="alice", tenant_id=tenant
    )


def _profile(tenant: str | None = "acme") -> ConnectionProfile:
    return ConnectionProfile(
        profile_id="p", owner="alice", tenant_id=tenant, name="p", connector_type="ssh", created_at=0.0, updated_at=0.0
    )


async def _answers(az: AuthorizationService, who: Principal, session: SessionDefinition) -> dict[str, Any]:
    profile = _profile(session.tenant_id)
    return {
        "knows": await az.can_know_of(who, session),
        "reads": await az.can_read_session(who, session),
        "recording": await az.can_read_recording(who, session),
        "mutates": await az.can_mutate_session(who, session, "session.control.update"),
        "owns": await az.is_owner(who, session),
        "profile": await az.can_read_profile(who, profile),
        "changes profile": await az.can_mutate_profile(who, profile),
        "role": await az.resolve_browser_role(who, session),
    }


_NOTHING = dict.fromkeys(("knows", "reads", "recording", "mutates", "owns", "profile", "changes profile"), False) | {
    "role": "viewer"
}


async def test_no_policy_lets_anybody_into_another_tenant() -> None:
    az = AuthorizationService(_provider=SaysYes())  # type: ignore[arg-type]
    everything = dict.fromkeys(_NOTHING, True) | {"role": "admin"}
    for tenant in ("globex", None):
        outsider = Principal("alice", tenant_id=tenant)
        assert await _answers(az, outsider, _definition()) == _NOTHING
        watching = _NOTHING | {"knows": True, "reads": True}
        assert await _answers(az, outsider, _definition(visibility="public")) == watching
    assert await _answers(az, Principal("alice", tenant_id="acme"), _definition()) == everything
    assert await _answers(az, Principal("alice", tenant_id="acme"), _definition(None)) == _NOTHING
    assert await _answers(az, Principal("alice"), _definition(None)) == everything


async def test_the_policy_says_who_administers_the_server_but_not_who_does_a_tenant() -> None:
    provider = SaysYes()
    provider.admins = ("root",)
    az = AuthorizationService(_provider=provider)  # type: ignore[arg-type]
    assert await az.belongs(Principal("root"), _definition())
    assert await az.belongs(Principal("root"), _profile())
    assert not await az.belongs(Principal("root", tenant_id="globex"), _definition())
    # The role alone is not enough where somebody else decides.
    assert not await az.belongs(Principal("boss", roles=frozenset({"admin"})), _definition())


async def test_a_grant_for_one_session_reaches_that_one_in_any_tenant() -> None:
    az = AuthorizationService()
    grants = [
        Principal("share:s:operator", roles=frozenset({"admin"}), admin_session_scope="s"),
        Principal("share:s:viewer", roles=frozenset({"viewer"}), tunnel_share=True),
        Principal("somebody", roles=frozenset({"admin"}), admin_session_scope="s"),
    ]
    other = _definition().model_copy(update={"session_id": "s2"})
    for grant in grants:
        assert await az.belongs(grant, _definition())
        assert not await az.belongs(grant, other)
        assert not await az.belongs(grant, _profile())
        assert await az.reaches(Principal("eve", tenant_id="globex", link=grant), _definition())
        assert not await az.reaches(Principal("eve", tenant_id="globex", link=grant), other)
    # One that says which tenant it is of is good for that tenant.
    assert not await az.belongs(Principal("share:s:viewer", tenant_id="globex"), _definition())


def test_a_browser_that_nobody_judged_is_no_watcher_from_outside() -> None:
    assert not only_watches(object())


def test_a_namesake_from_elsewhere_is_somebody_else_in_a_session(tmp_path: Path) -> None:
    """Whoever runs the server had the name of the owner, and was the owner among the people in the session."""
    root = person("alice", "admin", None)
    with (
        shared_server(tmp_path) as client,
        client.websocket_connect("/ws/browser/acmes/term", headers=person("alice", "admin")) as alice,
        client.websocket_connect("/ws/browser/acmes/term", headers=root) as admin,
    ):
        users = heard(admin, is_type("presence_sync"))[-1]["users"]
        assert [(user["user_id"], user["name"]) for user in users] == [("acme/alice", "alice"), ("/alice", "alice")]
        alice.send_text(encode_control_frame({"type": "control_request"}))
        assert heard(admin, is_type("control_transfer"))[-1]["to_user_id"] == "acme/alice"


def test_every_tab_is_told_which_of_the_people_it_is(tmp_path: Path) -> None:
    """The second tab of somebody is no newcomer, so the last of the list is somebody else."""

    def me(tab: Any) -> list[Any]:
        return [sync.get("your_id") for sync in heard(tab, is_type("presence_sync")) if is_type("presence_sync")(sync)]

    at = "/ws/browser/acmes/term"
    with (
        shared_server(tmp_path) as client,
        client.websocket_connect(at, headers=ALICE) as first,
        client.websocket_connect(at, headers=BOSS) as boss,
    ):
        assert (me(first), me(boss)) == (["acme/alice"], ["acme/boss"])
        with client.websocket_connect(at, headers=ALICE) as second:
            assert me(second) == ["acme/alice"]
            # What everybody hears says it of nobody.
            assert (me(first), me(boss)) == ([None], [None])


# -- sessions that have ended ----------------------------------------------------


def test_what_has_ended_is_still_of_its_tenant(tmp_path: Path) -> None:
    async def seed() -> None:
        store = CaptureStateStore(tmp_path / "capture", persist=False, keep_days=7, scrollback_lines=100)
        for number, visibility in enumerate(("private", "operator", "public"), 1):
            definition = capture_definition(f"pam-alice-capture-{number}-10", "alice", visibility)
            ended = definition.model_copy(update={"tenant_id": "acme"})
            await end_session(store, ended, "the last screen", time.time() - number)

    asyncio.run(seed())
    ids = [f"pam-alice-capture-{number}-10" for number in (1, 2, 3)]
    with shared_server(tmp_path) as client:

        def listed(who: dict[str, str]) -> list[tuple[str, str | None]]:
            kept = client.get("/api/previous-sessions", headers=who).json()["sessions"]
            return [(one["id"], one["tenant_id"]) for one in kept]

        def told(method: str, session_id: str, who: dict[str, str]) -> tuple[int, str]:
            answer = client.request(
                method, f"/api/previous-sessions/{session_id}", headers=who, json={"visibility": "public"}
            )
            return answer.status_code, answer.text.replace(session_id, "*")

        for who in (NAMESAKE, OTHER_BOSS, NO_TENANT):
            assert listed(who) == []
            for method in ("GET", "PATCH"):
                unknown = told(method, NOWHERE, who)
                assert unknown[0] == 404
                assert [told(method, one, who) for one in ids] == [unknown] * 3
        assert listed(person("bob")) == [(one, "acme") for one in ids[1:]]
        assert told("GET", ids[0], person("bob"))[0] == 403
        for who in (ALICE, BOSS, ROOT):
            assert listed(who) == [(one, "acme") for one in ids]
        moved = client.patch(f"/api/previous-sessions/{ids[0]}", headers=BOSS, json={"tenant_id": "globex"})
        assert moved.status_code == 422
        assert told("PATCH", ids[0], BOSS)[0] == told("PATCH", ids[1], ROOT)[0] == 200


def test_an_owner_keeps_as_many_ended_sessions_in_each_tenant(tmp_path: Path) -> None:
    from provide.uterm.server import capture_state

    async def ended() -> list[tuple[str, str | None]]:
        store = CaptureStateStore(tmp_path, persist=False, keep_days=7, scrollback_lines=100)
        for number, tenant in enumerate(("acme", "globex", None, "acme", "globex", None), 1):
            for owner in ("alice", None):
                definition = capture_definition(f"pam-alice-capture-{number}-{len(owner or '')}", "", "private")
                owned = definition.model_copy(update={"owner": owner, "tenant_id": tenant})
                await end_session(store, owned, "bye", time.time() + number)
        return [(one.session_id, one.definition.tenant_id) for one in store.previous_sessions()]

    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(capture_state, "PREVIOUS_PER_OWNER", 1)
        kept = asyncio.run(ended())
    assert sorted(kept, key=str) == sorted(
        [
            (f"pam-alice-capture-{number}-{owner}", tenant)
            for number, tenant in ((4, "acme"), (5, "globex"), (6, None))
            for owner in (5, 0)
        ],
        key=str,
    )


# -- what the config says --------------------------------------------------------


@pytest.mark.parametrize(
    ("said", "tenant"), [(None, None), ("", None), ("  ", None), (" acme ", "acme"), ("a.C_1-", "a.C_1-")]
)
def test_the_tenant_of_a_setting(said: str | None, tenant: str | None) -> None:
    session = {"session_id": "s", "connector_type": "shell", "tenant_id": said}
    assert SessionDefinition.model_validate(session).tenant_id == tenant
    assert PamConfig(tenant_id=said).tenant_id == tenant


@pytest.mark.parametrize("said", ["acme/x", ".acme", "a b", "t" * 129])
def test_a_tenant_that_cannot_be_stops_the_server(said: str) -> None:
    """Passed over, the sessions would be of no tenant, which others reach."""
    with pytest.raises(ValidationError, match="tenant_id must match"):
        SessionDefinition.model_validate({"session_id": "s", "connector_type": "shell", "tenant_id": said})
    with pytest.raises(ValidationError, match="tenant_id must match"):
        PamConfig(tenant_id=said)


@pytest.mark.parametrize("mode", ["notify", "capture"])
async def test_the_sessions_of_logins_are_of_the_tenant_of_the_machine(mode: str) -> None:
    socket = "/run/uterm-cap-1.sock" if mode == "capture" else None
    login = PamEvent(event="open", username="alice", tty="/dev/pts/1", pid=1, mode=mode, capture_socket=socket)
    for tenant in ("acme", None):
        registry = mock.MagicMock(create_session=mock.AsyncMock())
        settings = PamConfig(notify_socket="/run/n.sock", mode=mode, auto_session=True, tenant_id=tenant)
        await _on_open(login, settings, registry)
        assert registry.create_session.await_args.args[0]["tenant_id"] == tenant
