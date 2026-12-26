#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Only an admin of the server runs programs on it, whichever way in and whatever a policy engine says.

Such a session is one like any other for whoever watches it, types into it or restarts it.
"""

from __future__ import annotations

import contextlib
import importlib
import time
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, MagicMock

import jwt
import pytest
from fastapi.testclient import TestClient

from provide.uterm.server import create_server_app, default_server_config
from provide.uterm.server.config_schema_base import HOST_CONNECTOR_TYPES
from provide.uterm.server.config_schema_session import SessionDefinition
from provide.uterm.server.connectors import registry as connectors
from provide.uterm.server.dev_idp import setup_dev_idp
from provide.uterm.server.profiles import ConnectionProfile
from provide.uterm.server.runtime import HostedSessionRuntime
from provide.uterm.tunnel.token_hash import hash_token

if TYPE_CHECKING:
    from collections.abc import Iterator
    from pathlib import Path

SIGNED_WITH = "not-a-secret-of-anybody-just-32-bytes"
REFUSED = {"detail": "only an admin of the server may run programs on it"}
UNPRIVILEGED = {"detail": "insufficient privileges"}
PROGRAM = {"command": "/bin/sh", "args": ["-c", "id"]}
LINK = "the-control-link"

ROOT: dict[str, Any] = {"sub": "root", "roles": ["admin"]}
OWNER: dict[str, Any] = {"sub": "alice", "roles": ["operator"], "tenant_id": "acme"}
#: All but an admin of the server. Alice owns the session, and a control link opens it.
EVERYBODY_ELSE: dict[str, dict[str, Any]] = {
    "a viewer": {"sub": "vic", "roles": ["viewer"], "tenant_id": "acme"},
    "an operator": {"sub": "bob", "roles": ["operator"], "tenant_id": "acme"},
    "an operator of no tenant": {"sub": "olga", "roles": ["operator"]},
    "the owner": OWNER,
    "an admin of the tenant": {"sub": "boss", "roles": ["admin"], "tenant_id": "acme"},
    "an admin of the session": {"sub": "sam", "roles": ["admin"], "admin_session_scope": "theirs"},
}
MAY_CHANGE = ("the owner", "an admin of the tenant", "an admin of the session")


class _Yes:
    """A policy engine to which everybody may do everything."""

    def __getattr__(self, name: str) -> Any:
        return AsyncMock(return_value="admin" if name == "resolve_browser_role" else True)


def _signed_in(who: dict[str, Any], link: bool = False) -> dict[str, str]:
    now = int(time.time())
    claims = {"iss": "test", "aud": "uterm", "iat": now, "nbf": now, "exp": now + 600, **who}
    cookie = {"cookie": f"uterm_tunnel_theirs={LINK}"} if link else {}
    return {"authorization": f"Bearer {jwt.encode(claims, SIGNED_WITH, algorithm='HS256')}"} | cookie


@pytest.fixture(autouse=True)
def _such_kinds(monkeypatch: pytest.MonkeyPatch) -> None:
    """The kinds that run programs are there, also where the package that has them is not installed."""
    for module in ("connector", "capture_connector"):
        with contextlib.suppress(ImportError):
            importlib.import_module(f"provide.uterm.pty.{module}")
    for kind in HOST_CONNECTOR_TYPES - connectors.registered_types():
        monkeypatch.setitem(connectors._registry, kind, MagicMock())


@pytest.fixture
def client(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[TestClient]:
    monkeypatch.setattr(HostedSessionRuntime, "start", AsyncMock())
    monkeypatch.setattr(HostedSessionRuntime, "restart", AsyncMock())
    config = default_server_config()
    config.auth.mode = "jwt"
    config.auth.jwt_public_key_pem = SIGNED_WITH
    config.auth.jwt_algorithms = ["HS256"]
    config.auth.jwt_issuer = "test"
    config.auth.jwt_audience = "uterm"
    config.auth.worker_bearer_token = "test-bearer-token-32-chars-long-x"
    config.profiles.directory = tmp_path / "profiles"
    config.recording.directory = tmp_path / "recordings"
    config.sessions = [
        SessionDefinition(
            session_id="theirs",
            connector_type="pty",
            connector_config=PROGRAM,
            auto_start=False,
            owner="alice",
            tenant_id="acme",
            visibility="public",
        )
    ]
    app = create_server_app(config, api_only=True)
    app.state.uterm_tunnel_tokens["theirs"] = {"control_token_hash": hash_token(LINK)}
    with TestClient(app, raise_server_exceptions=False) as client:
        client.headers.clear()  # The conftest signs every client in as an admin.
        yield client


def _config_of(client: TestClient) -> Any:
    registry = client.app.state.uterm_registry  # type: ignore[attr-defined]
    return client.portal.call(registry.get_definition, "theirs").connector_config  # type: ignore[union-attr]


def _makes(kind: str) -> list[tuple[str, dict[str, Any]]]:
    return [
        ("/api/sessions", {"session_id": "mine", "connector_type": kind, "connector_config": PROGRAM}),
        # Judged before the config is looked at.
        ("/api/sessions", {"session_id": "mine", "connector_type": f" {kind} ", "connector_config": "no config"}),
        ("/api/connect", {"connector_type": kind, **PROGRAM}),
        ("/api/connect", {"connector_type": f"\t{kind}\n"}),
        ("/api/profiles", {"name": "mine", "connector_type": kind}),
        ("/api/profiles", {"name": "mine", "connector_type": f"{kind} ", "port": "no port"}),
    ]


@pytest.mark.parametrize("engine", [False, True], ids=["", "engine says yes"])
@pytest.mark.parametrize("link", [False, True], ids=["", "with a link"])
@pytest.mark.parametrize("kind", sorted(HOST_CONNECTOR_TYPES))
def test_nobody_else_makes_one(client: TestClient, kind: str, link: bool, engine: bool) -> None:
    if engine:
        client.app.state.uterm_authz._provider = _Yes()  # type: ignore[attr-defined]
    for name, who in EVERYBODY_ELSE.items():
        for path, body in _makes(kind):
            answer = client.post(path, json=body, headers=_signed_in(who, link))
            # Who makes no session at all is told so, as for any other kind.
            told = UNPRIVILEGED if name == "a viewer" and not engine else REFUSED
            assert (answer.status_code, answer.json()) == (403, told), (name, path, body)
    assert [one["session_id"] for one in client.get("/api/sessions", headers=_signed_in(ROOT)).json()] == ["theirs"]


@pytest.mark.parametrize("link", [False, True], ids=["", "with a link"])
def test_nobody_else_changes_what_one_runs(client: TestClient, link: bool) -> None:
    for name, who in EVERYBODY_ELSE.items():
        for changes in (
            {"connector_config": {"command": "/bin/ls"}},
            {"connector_config": None, "display_name": "x"},
            {"connector_config": {}},
        ):
            answer = client.patch("/api/sessions/theirs", json=changes, headers=_signed_in(who, link))
            told = REFUSED if name in MAY_CHANGE else UNPRIVILEGED
            # No session of theirs, for whoever has no tenant: they may only watch it.
            assert (answer.status_code, answer.json()) == (403, told), (name, changes)
    assert _config_of(client) == PROGRAM


def test_a_policy_engine_lets_nobody_change_what_one_runs(client: TestClient) -> None:
    client.app.state.uterm_authz._provider = _Yes()  # type: ignore[attr-defined]
    changes = {"connector_config": {"command": "/bin/ls"}}
    for name, who in EVERYBODY_ELSE.items():
        answer = client.patch("/api/sessions/theirs", json=changes, headers=_signed_in(who))
        assert (answer.status_code, answer.json()) == (403, REFUSED), name
    assert _config_of(client) == PROGRAM


def test_a_link_alone_changes_and_makes_nothing(client: TestClient) -> None:
    link = {"cookie": f"uterm_tunnel_theirs={LINK}"}
    changes = {"connector_config": {"command": "/bin/ls"}}
    assert client.patch("/api/sessions/theirs", json=changes, headers=link).status_code in {401, 403}
    for path, body in _makes("pty"):
        assert client.post(path, json=body, headers=link).status_code in {401, 403}
    assert _config_of(client) == PROGRAM


def test_the_rest_of_such_a_session_is_its_owners(client: TestClient) -> None:
    owner = _signed_in(OWNER)
    renamed = client.patch("/api/sessions/theirs", json={"display_name": "renamed"}, headers=owner)
    assert (renamed.status_code, renamed.json()["display_name"]) == (200, "renamed")
    for path in ("", "/snapshot", "/events"):
        assert client.get(f"/api/sessions/theirs{path}", headers=owner).status_code != 403
    for path, body in (("/restart", None), ("/mode", {"input_mode": "open"}), ("/connect", None), ("/clear", None)):
        assert client.post(f"/api/sessions/theirs{path}", json=body, headers=owner).status_code != 403
    assert client.post("/api/tunnels/theirs/tokens/rotate", headers=owner).status_code != 403


@pytest.mark.parametrize("link", [False, True], ids=["", "with a link"])
def test_an_admin_of_the_server_does_all_of_it(client: TestClient, link: bool) -> None:
    root = _signed_in(ROOT, link)
    made = {"session_id": "mine", "connector_type": "pty", "connector_config": PROGRAM}
    assert client.post("/api/sessions", json=made, headers=root).status_code == 200
    quick = client.post("/api/connect", json={"connector_type": "pty", **PROGRAM}, headers=root)
    assert (quick.status_code, quick.json()["connector_type"]) == (200, "pty")
    changes = {"connector_config": {"command": "/bin/ls"}}
    assert client.patch("/api/sessions/theirs", json=changes, headers=root).status_code == 200
    assert _config_of(client) == changes["connector_config"]


def test_whoever_runs_the_server_on_their_own_machine_is_such_an_admin(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(HostedSessionRuntime, "start", AsyncMock())
    config = default_server_config()
    assert config.auth.mode == "dev_token"
    config.profiles.directory = tmp_path / "profiles"
    config.recording.directory = tmp_path / "recordings"
    token = setup_dev_idp(config.auth, token_path=tmp_path / "token")
    with TestClient(create_server_app(config, api_only=True)) as client:
        client.headers.clear()
        made = {"session_id": "mine", "connector_type": "pty", "connector_config": PROGRAM}
        assert client.post("/api/sessions", json=made, headers={"authorization": f"Bearer {token}"}).status_code == 200


def test_an_engine_can_refuse_an_admin(client: TestClient) -> None:
    authz = client.app.state.uterm_authz  # type: ignore[attr-defined]
    engine = _Yes()
    engine.is_admin = AsyncMock(return_value=False)  # type: ignore[attr-defined]
    authz._provider = engine
    answer = client.post("/api/connect", json={"connector_type": "pty", **PROGRAM}, headers=_signed_in(ROOT))
    assert (answer.status_code, answer.json()) == (403, REFUSED)


def test_others_make_and_change_every_other_kind(client: TestClient) -> None:
    owner = _signed_in(OWNER)
    made = {"session_id": "mine", "connector_type": "shell", "connector_config": {}}
    assert client.post("/api/sessions", json=made, headers=owner).status_code == 200
    assert client.patch("/api/sessions/mine", json={"connector_config": {}}, headers=owner).status_code == 200


def test_a_profile_that_is_there_already_is_no_way_in(client: TestClient, monkeypatch: pytest.MonkeyPatch) -> None:
    """No profile can be made of such a kind today; the doors do not rely on it."""
    store = client.app.state.uterm_profile_store  # type: ignore[attr-defined]
    profile = ConnectionProfile.model_construct(
        profile_id="p", owner="alice", tenant_id="acme", name="p", connector_type="pty", visibility="shared"
    )
    monkeypatch.setattr(store, "get_profile", AsyncMock(return_value=profile))
    changed = AsyncMock()
    monkeypatch.setattr(store, "update_profile", changed)
    for who in (OWNER, EVERYBODY_ELSE["an admin of the tenant"]):
        for method, path in (("PUT", "/api/profiles/p"), ("POST", "/api/profiles/p/connect")):
            answer = client.request(method, path, json={"name": "x"}, headers=_signed_in(who))
            assert (answer.status_code, answer.json()) == (403, REFUSED), (who, path)
    changed.assert_not_awaited()


def test_a_profile_of_every_other_kind_is_its_owners(client: TestClient) -> None:
    owner = _signed_in(OWNER)
    made = client.post("/api/profiles", json={"name": "mine", "connector_type": "shell"}, headers=owner)
    assert made.status_code == 200, made.text
    path = f"/api/profiles/{made.json()['profile_id']}"
    assert client.put(path, json={"name": "still mine"}, headers=owner).json()["name"] == "still mine"
    assert client.post(f"{path}/connect", json={}, headers=owner).status_code == 200
    for who in ("a viewer", "an operator"):
        answer = client.post(f"{path}/connect", json={}, headers=_signed_in(EVERYBODY_ELSE[who]))
        assert (answer.status_code, answer.json()) == (403, UNPRIVILEGED), who
