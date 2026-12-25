#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Auth-config validation for the hosted terminal server."""

from __future__ import annotations

from typing import TYPE_CHECKING

from provide.telemetry import get_logger
from provide.uterm.server.public_key_text import HMAC_ALGORITHMS, is_public_key_text

if TYPE_CHECKING:
    from provide.uterm.server.models import ServerConfig

logger = get_logger(__name__)

_LOOPBACK_HOSTS = {"127.0.0.1", "localhost", "::1"}

_PLACEHOLDER_AUTH_VALUES = {
    "key",
    "token",
    "secret",
    "secret123",
    "dummy-token",
    "dummy-secret",
    "worker-token",
    "worker-secret",
    "jwt-secret",
    "jwt-secret-key",
}

_PLACEHOLDER_AUTH_MARKERS = (
    "change-me",
    "changeme",
    "placeholder",
    "replace-me",
    "replace_with",
    "replace-with",
)

# Minimum string length for a production-like bearer token or HMAC shared
# secret. 32 chars is the lowest floor that survives all common encodings
# while still corresponding to ≥128 bits of entropy:
#   * raw 32-byte binary token (256 bits)
#   * 16-byte hex-encoded token (128 bits)
#   * 24-byte base64-encoded token (~192 bits)
# RFC 8725 §3.5 recommends ≥256 bits for HS256 keys; the check guards the
# common deployment mistake of "I'll use 'secret' temporarily", not the
# malicious-but-knowledgeable operator.
_MIN_BEARER_TOKEN_CHARS = 32

# Heuristic for "this string is an HMAC shared secret, not a PEM public
# key": PEM blobs always start with the standard armour marker. An HS256
# secret can be any other shape (raw bytes / hex / base64 / urlsafe).
_PEM_PREFIX = "-----BEGIN"


_AUTH_MODES = ("dev_token", "jwt", "header", "api_key", "webhook")


def _is_loopback_host(host: str) -> bool:
    return str(host).strip().lower() in _LOOPBACK_HOSTS


def _is_blank(value: str | None) -> bool:
    """Whether a secret is missing. Whitespace is none: anybody can guess it."""
    return not str(value or "").strip()


def _is_placeholder_auth_value(value: str | None) -> bool:
    if value is None:
        return False
    text = value.strip().lower()
    return text in _PLACEHOLDER_AUTH_VALUES or any(marker in text for marker in _PLACEHOLDER_AUTH_MARKERS)


def _is_low_entropy_bearer(value: str | None) -> bool:
    """True if ``value`` is suspiciously weak for a production bearer token.

    Checks raw character length only — base64 / hex / raw bytes all admit
    a uniform ≥32-char floor that maps to ≥128 bits of attacker work.
    """
    return value is not None and 0 < len(value) < _MIN_BEARER_TOKEN_CHARS


def _is_low_entropy_hmac_secret(value: str | None, algorithms: tuple[str, ...] | list[str]) -> bool:
    """True iff ``value`` is meant as an HMAC shared secret and is too short.

    Returns False for PEM-encoded public keys (which are long by
    construction) or when no HMAC algorithm is configured.
    """
    text = str(value or "").strip()
    if not text or text.startswith(_PEM_PREFIX):
        return False
    if not any(str(a).strip().upper().startswith("HS") for a in algorithms):
        return False
    return len(text) < _MIN_BEARER_TOKEN_CHARS


def _validate_no_placeholder_auth_values(config: ServerConfig, mode: str) -> None:
    production_like = config.auth.require_jwt_in_production or not _is_loopback_host(config.server.host)
    if not production_like:
        return

    if _is_placeholder_auth_value(config.auth.worker_bearer_token):
        raise ValueError(
            f"auth.worker_bearer_token uses a known placeholder value when auth.mode='{mode}'. "
            "Set a high-entropy runtime token."
        )
    if _is_low_entropy_bearer(config.auth.worker_bearer_token):
        raise ValueError(
            f"auth.worker_bearer_token is shorter than {_MIN_BEARER_TOKEN_CHARS} characters when "
            f"auth.mode='{mode}' on a non-loopback host. Use at least 32 chars of high-entropy "
            "material (e.g. `python -c 'import secrets; print(secrets.token_urlsafe(32))'`)."
        )

    if mode == "jwt" and _is_placeholder_auth_value(config.auth.jwt_public_key_pem):
        raise ValueError(
            "auth.jwt_public_key_pem uses a known placeholder value when auth.mode='jwt'. "
            "Set a real JWT public key or HS256 shared secret."
        )
    if mode == "jwt" and _is_low_entropy_hmac_secret(config.auth.jwt_public_key_pem, config.auth.jwt_algorithms):
        raise ValueError(
            f"auth.jwt_public_key_pem is an HMAC shared secret shorter than {_MIN_BEARER_TOKEN_CHARS} "
            "characters. RFC 8725 §3.5 requires HS256 keys ≥256 bits — use a longer secret or switch "
            "to an asymmetric algorithm (RS256/ES256)."
        )

    # L8b: webhook_idp_secret is a primary auth root-of-trust (it authenticates
    # the external IdP's response). Route it through the SAME placeholder +
    # length floor as the worker bearer token / JWT HMAC secret so a value like
    # "changeme" cannot load in a production-like webhook-IdP deployment. Only
    # applies when the webhook IdP is selected and a secret is configured.
    if config.auth.identity_provider == "webhook" and config.auth.webhook_idp_secret:
        if _is_placeholder_auth_value(config.auth.webhook_idp_secret):
            raise ValueError(
                "auth.webhook_idp_secret uses a known placeholder value. Set a high-entropy runtime secret."
            )
        if _is_low_entropy_bearer(config.auth.webhook_idp_secret):
            raise ValueError(
                f"auth.webhook_idp_secret is shorter than {_MIN_BEARER_TOKEN_CHARS} characters when "
                "auth.identity_provider='webhook' on a non-loopback host. Use at least 32 chars of "
                "high-entropy material (e.g. `python -c 'import secrets; print(secrets.token_urlsafe(32))'`)."
            )


def _validate_auth_config(config: ServerConfig) -> None:
    mode = str(config.auth.mode).strip().lower()
    if mode == "dev_token":
        # Stub-IdP path: mints an HS256 key + JWT at startup, writes the
        # token to a 0600 file, and rewrites config.auth so the regular
        # JWT validator runs. Auth code paths collapse to one — no
        # X-Principal/X-Role bypass exists in this mode. This is the
        # safe replacement for the removed ``dev``/``none`` modes.
        from provide.uterm.server.dev_idp import setup_dev_idp

        host = str(config.server.host).strip().lower()
        if not _is_loopback_host(host):
            raise RuntimeError(
                "auth.mode='dev_token' is only permitted when server.host is a loopback address "
                f"(127.0.0.1, localhost, or ::1). Got: {host}"
            )
        setup_dev_idp(config.auth)
        # setup_dev_idp mutated mode → "jwt"; fall through to jwt validation.
        mode = str(config.auth.mode).strip().lower()

    if mode in {"dev", "none"}:
        raise ValueError(
            "AUTH_MODE=dev and 'none' have been removed for security reasons. "
            "Use 'dev_token' for local development or 'jwt' for production."
        )

    if mode not in _AUTH_MODES:
        allowed = ", ".join(map(repr, _AUTH_MODES))
        raise ValueError(f"auth.mode must be one of {allowed}; got: {mode!r}")

    if mode == "header":
        if not config.auth.header_mode_acknowledged:
            raise ValueError(
                "auth.mode='header' requires auth.header_mode_acknowledged=true. "
                "This mode trusts X-Principal/X-Role from all callers — only safe behind a reverse proxy."
            )
        # Finding #4: header-mode auth lets any caller claim any role via
        # X-Uterm-Role.  On a non-loopback bind, that's an authentication
        # bypass unless the operator has explicitly listed the trusted proxy
        # source IPs.  Refuse to start in that configuration.
        bind_host = str(config.server.host).strip().lower()
        trusted_proxy_ips = config.auth.trusted_proxy_ips
        if not _is_loopback_host(bind_host) and not trusted_proxy_ips:
            raise ValueError(
                f"auth.mode='header' on a non-loopback bind ({bind_host!r}) requires "
                "auth.trusted_proxy_ips to be set to the source IP(s) of the trusted "
                "reverse proxy/load balancer.  Without an IP allowlist, any caller "
                "that can reach the listener can claim any role via X-Uterm-Role."
            )
        logger.warning(
            "auth_mode=header: trusting X-Principal/X-Role headers from %s. "
            "This mode MUST run behind a reverse proxy that sets these headers. "
            "Direct exposure allows any client to claim any identity.",
            f"trusted proxy IPs {sorted(trusted_proxy_ips)}" if trusted_proxy_ips else "all callers",
        )
    if config.auth.identity_provider == "webhook" and not config.auth.webhook_idp_url:
        raise ValueError("auth.webhook_idp_url is required when auth.identity_provider='webhook'")
    # All authenticated modes (jwt, header, …) require a worker bearer token.
    if _is_blank(config.auth.worker_bearer_token):
        raise ValueError(f"auth.worker_bearer_token is required when auth.mode='{mode}'")
    _validate_no_placeholder_auth_values(config, mode)
    if mode != "jwt":
        return
    if not config.auth.jwt_algorithms:
        raise ValueError("auth.jwt_algorithms must not be empty when auth.mode='jwt'")
    if any(a.strip().lower() == "none" for a in config.auth.jwt_algorithms):
        raise ValueError("'none' is not permitted in auth.jwt_algorithms")
    if _is_blank(config.auth.jwt_public_key_pem) and not config.auth.jwt_jwks_url:
        raise ValueError("configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'")
    _validate_no_jwt_algorithm_confusion(config)


def _validate_security_config(config: ServerConfig) -> None:
    """Refuse to serve the relaxed (dev) security-header set on a routable bind.

    ``security.mode='dev'`` strips HSTS/CSP/X-Frame-Options. A config copied
    from a dev box to a non-loopback server would silently disable
    clickjacking/HSTS/CSP protection. This mirrors the ``auth.mode='dev_token'``
    loopback guard above: dev-relaxed headers are only permitted on a loopback
    bind, or when the operator explicitly sets
    ``security.dev_mode_acknowledged=true``.
    """
    if str(config.security.mode).strip().lower() != "dev":
        return
    bind_host = str(config.server.host).strip().lower()
    if _is_loopback_host(bind_host) or config.security.dev_mode_acknowledged:
        return
    raise ValueError(
        f"security.mode='dev' on a non-loopback bind ({bind_host!r}) strips HSTS/CSP/"
        "X-Frame-Options, disabling clickjacking/transport/content-injection protection. "
        "Use security.mode='strict', or set security.dev_mode_acknowledged=true to "
        "intentionally serve the relaxed header set on a routable host."
    )


def _validate_environment_profile(config: ServerConfig) -> None:
    """Production assertion: refuse fail-open / unsigned-response IDP on a routable bind.

    When ``environment='production'`` and the bind is NON-loopback, two
    security-weakening webhook-IdP opt-outs are refused:

      * ``auth.webhook_idp_on_failure='viewer'`` — fails open to an anonymous
        viewer when the webhook IdP errors; and
      * ``auth.identity_provider='webhook'`` with
        ``auth.webhook_idp_require_signed_response=false`` — trusts an unsigned
        IdP response that a MITM/compromised transport could forge.

    These are the security-weakening dev opt-outs that the existing
    ``_validate_auth_config`` / ``_validate_security_config`` validators do not
    already loopback-gate. The dev_token and security.mode=dev cases are
    already refused on non-loopback by those validators, so we do not
    re-check them here.

    A loopback bind (the local-default deployment) is exempt: the listener is
    not remotely reachable, so the default ``dev_token`` + default
    ``production`` config still boots on 127.0.0.1.
    """
    if str(config.environment).strip().lower() != "production":
        return
    if _is_loopback_host(config.server.host):
        return
    if str(config.auth.webhook_idp_on_failure).strip().lower() == "viewer":
        raise ValueError(
            "environment='production' on a non-loopback bind refuses "
            "auth.webhook_idp_on_failure='viewer': this fails open to an anonymous "
            "viewer principal whenever the webhook IdP errors (timeout, HTTP error, "
            "network down). Use auth.webhook_idp_on_failure='deny', or set "
            "environment='dev' to intentionally accept the fail-open behaviour."
        )
    # 1f: an unauthenticated IdP RESPONSE on a routable bind is a forgeable-
    # principal risk — a MITM/compromised transport could mint any principal.
    if config.auth.identity_provider == "webhook" and not config.auth.webhook_idp_require_signed_response:
        raise ValueError(
            "environment='production' on a non-loopback bind refuses "
            "auth.identity_provider='webhook' with auth.webhook_idp_require_signed_response=false: "
            "an unsigned IdP response can be forged in transit to mint any principal. Set "
            "auth.webhook_idp_require_signed_response=true (with auth.webhook_idp_secret), or set "
            "environment='dev' to intentionally accept the unverified-response behaviour."
        )


# JWT signing algorithm families. HMAC (HS*) is symmetric: verification uses
# the same shared secret as signing. Asymmetric families verify with a public
# key. Accepting both at once is the classic alg-confusion vulnerability: an
# attacker forges an HS256 token using the *public* key bytes (which are not
# secret) as the HMAC secret, and the server accepts it.


def _validate_no_jwt_algorithm_confusion(config: ServerConfig) -> None:
    """Reject configs that combine HMAC algorithms with asymmetric verification.

    Fires loudly at config-load time (never per-request). A config is rejected
    when an HMAC algorithm (``HS256``/``HS384``/``HS512``) is listed *together
    with* an asymmetric algorithm, **or** alongside an asymmetric verification
    key — a public key in any form (see ``is_public_key_text``) or a JWKS URL. A
    pure-HMAC config that stores its shared secret in ``jwt_public_key_pem`` is
    still permitted, as are pure-asymmetric configs.
    """
    algorithms = [str(a).strip().upper() for a in config.auth.jwt_algorithms]
    has_hmac = any(a in HMAC_ALGORITHMS for a in algorithms)
    if not has_hmac:
        return
    has_asymmetric_alg = any(a not in HMAC_ALGORITHMS for a in algorithms)
    key = config.auth.jwt_public_key_pem
    has_public_key = key is not None and is_public_key_text(key)
    has_jwks = bool(config.auth.jwt_jwks_url)
    if has_asymmetric_alg or has_public_key or has_jwks:
        raise ValueError(
            "auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric "
            "algorithms or an asymmetric verification key (PEM public key / JWKS URL). Accepting "
            "both enables JWT algorithm-confusion forgery — use only HMAC or only asymmetric algorithms."
        )
