#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``server/app/auth.py``: every setting a server refuses to start with, and what it says then."""

from __future__ import annotations

from typing import Any
from unittest.mock import MagicMock

import pytest

from provide.uterm.server import dev_idp, public_key_text
from provide.uterm.server.app import auth as startup
from provide.uterm.server.models import AuthConfig, ServerConfig

_STRONG = "v4u8s1k9q2m7x3c6b5n0z8l2j4h7g1f9"  # pragma: allowlist secret
_ROUTABLE = "Gateway.Example"
_TOKEN_HINT = "(e.g. `python -c 'import secrets; print(secrets.token_urlsafe(32))'`)."


def _config(host: str = _ROUTABLE, *, config: dict[str, Any] | None = None, **auth: Any) -> ServerConfig:
    settings = {"mode": "jwt", "jwt_public_key_pem": _STRONG, "worker_bearer_token": _STRONG} | auth
    return ServerConfig(auth=AuthConfig(**settings), server={"host": host}, **(config or {}))  # type: ignore[arg-type]


_HEADER = {"mode": "header", "header_mode_acknowledged": True}
_IDP = {"identity_provider": "webhook", "webhook_idp_url": "https://idp.example/who"}
_WEBHOOK = {**_IDP, "webhook_idp_secret": _STRONG}
_UNSIGNED = {**_IDP, "webhook_idp_require_signed_response": False}
_NO_MODE = (
    "auth.mode must be one of 'dev_token', 'jwt', 'header', 'api_key', 'webhook'; got: '{}'"  # pragma: allowlist secret
)
_NOWHERE = "auth.webhook_idp_url is required when auth.identity_provider='webhook'"


@pytest.mark.parametrize(
    ("changes", "kind", "message"),
    [
        (
            {"mode": "dev_token"},
            RuntimeError,
            (
                "auth.mode='dev_token' is only permitted when server.host is a loopback address "
                "(127.0.0.1, localhost, or ::1). Got: gateway.example"
            ),
        ),
        (
            {"mode": " None "},
            ValueError,
            (
                "AUTH_MODE=dev and 'none' have been removed for security reasons. "
                "Use 'dev_token' for local development or 'jwt' for production."
            ),
        ),
        (
            {"mode": "header"},
            ValueError,
            (
                "auth.mode='header' requires auth.header_mode_acknowledged=true. "
                "This mode trusts X-Principal/X-Role from all callers — only safe behind a reverse proxy."
            ),
        ),
        (
            _HEADER,
            ValueError,
            (
                "auth.mode='header' on a non-loopback bind ('gateway.example') requires "
                "auth.trusted_proxy_ips to be set to the source IP(s) of the trusted "
                "reverse proxy/load balancer.  Without an IP allowlist, any caller "
                "that can reach the listener can claim any role via X-Uterm-Role."
            ),
        ),
        ({"mode": " Unheard-Of "}, ValueError, _NO_MODE.format("unheard-of")),
        ({"mode": "", "worker_bearer_token": None}, ValueError, _NO_MODE.format("")),
        ({**_WEBHOOK, "webhook_idp_url": None}, ValueError, _NOWHERE),
        ({**_WEBHOOK, "webhook_idp_url": ""}, ValueError, _NOWHERE),
        ({"worker_bearer_token": None}, ValueError, "auth.worker_bearer_token is required when auth.mode='jwt'"),
        (
            {"worker_bearer_token": f"Change-Me-{_STRONG}"},
            ValueError,
            (
                "auth.worker_bearer_token uses a known placeholder value when auth.mode='jwt'. "
                "Set a high-entropy runtime token."
            ),
        ),
        (
            {"worker_bearer_token": _STRONG[1:]},
            ValueError,
            (
                "auth.worker_bearer_token is shorter than 32 characters when auth.mode='jwt' on a non-loopback host. "
                f"Use at least 32 chars of high-entropy material {_TOKEN_HINT}"
            ),
        ),
        (
            {"jwt_public_key_pem": "JWT-Secret"},
            ValueError,
            (
                "auth.jwt_public_key_pem uses a known placeholder value when auth.mode='jwt'. "
                "Set a real JWT public key or HS256 shared secret."
            ),
        ),
        (
            {"jwt_public_key_pem": _STRONG[1:]},
            ValueError,
            (
                "auth.jwt_public_key_pem is an HMAC shared secret shorter than 32 characters. "
                "RFC 8725 §3.5 requires HS256 keys ≥256 bits — use a longer secret or switch "
                "to an asymmetric algorithm (RS256/ES256)."
            ),
        ),
        (
            {**_WEBHOOK, "webhook_idp_secret": "changeme"},  # pragma: allowlist secret
            ValueError,
            "auth.webhook_idp_secret uses a known placeholder value. Set a high-entropy runtime secret.",
        ),
        (
            {**_WEBHOOK, "webhook_idp_secret": _STRONG[1:]},
            ValueError,
            (
                "auth.webhook_idp_secret is shorter than 32 characters when auth.identity_provider='webhook' "
                f"on a non-loopback host. Use at least 32 chars of high-entropy material {_TOKEN_HINT}"
            ),
        ),
        ({"jwt_algorithms": []}, ValueError, "auth.jwt_algorithms must not be empty when auth.mode='jwt'"),
        ({"jwt_algorithms": ["RS256", " None "]}, ValueError, "'none' is not permitted in auth.jwt_algorithms"),
        (
            {"jwt_public_key_pem": None},
            ValueError,
            "configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'",
        ),
        (
            {"jwt_algorithms": ["HS256", "RS256"]},
            ValueError,
            (
                "auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric "
                "algorithms or an asymmetric verification key (PEM public key / JWKS URL). Accepting "
                "both enables JWT algorithm-confusion forgery — use only HMAC or only asymmetric algorithms."
            ),
        ),
    ],
)
def test_a_server_says_why_it_does_not_start(changes: dict[str, Any], kind: type[Exception], message: str) -> None:
    with pytest.raises(kind) as refused:
        startup._validate_auth_config(_config(**changes))
    assert str(refused.value) == message


@pytest.mark.parametrize("mode", ["api_key", "webhook", " JWT "])
def test_a_mode_is_known_by_its_name(mode: str) -> None:
    startup._validate_auth_config(_config(mode=mode))


@pytest.mark.parametrize("changes", [{}, _WEBHOOK, _UNSIGNED])
def test_values_of_the_least_length_will_do(changes: dict[str, Any]) -> None:
    assert len(_STRONG) == 32
    startup._validate_auth_config(_config(**changes))


def test_a_header_server_does_not_care_for_the_signing_value() -> None:
    startup._validate_auth_config(_config(**_HEADER, trusted_proxy_ips=["10.0.0.1"], jwt_public_key_pem="secret"))


def test_a_loopback_name_is_one_in_any_case() -> None:
    startup._validate_auth_config(_config(" LocalHost ", worker_bearer_token="token"))


def test_what_a_missing_value_is_not() -> None:
    assert not startup._is_placeholder_auth_value(None)
    assert not startup._is_low_entropy_bearer(None)
    assert not startup._is_low_entropy_bearer("")
    assert startup._is_low_entropy_bearer("x")


def test_the_mode_the_local_provider_sets_is_checked_like_any_other(monkeypatch: pytest.MonkeyPatch) -> None:
    def _set(auth: AuthConfig) -> None:
        auth.mode = "JWT"
        auth.jwt_public_key_pem = None

    monkeypatch.setattr(dev_idp, "setup_dev_idp", _set)
    with pytest.raises(ValueError, match=r"^configure auth\.jwt_public_key_pem"):
        startup._validate_auth_config(_config("127.0.0.1", mode="dev_token"))


@pytest.mark.parametrize(
    ("host", "proxies", "trusted"),
    [
        (_ROUTABLE, ["10.0.0.2", "10.0.0.1"], "trusted proxy IPs ['10.0.0.1', '10.0.0.2']"),
        ("127.0.0.1", [], "all callers"),
    ],
)
def test_header_mode_names_whom_it_trusts(
    host: str, proxies: list[str], trusted: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    logger = MagicMock()
    monkeypatch.setattr(startup, "logger", logger)
    startup._validate_auth_config(_config(host, **_HEADER, trusted_proxy_ips=proxies))
    logger.warning.assert_called_once_with(
        "auth_mode=header: trusting X-Principal/X-Role headers from %s. "
        "This mode MUST run behind a reverse proxy that sets these headers. "
        "Direct exposure allows any client to claim any identity.",
        trusted,
    )


def test_relaxed_security_headers_are_refused_on_a_routable_host() -> None:
    with pytest.raises(ValueError) as refused:
        startup._validate_security_config(_config(config={"security": {"mode": "dev"}}))
    assert str(refused.value) == (
        "security.mode='dev' on a non-loopback bind ('gateway.example') strips HSTS/CSP/"
        "X-Frame-Options, disabling clickjacking/transport/content-injection protection. "
        "Use security.mode='strict', or set security.dev_mode_acknowledged=true to "
        "intentionally serve the relaxed header set on a routable host."
    )


_FAILS_OPEN = {"webhook_idp_on_failure": "viewer"}


@pytest.mark.parametrize(
    ("changes", "message"),
    [
        (
            _FAILS_OPEN,
            (
                "auth.webhook_idp_on_failure='viewer': this fails open to an anonymous "
                "viewer principal whenever the webhook IdP errors (timeout, HTTP error, "
                "network down). Use auth.webhook_idp_on_failure='deny', or set "
                "environment='dev' to intentionally accept the fail-open behaviour."
            ),
        ),
        (
            _UNSIGNED,
            (
                "auth.identity_provider='webhook' with auth.webhook_idp_require_signed_response=false: "
                "an unsigned IdP response can be forged in transit to mint any principal. Set "
                "auth.webhook_idp_require_signed_response=true (with auth.webhook_idp_secret), or set "
                "environment='dev' to intentionally accept the unverified-response behaviour."
            ),
        ),
    ],
)
def test_production_does_not_take_a_weak_identity_provider(changes: dict[str, Any], message: str) -> None:
    production, dev = {"environment": "production"}, {"environment": "dev"}
    with pytest.raises(ValueError) as refused:
        startup._validate_environment_profile(_config(config=production, **changes))
    assert str(refused.value) == f"environment='production' on a non-loopback bind refuses {message}"
    startup._validate_environment_profile(_config(config=dev, **changes))
    startup._validate_environment_profile(_config("127.0.0.1", config=production, **changes))


@pytest.mark.parametrize("changes", [{}, _WEBHOOK, {"webhook_idp_require_signed_response": False}])
def test_production_takes_any_other(changes: dict[str, Any]) -> None:
    startup._validate_environment_profile(_config(config={"environment": "production"}, **changes))


# -- public_key_text.py -------------------------------------------------------


def test_what_is_no_base64_spells_nothing() -> None:
    assert public_key_text._from_base64("no base64!") == b""
    assert public_key_text._from_base64("QUJDR") == b""


def test_a_der_element_of_no_stated_length_is_empty() -> None:
    assert public_key_text._elements(b"\x30\x80") == [(0x30, b"")]
