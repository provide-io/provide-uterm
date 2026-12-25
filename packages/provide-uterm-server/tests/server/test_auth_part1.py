#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for server auth.py — principal resolution and JWT helpers."""

from __future__ import annotations

import time
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock, patch

import jwt
import pytest

from provide.uterm.server.models import AuthConfig

_TEST_KEY = "uterm-test-secret-32-byte-minimum-key"


def _make_token(
    sub: str = "user1",
    roles: Any = None,
    exp_offset: int = 600,
    key: str = _TEST_KEY,
) -> str:
    if roles is None:
        roles = ["operator"]
    now = int(time.time())
    payload = {
        "sub": sub,
        "roles": roles,
        "iss": "provide-uterm",
        "aud": "provide-uterm-server",
        "iat": now,
        "nbf": now,
        "exp": now + exp_offset,
    }
    return jwt.encode(payload, key=key, algorithm="HS256")


def _jwt_auth_config(key: str = _TEST_KEY):  # type: ignore[return]
    from provide.uterm.server.models import AuthConfig

    return AuthConfig(
        mode="jwt",
        jwt_public_key_pem=key,
        jwt_algorithms=["HS256"],
        jwt_issuer="provide-uterm",
        jwt_audience="provide-uterm-server",
        worker_bearer_token=_make_token(sub="worker", roles=["admin"]),
    )


class TestCookieValue:
    def test_missing_key_returns_none(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        assert LocalIdentityProvider(AuthConfig())._cookie_value({}, "token") is None

    def test_whitespace_only_returns_none(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        assert LocalIdentityProvider(AuthConfig())._cookie_value({"token": "   "}, "token") is None

    def test_present_value_returned(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        assert LocalIdentityProvider(AuthConfig())._cookie_value({"token": "abc"}, "token") == "abc"


class TestExtractBearerToken:
    def test_empty_auth_returns_none(self) -> None:
        from provide.uterm.server.auth import extract_bearer_token

        assert extract_bearer_token({"authorization": ""}) is None

    def test_missing_auth_returns_none(self) -> None:
        from provide.uterm.server.auth import extract_bearer_token

        assert extract_bearer_token({}) is None

    def test_single_part_returns_none(self) -> None:
        from provide.uterm.server.auth import extract_bearer_token

        # "Bearertoken" — no space, so split gives one part
        assert extract_bearer_token({"authorization": "Bearertoken"}) is None

    def test_non_bearer_scheme_returns_none(self) -> None:
        from provide.uterm.server.auth import extract_bearer_token

        assert extract_bearer_token({"authorization": "Basic abc123"}) is None

    def test_empty_token_returns_none(self) -> None:
        from provide.uterm.server.auth import extract_bearer_token

        assert extract_bearer_token({"authorization": "Bearer   "}) is None

    def test_valid_bearer_returns_token(self) -> None:
        from provide.uterm.server.auth import extract_bearer_token

        assert extract_bearer_token({"authorization": "Bearer mytoken"}) == "mytoken"

    def test_bearer_case_insensitive(self) -> None:
        from provide.uterm.server.auth import extract_bearer_token

        assert extract_bearer_token({"authorization": "BEARER mytoken"}) == "mytoken"


class TestRolesFromClaims:
    def _auth(self):  # type: ignore[return]
        from provide.uterm.server.models import AuthConfig

        return AuthConfig(mode="jwt", jwt_public_key_pem=_TEST_KEY, worker_bearer_token=_make_token())

    def test_string_roles_parsed(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth())._roles_from_claims({"roles": "operator, admin"})
        assert "operator" in result
        assert "admin" in result

    def test_list_roles_parsed(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth())._roles_from_claims({"roles": ["viewer", "admin"]})
        assert "viewer" in result

    def test_missing_roles_falls_back_to_viewer(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth())._roles_from_claims({})
        assert result == frozenset({"viewer"})

    def test_unknown_roles_fall_back_to_viewer(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth())._roles_from_claims({"roles": ["superuser", "god"]})
        assert result == frozenset({"viewer"})

    def test_none_roles_falls_back_to_viewer(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth())._roles_from_claims({"roles": None})
        assert result == frozenset({"viewer"})

    def _auth_with_default_role(self, default_role: str):  # type: ignore[return]
        from provide.uterm.server.models import AuthConfig

        return AuthConfig(
            mode="jwt",
            jwt_public_key_pem=_TEST_KEY,
            worker_bearer_token=_make_token(),
            jwt_default_role=default_role,
        )

    def test_missing_roles_applies_configured_default_role(self) -> None:
        # Typical Cloudflare Access JWTs carry no roles claim at all — the
        # gap this default exists for. Go and C# already had this fallback.
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth_with_default_role("operator"))._roles_from_claims({})
        assert result == frozenset({"operator"})

    def test_only_unknown_roles_applies_configured_default_role(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth_with_default_role("operator"))._roles_from_claims(
            {"roles": ["superuser"]}
        )
        assert result == frozenset({"operator"})

    def test_a_known_claim_role_wins_over_the_configured_default(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth_with_default_role("operator"))._roles_from_claims(
            {"roles": ["admin"]}
        )
        assert result == frozenset({"admin"})

    def test_an_unknown_configured_default_role_falls_back_to_viewer(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth_with_default_role("superuser"))._roles_from_claims({})
        assert result == frozenset({"viewer"})


class TestScopesFromClaims:
    def _auth(self):  # type: ignore[return]
        from provide.uterm.server.models import AuthConfig

        return AuthConfig(mode="jwt", jwt_public_key_pem=_TEST_KEY, worker_bearer_token=_make_token())

    def test_string_scopes_parsed(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        # jwt_scopes_claim default is "scope" (singular)
        result = LocalIdentityProvider(self._auth())._scopes_from_claims({"scope": "read write"})
        assert "read" in result
        assert "write" in result

    def test_list_scopes_parsed(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth())._scopes_from_claims({"scope": ["read", "write"]})
        assert "read" in result

    def test_missing_scopes_empty(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        result = LocalIdentityProvider(self._auth())._scopes_from_claims({})
        assert result == frozenset()


class TestResolveJwtKey:
    def test_returns_pem_key_when_configured(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        auth = _jwt_auth_config()
        key = LocalIdentityProvider(auth)._resolve_jwt_key("any_token")
        assert key == _TEST_KEY

    def test_raises_when_no_key_or_jwks(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider
        from provide.uterm.server.models import AuthConfig

        auth = AuthConfig(mode="jwt", worker_bearer_token=_make_token())
        with pytest.raises(ValueError, match="jwt_public_key_pem or jwt_jwks_url"):
            LocalIdentityProvider(auth)._resolve_jwt_key("token")

    def test_jwks_url_creates_client(self) -> None:
        from provide.uterm.server.auth import _JWKS_CLIENT_CACHE, LocalIdentityProvider
        from provide.uterm.server.models import AuthConfig

        _JWKS_CLIENT_CACHE.clear()

        mock_signing_key = MagicMock()
        mock_signing_key.key = _TEST_KEY
        mock_client = MagicMock()
        mock_client.get_signing_key_from_jwt.return_value = mock_signing_key

        auth = AuthConfig(
            mode="jwt",
            jwt_jwks_url="https://example.com/.well-known/jwks.json",
            worker_bearer_token=_make_token(),
        )

        with patch("provide.uterm.server.jwks.JwksClient", return_value=mock_client) as mock_cls:
            key = LocalIdentityProvider(auth)._resolve_jwt_key("some_token")
            assert key == _TEST_KEY
            assert mock_cls.call_count == 1

    def test_jwks_client_cached_on_second_call(self) -> None:
        from provide.uterm.server.auth import _JWKS_CLIENT_CACHE, LocalIdentityProvider
        from provide.uterm.server.models import AuthConfig

        _JWKS_CLIENT_CACHE.clear()

        mock_signing_key = MagicMock()
        mock_signing_key.key = _TEST_KEY
        mock_client = MagicMock()
        mock_client.get_signing_key_from_jwt.return_value = mock_signing_key

        auth = AuthConfig(
            mode="jwt",
            jwt_jwks_url="https://example.com/.well-known/jwks.json",
            worker_bearer_token=_make_token(),
        )

        with patch("provide.uterm.server.jwks.JwksClient", return_value=mock_client) as mock_cls:
            LocalIdentityProvider(auth)._resolve_jwt_key("some_token")
            LocalIdentityProvider(auth)._resolve_jwt_key("some_token")
            assert mock_cls.call_count == 1  # second call uses cache

    def test_jwks_client_cache_cleared_when_full(self) -> None:
        from provide.uterm.server.auth import _JWKS_CLIENT_CACHE, _JWKS_CLIENT_CACHE_MAX, LocalIdentityProvider
        from provide.uterm.server.models import AuthConfig

        _JWKS_CLIENT_CACHE.clear()
        mock_signing_key = MagicMock()
        mock_signing_key.key = _TEST_KEY
        mock_client = MagicMock()
        mock_client.get_signing_key_from_jwt.return_value = mock_signing_key

        # Fill cache to max with dummy entries
        for i in range(_JWKS_CLIENT_CACHE_MAX):
            _JWKS_CLIENT_CACHE[(f"https://dummy-{i}.example.com/jwks", None)] = mock_client

        auth = AuthConfig(
            mode="jwt",
            jwt_jwks_url="https://new.example.com/.well-known/jwks.json",
            worker_bearer_token=_make_token(),
        )

        with patch("provide.uterm.server.jwks.JwksClient", return_value=mock_client):
            key = LocalIdentityProvider(auth)._resolve_jwt_key("some_token")

        assert key == _TEST_KEY
        # Half-eviction: _JWKS_CLIENT_CACHE_MAX // 2 oldest entries removed, then new entry added.
        expected = _JWKS_CLIENT_CACHE_MAX - _JWKS_CLIENT_CACHE_MAX // 2 + 1
        assert len(_JWKS_CLIENT_CACHE) == expected
        _JWKS_CLIENT_CACHE.clear()


class TestPrincipalFromJwtToken:
    def test_valid_token_returns_principal(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        auth = _jwt_auth_config()
        token = _make_token(sub="alice", roles=["admin"])
        p = LocalIdentityProvider(auth)._principal_from_jwt_token(token)
        assert p.subject_id == "alice"
        assert "admin" in p.roles

    def test_empty_sub_raises(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        auth = _jwt_auth_config()
        now = int(time.time())
        # sub is whitespace only — passes JWT require check but stripped to empty
        token = jwt.encode(
            {
                "sub": "   ",
                "iss": "provide-uterm",
                "aud": "provide-uterm-server",
                "iat": now,
                "exp": now + 600,
            },
            key=_TEST_KEY,
            algorithm="HS256",
        )
        with pytest.raises((ValueError, Exception)):
            LocalIdentityProvider(auth)._principal_from_jwt_token(token)


class TestPrincipalFromHeaderAuth:
    def _auth(self):  # type: ignore[return]
        from provide.uterm.server.models import AuthConfig

        return AuthConfig(mode="header", worker_bearer_token=_make_token())

    def test_header_principal_and_role_resolved(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        p = LocalIdentityProvider(self._auth())._principal_from_header_auth(
            {"x-uterm-principal": "bob", "x-uterm-role": "operator"}, {}
        )
        assert p.subject_id == "bob"
        assert "operator" in p.roles

    def test_missing_headers_fall_back_to_anonymous_viewer(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        p = LocalIdentityProvider(self._auth())._principal_from_header_auth({}, {})
        assert p.subject_id == "anonymous"
        assert "viewer" in p.roles

    def test_invalid_role_falls_back_to_viewer(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        p = LocalIdentityProvider(self._auth())._principal_from_header_auth({"x-uterm-role": "superuser"}, {})
        assert "viewer" in p.roles

    def test_cookie_principal_used_when_no_header(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        # principal_cookie default is "uterm_principal"
        p = LocalIdentityProvider(self._auth())._principal_from_header_auth({}, {"uterm_principal": "cookieuser"})
        assert p.subject_id == "cookieuser"


class TestResolvePrincipal:
    def test_header_mode_uses_header_auth(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider
        from provide.uterm.server.models import AuthConfig

        auth = AuthConfig(mode="header", worker_bearer_token=_make_token())
        p = LocalIdentityProvider(auth).resolve_principal_sync(
            SimpleNamespace(headers={"x-uterm-principal": "charlie", "x-uterm-role": "viewer"}, cookies={})
        )
        assert p.subject_id == "charlie"
        assert "viewer" in p.roles

    @pytest.mark.parametrize("mode", ["api_key", "webhook"])
    def test_a_mode_without_tokens_lets_nobody_in_without_an_api_key(self, mode: str) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider
        from provide.uterm.server.models import AuthConfig

        auth = AuthConfig(mode=mode, worker_bearer_token=_make_token())
        headers = {"authorization": f"Bearer {_make_token()}", "x-uterm-principal": "eve", "x-uterm-role": "admin"}
        assert (
            LocalIdentityProvider(auth).resolve_principal_sync(SimpleNamespace(headers=headers, cookies={})).subject_id
            == "anonymous"
        )

    def test_unknown_mode_raises_value_error(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider
        from provide.uterm.server.models import AuthConfig

        auth = AuthConfig(mode="header", worker_bearer_token=_make_token())
        auth.mode = "mystery_mode"  # type: ignore[assignment]
        with pytest.raises(ValueError, match="unknown auth mode"):
            LocalIdentityProvider(auth).resolve_principal_sync(SimpleNamespace(headers={}, cookies={}))

    def test_jwt_mode_valid_bearer_token(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        auth = _jwt_auth_config()
        token = _make_token(sub="david", roles=["operator"])
        p = LocalIdentityProvider(auth).resolve_principal_sync(
            SimpleNamespace(headers={"authorization": f"Bearer {token}"}, cookies={})
        )
        assert p.subject_id == "david"

    def test_jwt_mode_no_token_returns_anonymous(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        auth = _jwt_auth_config()
        p = LocalIdentityProvider(auth).resolve_principal_sync(SimpleNamespace(headers={}, cookies={}))
        assert p.subject_id == "anonymous"

    def test_jwt_mode_invalid_token_returns_anonymous(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        auth = _jwt_auth_config()
        p = LocalIdentityProvider(auth).resolve_principal_sync(
            SimpleNamespace(headers={"authorization": "Bearer notavalidtoken"}, cookies={})
        )
        assert p.subject_id == "anonymous"

    def test_jwt_mode_cookie_fallback(self) -> None:
        from provide.uterm.server.auth import LocalIdentityProvider

        auth = _jwt_auth_config()
        # Use the token_cookie field name (default: "uterm_token")
        token = _make_token(sub="eve", roles=["viewer"])
        p = LocalIdentityProvider(auth).resolve_principal_sync(
            SimpleNamespace(headers={}, cookies={"uterm_token": token})
        )
        assert p.subject_id == "eve"


# ---------------------------------------------------------------------------
# Finding #4: header-mode trust gating
# ---------------------------------------------------------------------------


class TestHeaderModeStartupGuard:
    """``auth.mode=header`` must refuse a non-loopback bind without trusted IPs."""

    def test_non_loopback_without_trusted_proxy_ips_rejected(self) -> None:
        from provide.uterm.server import default_server_config
        from provide.uterm.server.app.auth import _validate_auth_config

        cfg = default_server_config()
        cfg.auth.mode = "header"
        cfg.auth.header_mode_acknowledged = True
        cfg.auth.worker_bearer_token = "x" * 40
        cfg.auth.trusted_proxy_ips = []
        cfg.server.host = "0.0.0.0"
        with pytest.raises(ValueError, match="trusted_proxy_ips"):
            _validate_auth_config(cfg)

    def test_loopback_without_trusted_proxy_ips_ok(self) -> None:
        from provide.uterm.server import default_server_config
        from provide.uterm.server.app.auth import _validate_auth_config

        cfg = default_server_config()
        cfg.auth.mode = "header"
        cfg.auth.header_mode_acknowledged = True
        cfg.auth.worker_bearer_token = "x" * 40
        cfg.auth.trusted_proxy_ips = []
        cfg.server.host = "127.0.0.1"
        # Should not raise — loopback bind is safe (only local callers reach it).
        _validate_auth_config(cfg)

    def test_non_loopback_with_trusted_proxy_ips_ok(self) -> None:
        from provide.uterm.server import default_server_config
        from provide.uterm.server.app.auth import _validate_auth_config

        cfg = default_server_config()
        cfg.auth.mode = "header"
        cfg.auth.header_mode_acknowledged = True
        cfg.auth.worker_bearer_token = "x" * 40
        cfg.auth.trusted_proxy_ips = ["10.0.0.5"]
        cfg.server.host = "0.0.0.0"
        _validate_auth_config(cfg)
