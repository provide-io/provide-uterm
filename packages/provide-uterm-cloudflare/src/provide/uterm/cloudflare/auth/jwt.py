from __future__ import annotations

import asyncio
import base64
import math
import re
import time
from typing import TYPE_CHECKING, Any, cast

from provide.uterm.json_nesting import loads
from provide.uterm.server.api_keys import canonical_tenant_id
from provide.uterm.server.bridge.identity import Principal

# Module-level JWKS cache: url → (fetched_at, jwks_dict).
# Avoids a network round-trip on every authenticated request within the same
# V8 isolate lifetime.  The cache is per-isolate (not shared across requests
# in different isolates), so the TTL only matters within a single long-lived isolate.
_JWKS_CACHE: dict[str, tuple[float, dict[str, Any]]] = {}
_JWKS_CACHE_TTL_S: float = 60.0
# How long a set is still served when it cannot be refreshed, counted from its
# fetch: a flapping endpoint does not take down authentication, and a withdrawn
# key does not outlive this however long the endpoint is down. The server
# believes a set for as long.
_JWKS_STALE_MAX_S: float = 300.0
# How long a fetch may take in all, and how long its answer may be.
_JWKS_FETCH_TIMEOUT_S: float = 10.0
_JWKS_MAX_BYTES = 1 << 20
# How long after a failed fetch no other is attempted, so that a known-bad
# endpoint is not re-hit on every request.
_JWKS_NEGATIVE_TTL_S: float = 5.0
# url → monotonic deadline before which a failed refresh will not be retried.
_JWKS_RETRY_AFTER: dict[str, float] = {}

# Detect CF Workers (Pyodide) runtime once at import time.
_IN_CF_RUNTIME = False
_js_crypto: Any = None
_to_js: Any = None
_js_object: Any = None
try:
    import js as _js_mod  # type: ignore[import-not-found]  # pragma: no cover  # ty:ignore[unresolved-import]

    _js_crypto = _js_mod.crypto  # pragma: no cover
    _js_object = _js_mod.Object  # pragma: no cover
    from pyodide.ffi import to_js  # pragma: no cover

    _to_js = to_js  # pragma: no cover

    _IN_CF_RUNTIME = True  # pragma: no cover
except ImportError:
    # Not running under Pyodide: keep the pure-Python defaults set above.
    pass

if TYPE_CHECKING:
    from provide.uterm.cloudflare.config import JwtConfig
else:
    JwtConfig = Any


class JwtValidationError(ValueError):
    pass


# What a number of JSON is exact up to.
_MAX_SAFE_INTEGER = (1 << 53) - 1
_ADMIN_SESSION_SCOPE = re.compile(r"[A-Za-z0-9_-]{1,128}")
# No claim, which is something else than one of null.
_NOT_SAID = object()


def _b64url_decode(data: str) -> bytes:
    """Decode base64url without padding."""
    padding = 4 - len(data) % 4
    if padding != 4:
        data += "=" * padding
    return base64.urlsafe_b64decode(data)


def _parse_jwt_parts(token: str) -> tuple[dict[str, Any], dict[str, Any], bytes, bytes]:
    """Split a JWT into (header, payload, signature, signing_input)."""
    parts = token.split(".")
    if len(parts) != 3:
        raise JwtValidationError("malformed JWT: expected 3 parts")
    header = loads(_b64url_decode(parts[0]))
    payload = loads(_b64url_decode(parts[1]))
    signature = _b64url_decode(parts[2])
    signing_input = f"{parts[0]}.{parts[1]}".encode()
    return header, payload, signature, signing_input


async def _request_jwks(url: str) -> dict[str, Any]:
    """Fetch the key set at *url*, without a cache.

    Whoever answers signs tokens for anybody, so the answer counts only if it
    comes from the URL that is configured: no redirect is followed. It has to be
    a 200, and it is limited in time and length.
    """
    # The URL is the operator's; this holds urllib to what it is meant for.
    if not url.startswith(("http://", "https://")):
        raise ValueError("JWKS URL must be http(s)")
    try:
        import js  # ty:ignore[unresolved-import]
    except ImportError:
        # Outside a Worker: tests and local development.
        answer = await asyncio.wait_for(asyncio.to_thread(_read_with_urllib, url), _JWKS_FETCH_TIMEOUT_S)
    else:
        answer = await _read_with_js(js, url)
    result = loads(answer)
    if not isinstance(result, dict):
        raise ConnectionError("the JWKS endpoint answered no key set")
    return result


async def _read_with_js(js: Any, url: str) -> bytes:
    # Not redirect="error", which a Worker does not know.
    signal = js.AbortSignal.timeout(_JWKS_FETCH_TIMEOUT_S * 1000)
    response = await js.fetch(url, redirect="manual", signal=signal)
    if response.status != 200:
        raise ConnectionError(f"the JWKS endpoint answered {response.status}")
    answer = b""
    if response.body is None:
        return answer
    reader = response.body.getReader()
    while not (part := await reader.read()).done:
        answer += bytes(part.value.to_py())
        if len(answer) > _JWKS_MAX_BYTES:
            await reader.cancel()
            raise ConnectionError(f"the JWKS endpoint's answer is longer than {_JWKS_MAX_BYTES} bytes")
    return answer


def _read_with_urllib(url: str) -> bytes:
    import urllib.request  # here, for a Worker has no use for it

    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *_args: Any, **_kwargs: Any) -> None:
            return None

    request = urllib.request.Request(url, headers={"User-Agent": "provide-uterm/1.0"})  # noqa: S310  # scheme checked by the caller
    opener = urllib.request.build_opener(NoRedirect)
    with opener.open(request, timeout=_JWKS_FETCH_TIMEOUT_S) as response:
        if response.status != 200:
            raise ConnectionError(f"the JWKS endpoint answered {response.status}")
        answer: bytes = response.read(_JWKS_MAX_BYTES + 1)
    if len(answer) > _JWKS_MAX_BYTES:
        raise ConnectionError(f"the JWKS endpoint's answer is longer than {_JWKS_MAX_BYTES} bytes")
    return answer


async def _fetch_jwks(url: str) -> dict[str, Any]:
    """Fetch JWKS with a per-isolate TTL cache and stale-on-error fallback.

    On a cache miss or TTL expiry we attempt a refresh. If that refresh fails
    but a previously-fetched copy is still held, the stale copy is served, until
    it is ``_JWKS_STALE_MAX_S`` old — so a transient or flapping JWKS endpoint
    cannot take down all authentication. Without such a copy the error propagates.
    Either way no other attempt is made for ``_JWKS_NEGATIVE_TTL_S``.
    """
    now = time.monotonic()
    fetched_at, held = _JWKS_CACHE.get(url, (-math.inf, None))
    if held is not None and now - fetched_at < _JWKS_CACHE_TTL_S:
        return held
    if now >= _JWKS_RETRY_AFTER.get(url, -math.inf):
        try:
            result = await _request_jwks(url)
        except Exception:
            now = time.monotonic()  # a fetch that hung has taken its time
            _JWKS_RETRY_AFTER[url] = now + _JWKS_NEGATIVE_TTL_S
            if held is None or now - fetched_at >= _JWKS_STALE_MAX_S:
                raise
            return held
    elif held is not None and now - fetched_at < _JWKS_STALE_MAX_S:
        return held
    else:
        raise ConnectionError("the signing keys could not be fetched a moment ago")

    _JWKS_CACHE[url] = (time.monotonic(), result)
    _JWKS_RETRY_AFTER.pop(url, None)
    return result


def _find_jwk(jwks_data: dict[str, Any], kid: str | None, alg: str | None) -> dict[str, Any]:
    """Find a matching JWK from JWKS data by kid or algorithm."""
    keys = jwks_data.get("keys", [])
    if not keys:
        raise JwtValidationError("JWKS contains no keys")
    for key in keys:
        if kid is not None:
            if key.get("kid") == kid:
                return dict(key)
        else:
            key_alg = key.get("alg")
            if alg is None or key_alg is None or key_alg == alg:
                return dict(key)
    raise JwtValidationError("no matching key found in JWKS")


async def _verify_web_crypto(
    token: str, config: JwtConfig
) -> dict[str, Any]:  # pragma: no cover — requires Pyodide runtime
    """Verify and decode a JWT using the Web Crypto API (CF Workers / Pyodide).

    Returns the validated claims dict.
    """
    header, payload, signature, signing_input = _parse_jwt_parts(token)

    alg = header.get("alg")
    if alg not in config.algorithms:
        raise JwtValidationError(f"unsupported algorithm: {alg}")

    if alg != "RS256":
        raise JwtValidationError(f"Web Crypto path only supports RS256, got {alg}")

    if not config.jwks_url:
        raise JwtValidationError("Web Crypto verification requires jwks_url")

    jwks_data = await _fetch_jwks(config.jwks_url)
    jwk_dict = _find_jwk(jwks_data, header.get("kid"), alg)

    algo_obj = _to_js(
        {"name": "RSASSA-PKCS1-v1_5", "hash": "SHA-256"}, dict_converter=_js_object.fromEntries
    )  # pragma: no cover
    crypto_key = await _js_crypto.subtle.importKey(  # pragma: no cover
        "jwk",
        _to_js(jwk_dict, dict_converter=_js_object.fromEntries),
        algo_obj,
        False,
        _to_js(["verify"]),
    )

    valid = await _js_crypto.subtle.verify(  # pragma: no cover
        "RSASSA-PKCS1-v1_5",
        crypto_key,
        _to_js(signature),
        _to_js(signing_input),
    )
    if not valid:  # pragma: no cover
        raise JwtValidationError("signature verification failed")

    _validate_claims(payload, config)
    return payload


def _leeway(config: JwtConfig) -> int:
    """By how many seconds the clocks may differ."""
    return max(0, int(config.clock_skew_seconds))


def _validate_claims(payload: dict[str, Any], config: JwtConfig) -> None:
    """Validate standard JWT claims (exp, nbf, iss, aud)."""
    now = time.time()
    leeway = _leeway(config)
    _check_exp(payload, now, leeway)
    _check_nbf(payload, now, leeway)
    _check_issuer(payload, config)
    _check_audience(payload, config)


def _check_exp(payload: dict[str, Any], now: float, leeway: int) -> None:
    exp = payload.get("exp")
    if exp is None:
        raise JwtValidationError("missing exp claim")
    if isinstance(exp, bool) or not isinstance(exp, (int, float)) or not math.isfinite(exp):
        raise JwtValidationError("invalid exp claim")
    if now > exp + leeway:
        raise JwtValidationError("token has expired")


def _signed_in_until(claims: dict[str, Any], leeway: int) -> int | None:
    """When whatever was opened with a token ends, in seconds since 1970.

    To the whole second, in every implementation, and ``None`` if a number of
    JSON cannot say it. That there is an ``exp``, and a number, is looked at
    where the token is.
    """
    if "exp" not in claims:
        return None
    end = int(claims["exp"]) + leeway
    return end if end <= _MAX_SAFE_INTEGER else None


def _check_nbf(payload: dict[str, Any], now: float, leeway: int) -> None:
    nbf = payload.get("nbf")
    if nbf is not None and now < nbf - leeway:
        raise JwtValidationError("token not yet valid")


def _check_issuer(payload: dict[str, Any], config: JwtConfig) -> None:
    if config.issuer and payload.get("iss") != config.issuer:
        raise JwtValidationError("invalid issuer")


def _check_audience(payload: dict[str, Any], config: JwtConfig) -> None:
    if not config.audience:
        return
    aud = payload.get("aud")
    expected = config.audience
    if isinstance(aud, list):
        if expected not in aud:
            raise JwtValidationError("invalid audience")
    elif aud != expected:
        raise JwtValidationError("invalid audience")


async def _resolve_signing_key(token: str, config: JwtConfig) -> Any:
    """Return the signing key to use for *token* based on *config*.

    Supports both static PEM keys and JWKS URLs (key rotation / RS256 / ES256).
    Uses async HTTP for JWKS so the V8 isolate is never blocked.
    """
    import jwt as _jwt

    if config.jwks_url:
        jwks_data = await _fetch_jwks(config.jwks_url)
        try:
            jwks = _jwt.PyJWKSet.from_dict(jwks_data)
        except Exception as exc:
            raise JwtValidationError(f"no matching key found in JWKS: {exc}") from exc
        headers = _jwt.get_unverified_header(token)
        kid = headers.get("kid")
        alg = headers.get("alg")
        for key in jwks.keys:
            if kid is not None:
                if key.key_id == kid:
                    return key.key
            else:
                key_alg = getattr(key, "algorithm_name", None)
                if alg is None or key_alg is None or key_alg == alg:
                    return key.key
        raise JwtValidationError("no matching key found in JWKS")
    if config.public_key_pem:
        return config.public_key_pem
    raise JwtValidationError("jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode")


async def _verify_pyjwt(token: str, config: JwtConfig) -> dict[str, Any]:
    """Verify and decode a JWT using PyJWT (tests / local dev)."""
    # PyJWT parses the parts itself, so their nesting is checked first.
    _parse_jwt_parts(token)
    import jwt
    from jwt import InvalidTokenError

    from provide.uterm.server.public_key_text import algorithms_for_key

    key = await _resolve_signing_key(token, config)

    options = {
        "verify_aud": bool(config.audience),
        "verify_iss": bool(config.issuer),
        "require": ["sub", "exp"],
    }
    try:
        claims: dict[str, Any] = jwt.decode(
            token,
            key,
            algorithms=algorithms_for_key(key, config.algorithms),
            issuer=config.issuer,
            audience=config.audience,
            options=cast("Any", options),  # PyJWT Options stub is narrower than accepted runtime dict.
            leeway=_leeway(config),
        )
    except InvalidTokenError as exc:
        raise JwtValidationError(str(exc)) from exc

    return claims


async def decode_jwt(token: str, config: JwtConfig) -> Principal:
    # No dev/none bypass: every principal must come from a cryptographically
    # verified token. The worker is always internet-facing.
    if not config.public_key_pem and not config.jwks_url:
        raise JwtValidationError("missing jwt public key")

    try:
        if _IN_CF_RUNTIME:
            claims = await _verify_web_crypto(token, config)  # pragma: no cover
        else:
            claims = await _verify_pyjwt(token, config)
    except JwtValidationError:
        raise
    except Exception as exc:
        raise JwtValidationError(f"failed to verify token: {exc}") from exc
    return _principal_from_claims(claims, config)


def _principal_from_claims(claims: dict[str, Any], config: JwtConfig) -> Principal:
    """Whom a verified token is about, and what they may do."""
    sub = str(claims.get("sub") or "")
    common_name = str(claims.get("common_name") or "")
    # CF Access service-token JWTs carry a ``common_name`` claim and no human
    # ``email`` claim. The presence of ``email`` (or any human identity) means a
    # user token, never a service token — so it can never be elevated as one.
    has_email = bool(claims.get("email"))
    is_service_token = bool(common_name) and not has_email

    if not sub:
        # Fall back to common_name as the subject for service tokens.
        sub = common_name
    if not sub:
        raise JwtValidationError("missing sub")

    # Service tokens get admin ONLY when explicitly opted in via config; an empty
    # ``sub`` or a bare ``common_name`` is too weak a signal to auto-grant admin.
    if is_service_token and getattr(config, "jwt_service_token_admin", False):
        roles: tuple[str, ...] = ("admin",)
    else:
        roles = _extract_roles(claims, config)
        if _is_an_admin_by_address(claims, config):
            roles = (*roles, "admin")
    scope = _admin_session_scope(claims, config)
    # What somebody is everywhere. Whoever is an admin of one session only is none there.
    everywhere = frozenset(roles) - ({"admin"} if scope is not None else set())
    issuer = claims.get("iss")
    return Principal(
        subject_id=sub,
        tenant_id=_tenant(claims, config),
        roles=everywhere,
        admin_session_scope=scope if "admin" in roles else None,
        # Two issuers may each have somebody of one name.
        claims={"iss": issuer} if isinstance(issuer, str) else {},
        signed_in_until=_signed_in_until(claims, _leeway(config)),
    )


def _is_an_admin_by_address(claims: dict[str, Any], config: JwtConfig) -> bool:
    """Whether a person's token has one of the addresses that ``JWT_ADMIN_EMAILS`` lists.

    Whole addresses are compared, in lower case. One that the identity provider
    says it did not verify is anybody's, and a service has none.
    """
    email = claims.get("email")
    if not isinstance(email, str) or not email.isascii() or claims.get("common_name"):
        return False
    verified = (_claim(claims, "email_verified"), _claim(claims, "custom.email_verified"))
    return all(said is None or said is True or said == "true" for said in verified) and (
        email.strip().lower() in config.jwt_admin_emails
    )


def _claim(claims: object, name: str, *, missing: Any = None) -> Any:
    """The claim of that *name*, which may be the path to one below others, as ``custom.roles``, or *missing*.

    Cloudflare Access puts what an identity provider says below ``custom``. A
    name may have dots of its own, as that of ``https://example.com/roles``: a
    claim whose name is all that is left of the path comes first.
    """
    if not isinstance(claims, dict):
        return missing
    if name in claims:
        return claims[name]
    first, dot, below = name.partition(".")
    return _claim(claims.get(first), below, missing=missing) if dot else missing


def _tenant(claims: dict[str, Any], config: JwtConfig) -> str | None:
    """The tenant that the token says, ``None`` if it says none.

    As on the hosted server. One that cannot be was meant to confine whoever
    holds the token, so the token is refused.
    """
    raw = _claim(claims, config.jwt_tenant_claim)
    said = "" if raw is None else str(raw).strip()
    tenant = canonical_tenant_id(said)
    if said and tenant is None:
        raise JwtValidationError(f"invalid {config.jwt_tenant_claim} claim")
    return tenant


def _admin_session_scope(claims: dict[str, Any], config: JwtConfig) -> str | None:
    """The only session that a token's admin role is for, or ``None`` if it is for all.

    As on the hosted server. A claim that cannot be read was meant to confine
    the role too, so the token is refused, also if it is null.
    """
    name = config.jwt_admin_session_scope_claim
    raw = _claim(claims, name, missing=_NOT_SAID)
    if raw is _NOT_SAID:
        return None
    scope = raw.strip() if isinstance(raw, str) else ""
    if not _ADMIN_SESSION_SCOPE.fullmatch(scope):
        raise JwtValidationError(f"invalid {name} claim")
    return scope


def _parse_roles_claim(raw: object) -> tuple[str, ...]:
    """Parse a roles claim value (string, list, or other) into a tuple."""
    if isinstance(raw, str):
        return tuple(part.strip() for part in raw.split(",") if part.strip())
    if isinstance(raw, list):
        return tuple(str(role) for role in raw)
    return ()


def _apply_role_map(roles: tuple[str, ...], config: JwtConfig) -> tuple[str, ...]:
    """Apply group→role mapping and default role fallback."""
    role_map: dict[str, str] = getattr(config, "jwt_role_map", {}) or {}
    if role_map:
        roles = tuple(role_map.get(r, r) for r in roles)
    if not roles:
        roles = (getattr(config, "jwt_default_role", "viewer") or "viewer",)
    return roles


def _extract_roles(claims: dict[str, Any], config: JwtConfig) -> tuple[str, ...]:
    """Extract roles from JWT claims with fallback to scopes."""
    roles = _parse_roles_claim(_claim(claims, config.jwt_roles_claim))
    if not roles:
        raw_scope = _claim(claims, config.jwt_scopes_claim)
        if isinstance(raw_scope, str) and raw_scope:
            roles = tuple(part.strip() for part in raw_scope.split() if part.strip())
    return _apply_role_map(roles, config)


def resolve_role(principal: Principal) -> str:
    """The highest role that a principal has everywhere."""
    role_set = set(principal.roles)
    if "admin" in role_set:
        return "admin"
    if "operator" in role_set:
        return "operator"
    return "viewer"


def extract_bearer_or_cookie(request: object) -> str | None:
    """Extract a JWT from the Authorization: Bearer header or CF_Authorization cookie.

    Used by both the Default worker (entry.py) and the SessionRuntime DO
    (session_runtime.py).  Browser WebSockets cannot send custom headers, so
    the CF_Authorization cookie is the only auth mechanism available for WS
    upgrade requests protected by Cloudflare Access.
    """
    try:
        auth_header = str(request.headers.get("Authorization") or "")  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        if auth_header.lower().startswith("bearer "):
            token = auth_header[7:].strip()
            if token:
                return token
    except Exception:
        # Authorization header missing or malformed: fall through to the cookie lookup.
        pass
    try:
        cookie_header = str(request.headers.get("Cookie") or "")  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        for part in cookie_header.split(";"):
            name, _, value = part.strip().partition("=")
            if name.strip() == "CF_Authorization" and value.strip():
                return value.strip()
    except Exception:
        # Cookie header missing or malformed: treat as no token (None) below.
        pass
    return None
