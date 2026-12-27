#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``server/auth.py`` as a whole: who a caller is, and what is logged and audited of it."""

from __future__ import annotations

from types import SimpleNamespace
from typing import Any
from unittest.mock import call

import jwt
import pytest

from provide.uterm.server import auth as auth_mod
from provide.uterm.server.auth import LocalIdentityProvider, Principal
from provide.uterm.server.config_schema import AuthConfig
from provide.uterm.server.models import AuthConfig

_SECRET = "a-signing-value-of-thirty-two-characters"  # pragma: allowlist secret
_ANONYMOUS = Principal(subject_id="anonymous", roles=frozenset({"viewer"}), scopes=frozenset())


class _Recorder:
    """Every audit event and warning, in order."""

    def __init__(self) -> None:
        self.calls: list[Any] = []

    def audit_event(self, *args: Any, **kwargs: Any) -> None:
        self.calls.append(call.audit(*args, **kwargs))

    def warning(self, *args: Any) -> None:
        self.calls.append(call.warning(*args))


@pytest.fixture
def recorded(monkeypatch: pytest.MonkeyPatch) -> list[Any]:
    recorder = _Recorder()
    monkeypatch.setattr(auth_mod, "audit_event", recorder.audit_event)
    monkeypatch.setattr(auth_mod, "logger", recorder)
    return recorder.calls


class _Keys:
    """An API-key store that knows one key."""

    def __init__(self, **record: Any) -> None:
        self.record = SimpleNamespace(**({"key_id": "k1", "name": "ci", "tenant_id": "acme", "scopes": []} | record))
        self.asked: list[str] = []

    def validate(self, raw_key: str) -> Any:
        self.asked.append(raw_key)
        return self.record if raw_key == "good" else None


def _jwt_auth(**changes: Any) -> AuthConfig:
    return AuthConfig(**({"mode": "jwt", "jwt_public_key_pem": _SECRET, "jwt_algorithms": ["HS256"]} | changes))


def _with_key(value: str) -> SimpleNamespace:
    return SimpleNamespace(headers={"x-api-key": value}, cookies={})


def _bearer(token: str) -> SimpleNamespace:
    return SimpleNamespace(headers={"authorization": f"Bearer {token}"}, cookies={})


# -- API keys -----------------------------------------------------------------


@pytest.mark.parametrize(
    ("scopes", "role"),
    [
        (["viewer"], "viewer"),
        (["operator"], "operator"),
        (["admin"], "admin"),
        (["viewer", "operator"], "operator"),
        (["operator", "admin"], "admin"),
    ],
)
def test_an_api_key_is_who_its_record_says(scopes: list[str], role: str, recorded: list[Any]) -> None:
    provider = LocalIdentityProvider(AuthConfig(api_keys_enabled=True), _Keys(scopes=scopes))
    assert provider.resolve_principal_sync(_with_key(" good ")) == Principal(  # type: ignore[arg-type]
        subject_id="apikey:k1",
        tenant_id="acme",
        roles=frozenset({role}),
        scopes=frozenset({"*"}),
        claims={"key_id": "k1", "key_name": "ci"},
    )
    assert recorded == [call.audit("auth.success", principal="k1", tenant_id="acme", detail={"method": "api_key"})]


@pytest.mark.parametrize(
    ("key", "record", "warning", "detail"),
    [
        ("bad", {}, ("api_key_auth_failed key_id=unknown",), {"method": "api_key"}),
        (
            "good",
            {"tenant_id": None, "scopes": ["admin"]},
            ("api_key_auth_failed key_id=%s reason=missing_or_invalid_tenant", "k1"),
            {"method": "api_key", "key_id": "k1", "reason": "missing_or_invalid_tenant"},
        ),
        (
            "good",
            {"scopes": ["superuser", "administrator"]},
            (
                "api_key_auth_failed key_id=%s reason=unrecognized_or_empty_scope scopes=%s",
                "k1",
                ["administrator", "superuser"],
            ),
            {"method": "api_key", "key_id": "k1", "reason": "unrecognized_or_empty_scope"},
        ),
    ],
)
def test_a_refused_api_key_is_logged_and_audited(
    key: str, record: dict[str, Any], warning: tuple[Any, ...], detail: dict[str, str], recorded: list[Any]
) -> None:
    provider = LocalIdentityProvider(AuthConfig(api_keys_enabled=True), _Keys(**record))
    assert provider._principal_from_api_key({"x-api-key": key}) is None
    assert recorded == [call.warning(*warning), call.audit("auth.failure", detail=detail)]


def test_a_request_without_a_key_is_no_failure(recorded: list[Any]) -> None:
    keys = _Keys()
    provider = LocalIdentityProvider(AuthConfig(api_keys_enabled=True), keys)
    assert provider._principal_from_api_key({}) is None
    assert (keys.asked, recorded) == ([], [])


def test_whoever_shows_a_good_key_is_its_principal() -> None:
    auth = AuthConfig(api_keys_enabled=True)
    keys = _Keys(scopes=["operator"])
    headers = {"x-api-key": "good"}
    direct = LocalIdentityProvider(auth, keys)._principal_from_api_key(headers)
    assert direct is not None and direct.subject_id == "apikey:k1"
    assert (
        LocalIdentityProvider(auth, keys).resolve_principal_sync(SimpleNamespace(headers=headers, cookies={})) == direct
    )


# -- Tokens -------------------------------------------------------------------


@pytest.mark.parametrize("leeway", [0, 5])
def test_everything_the_config_says_of_a_token_is_checked(monkeypatch: pytest.MonkeyPatch, leeway: int) -> None:
    auth = _jwt_auth(jwt_issuer="iss", jwt_audience="aud", clock_skew_seconds=leeway, jwt_tenant_claim="org")
    provider = LocalIdentityProvider(auth)
    asked: list[Any] = []

    def _key(token: str) -> str:
        asked.append(token)
        return _SECRET

    def _decode(*args: Any, **kwargs: Any) -> dict[str, Any]:
        asked.append(call(*args, **kwargs))
        return {"sub": "ann", "org": " acme ", "exp": 1_700_000_000}

    monkeypatch.setattr(provider, "_resolve_jwt_key", _key)
    monkeypatch.setattr(jwt, "decode", _decode)
    principal = provider._principal_from_jwt_token("tok")
    assert (principal.tenant_id, principal.signed_in_until) == ("acme", 1_700_000_000.0 + leeway)
    assert principal.claims == {"sub": "ann", "org": " acme ", "exp": 1_700_000_000}
    assert asked == [
        "tok",
        call(
            "tok",
            key=_SECRET,
            algorithms=["HS256"],
            issuer="iss",
            audience="aud",
            leeway=leeway,
            options={"require": ["sub", "exp"]},
        ),
    ]


@pytest.mark.parametrize(
    ("claims", "message"),
    [
        ({"sub": " "}, "sub claim is required"),
        ({"sub": "ann", "tenant_id": "no/such"}, "invalid tenant_id claim"),
    ],
)
def test_a_token_that_names_nobody_is_refused(
    claims: dict[str, Any], message: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(jwt, "decode", lambda *_a, **_k: claims)
    with pytest.raises(ValueError) as refused:
        LocalIdentityProvider(_jwt_auth())._principal_from_jwt_token("tok")
    assert str(refused.value) == message


def test_a_token_without_a_tenant_has_none(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(jwt, "decode", lambda *_a, **_k: {"sub": "ann", "exp": 1_700_000_000})
    assert LocalIdentityProvider(_jwt_auth())._principal_from_jwt_token("tok").tenant_id is None


def test_a_server_without_a_key_says_which_settings_it_lacks() -> None:
    with pytest.raises(ValueError) as refused:
        LocalIdentityProvider(_jwt_auth(jwt_public_key_pem=None))._resolve_jwt_key("tok")
    assert str(refused.value) == "jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode"


@pytest.mark.parametrize("claim", ["Operator", ["Operator", ""]])
def test_a_role_the_token_names_goes_before_the_default(claim: Any) -> None:
    provider = LocalIdentityProvider(_jwt_auth(jwt_default_role="viewer"))
    assert provider._roles_from_claims({"roles": claim}) == {"operator"}


@pytest.mark.parametrize("claim", [None, "", "root", ["root"], 7])
def test_a_token_that_names_no_known_role_gets_the_default(claim: Any) -> None:
    provider = LocalIdentityProvider(_jwt_auth(jwt_default_role=" Operator "))
    assert provider._roles_from_claims({"roles": claim}) == {"operator"}
    assert LocalIdentityProvider(_jwt_auth())._roles_from_claims({"roles": claim}) == {"viewer"}


def test_a_token_is_audited_as_what_it_turned_out_to_be(recorded: list[Any], monkeypatch: pytest.MonkeyPatch) -> None:
    """The warning identifies the error class. Only the audit event carries the reason."""
    provider = LocalIdentityProvider(_jwt_auth())
    reason = ValueError("no good")

    def _judge(token: str) -> Principal:
        if token == "good":
            return Principal(subject_id="ann", tenant_id="acme")
        raise reason

    monkeypatch.setattr(provider, "_principal_from_jwt_token", _judge)
    assert provider.resolve_principal_sync(_bearer("good")).subject_id == "ann"  # type: ignore[arg-type]
    assert provider.resolve_principal_sync(_bearer("bad")) == _ANONYMOUS  # type: ignore[arg-type]
    assert recorded == [
        call.audit("auth.success", principal="ann", tenant_id="acme"),
        call.warning("jwt_auth_failed error=%s", "ValueError"),
        call.audit("auth.failure", detail={"error": "no good"}),
    ]


# -- Header mode --------------------------------------------------------------


@pytest.mark.parametrize(
    ("connection", "source"),
    [
        (SimpleNamespace(headers={"X-Uterm-Role": "admin"}, cookies={}), ""),
        (SimpleNamespace(headers={}, cookies={}, client=None), ""),
        (SimpleNamespace(headers={}, cookies={}, client=("10.0.0.9", 1)), ""),
        (SimpleNamespace(headers={}, cookies={}, client=SimpleNamespace(host="10.0.0.9")), "10.0.0.9"),
    ],
)
def test_a_peer_that_is_no_trusted_proxy_is_nobody(connection: Any, source: str, recorded: list[Any]) -> None:
    provider = LocalIdentityProvider(AuthConfig(mode="header", trusted_proxy_ips=["10.0.0.2", "10.0.0.1"]))
    assert provider.resolve_principal_sync(connection) == _ANONYMOUS
    assert recorded == [
        call.warning("header_auth_rejected_untrusted_source source=%s trusted=%s", source, ["10.0.0.1", "10.0.0.2"]),
        call.audit("auth.failure", detail={"method": "header", "reason": "untrusted_source", "source_ip": source}),
    ]


# -- What the app of a connection adds ----------------------------------------


@pytest.mark.parametrize("resolve", [auth_mod.resolve_http_principal, auth_mod.resolve_ws_principal])
def test_a_connection_brings_its_apps_keys_and_proxy(resolve: Any) -> None:
    keys = _Keys(scopes=["admin"])
    config = SimpleNamespace(security=SimpleNamespace(egress_proxy_url="proxy"))
    state = SimpleNamespace(uterm_config=config, uterm_api_key_store=keys)
    connection = SimpleNamespace(app=SimpleNamespace(state=state), headers={"x-api-key": "good"}, cookies={})
    auth = AuthConfig(api_keys_enabled=True)
    found = resolve(connection, auth)
    assert (found._idp.auth, found._idp.api_key_store, found._idp.egress_proxy_url) == (auth, keys, "proxy")
    assert found.subject_id == "apikey:k1"


def test_a_connection_without_an_app_adds_nothing() -> None:
    for connection in (object(), SimpleNamespace(app=None), SimpleNamespace(app=SimpleNamespace(state=object()))):
        provider = auth_mod._local_provider(connection, AuthConfig())
        assert (provider.api_key_store, provider.egress_proxy_url) == (None, None)
