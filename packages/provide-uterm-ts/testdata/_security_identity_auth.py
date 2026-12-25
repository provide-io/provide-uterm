#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The sections of ``gen_security_identity_golden.py`` about tokens and startup."""

from __future__ import annotations

import base64
import datetime as dt
import hashlib
import hmac
import json
import os
import tempfile
import warnings
from types import SimpleNamespace
from typing import Any
from unittest import mock

import httpx2
import jwt
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, padding
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature
from cryptography.x509.oid import NameOID

from provide.uterm.server import _http, egress, jwks
from provide.uterm.server.app.auth import _validate_auth_config, _validate_no_jwt_algorithm_confusion
from provide.uterm.server.auth import _JWKS_CLIENT_CACHE, LocalIdentityProvider
from provide.uterm.server.config import config_from_mapping, default_server_config
from provide.uterm.server.models import AuthConfig

# Made for this corpus. Nothing else trusts them.
RSA_PRIVATE = (
    "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQDYA2ltlq/+nwsSzUnmYsCnIgb9"  # pragma: allowlist secret
    "49jTAOTsi1h0k9Mlaej4xZSAo6MxwD6EwadxbLwl9VC7yVgwOJ5Es7uHyrhZCrkciOy0DO/WN3+r"  # pragma: allowlist secret
    "R2MBPWn3fx9qemCZ7qyNqWh6ti4es2SHghiBLjC9waaR+v7fiNrSEEvvPqNXbvLVoHPdtR9jLPHu"  # pragma: allowlist secret
    "8A6ugNcQpcXrryyyKXj+w9SB95tpNmKnvJYMLa1YRJs5jCHOrEwguTUIs0aqB8MwDJ0ODkTl02j/"  # pragma: allowlist secret
    "CJ0vmqo+VGRAXc+2PibZS3aZ4ENKDxn3bDc55Tc/rBlxqmiSe7AJohZQzAW0IHZ7OnF7nLTn6TTd"  # pragma: allowlist secret
    "RHUtuJRSdUdXAgMBAAECggEASRwWga2/kTj5AXsTqPMBa0+7+BA2oWurD1g2LvadPwtye0g787Hu"  # pragma: allowlist secret
    "mPcM8detOVlo8JvvoC8MNv3iqzP9o378F77mWf8JxgKe5ezQvAKkQpYrmEWhN2OF8HN0WVnd77Jb"  # pragma: allowlist secret
    "N67VtntUmdwtSPwSyVOfEb76+J/lY2ra08vMSntM29tC5nsrQYRhWXv9IYEtoDr79kY6Pi9l/OYA"  # pragma: allowlist secret
    "51nH9XIGAlnQqrQlSd+IuvRTVtFn7hsL34+mUUo4mf6zq9Rv1qt75cQcXIFdev7HcSJ9OmftWVZG"  # pragma: allowlist secret
    "vqvTkENqeKNvJT2gMYrdi0vJFI5BP2j38wkHSK/tY4G3J52iXSF3IEO1y6t68QKBgQD7K7cTCIQq"  # pragma: allowlist secret
    "wNRrOULp76jPR+a+nHaZvektLjcryPs9JgWFMiXrlrPTtFLa4w82xPulpdIVLEWYIAEGgYP58qWp"  # pragma: allowlist secret
    "QkyVl+somcHSM1Fne3/CfhX7v2e1ln/2G78SGszUMqbj1sE2da4bh11uiOOw4+UJw79uScOtkFCe"  # pragma: allowlist secret
    "ksHy5FCm6QKBgQDcKqYPIqAptZcEMZ0D1Q3UeSiOxpnFKsB+ZViTbfv+1k0N9JkMViSNXgcObucS"  # pragma: allowlist secret
    "wZOeuWdd7fskOkpwq+9d7mXycmCaaGns+AfumdXVaWSeVqHw+FkvT2c7LF5+JMJmga0eVgiDef4X"  # pragma: allowlist secret
    "mRsJwICweUEXZYPkPCajALBXV2D48cIUPwKBgQCvE4+vMrZ93p+yhd2Al0+B/Mp4fzOkgt4wYhCO"  # pragma: allowlist secret
    "8q89tm0OpSANkaSToxRGAxOtx6zpkCZaH9v66AQO9uR5q4uR6ebcN2LxkAusa50Ilus9NQo5yveN"  # pragma: allowlist secret
    "efSEJl8PTaMNHql6E03mmizcf4S+8ahUuuYB4nJjfANrzjaD8iRDHKajUQKBgQCSEH1g9zDY2w9Y"  # pragma: allowlist secret
    "ie3IeBWXy9W7e0jTBPz2Hhh4nvQa6mPuiULsa04Ot73otmz5BZIBMLHCIDuIml9+hqLkZ2AdTAKJ"  # pragma: allowlist secret
    "DhKQUzE3+7lgv24wmfsQGkNY3s329QWvnIWYahnHUX6Oc2W+lCXa/2qhKaCkfAXXaoybgb58A41j"  # pragma: allowlist secret
    "O0juEwKBgFPQy4AIevTtvKzZrVrfeVuMwUNlpfySTW6Ryw1Suefv2VGdlDerPUxhul1agXbdbiyq"  # pragma: allowlist secret
    "RlISECYMKVJNsXsDWkEWWfDahtvjecX7YxY7Jc5R32IF6kn8xmwHng/p53nUL1YvlNYFiifptt4h"  # pragma: allowlist secret
    "lBoxNe+4IxGIdoxNyJYYwpv+Mx5x"  # pragma: allowlist secret
)
EC_PRIVATE = (
    "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgW/CuTcyURalLaH9e0uOOJ8e2r5Is"  # pragma: allowlist secret
    "oOr15Fpk8xdesIuhRANCAAT+dkhZZnKVy0BOxoB7RPOcDGbPEHQmmz4k7SEBFpmQcFGu/XALeu2t"  # pragma: allowlist secret
    "ldxGVRSwJcsgrp9jbkLGU092VSZNC/gz"  # pragma: allowlist secret
)
JWT_NOW = 1_800_000_000
JWT_SECRET = "a shared secret of more than thirty-two characters"  # noqa: S105  # pragma: allowlist secret
JWT_ALGORITHMS = [None, ["RS256"], ["ES256"], ["RS256", "HS256"], ["ES256", "HS256"], ["HS512"]]
SHORT_JWT_ALGORITHMS = [None, ["RS256"], ["RS256", "HS256"], ["HS512"]]
JWT_SIGNERS = ["HS256", "HS256 stripped", "HS512", "RS256", "ES256", "none"]


class _JwtClock(dt.datetime):
    @classmethod
    def now(cls, tz: dt.tzinfo | None = None) -> _JwtClock:
        return cls.fromtimestamp(JWT_NOW, tz)


def _private_key(text: str) -> Any:
    return serialization.load_der_private_key(base64.b64decode(text), password=None)


def _bare_keys(rsa_key: Any, ec_key: Any, certificate: x509.Certificate, rsa_pem: str) -> dict[str, str]:
    def spelt(data: bytes) -> str:
        return base64.b64encode(data).decode()

    der, spki = serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
    rsa_der, ec_der = rsa_key.public_bytes(der, spki), ec_key.public_bytes(der, spki)
    noise = hashlib.sha512(b"corpus").digest()
    return {
        "bare rsa": spelt(rsa_der),
        "bare rsa in lines": rsa_pem.split("-----")[2],
        "bare rsa without padding": spelt(rsa_der).rstrip("="),
        "bare rsa, URL-safe": base64.urlsafe_b64encode(rsa_der).decode(),
        "bare rsa, PKCS#1": spelt(rsa_key.public_bytes(der, serialization.PublicFormat.PKCS1)),
        "bare ec": spelt(ec_der),
        "bare certificate": spelt(certificate.public_bytes(der)),
        "secret of 32 bytes": spelt(noise[:32]),
        "secret of 48 bytes": spelt(noise[:48]),
        "secret of 64 bytes": spelt(noise),
        "secret of 32 bytes, URL-safe, without padding": base64.urlsafe_b64encode(noise[:32]).decode().rstrip("="),
        "secret that starts like a key": spelt(rsa_der[:32] + noise),
    }


def _jwt_keys() -> dict[str, str]:
    rsa_key, ec_key = _private_key(RSA_PRIVATE), _private_key(EC_PRIVATE)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "corpus")])
    since = dt.datetime(2026, 1, 1, tzinfo=dt.UTC)
    certificate = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(rsa_key.public_key())
        .serial_number(1)
        .not_valid_before(since)
        .not_valid_after(since + dt.timedelta(days=36500))
        .sign(rsa_key, hashes.SHA256())
    )
    spki, pem = serialization.PublicFormat.SubjectPublicKeyInfo, serialization.Encoding.PEM
    rsa_pem = rsa_key.public_key().public_bytes(pem, spki).decode()
    ssh = rsa_key.public_key().public_bytes(serialization.Encoding.OpenSSH, serialization.PublicFormat.OpenSSH).decode()
    return {
        "rsa": rsa_pem,
        "rsa after whitespace": f"\n  {rsa_pem}",
        "rsa after a comment": f"the key:\n{rsa_pem}",
        "ec": ec_key.public_key().public_bytes(pem, spki).decode(),
        "certificate": certificate.public_bytes(pem).decode(),
        "ssh-rsa": ssh,
        "ssh-rsa after whitespace": f"\n  {ssh}",
        "shared secret": JWT_SECRET,
        **_bare_keys(rsa_key.public_key(), ec_key.public_key(), certificate, rsa_pem),
    }


def _jwt(signed: str, secret: str, kid: str | None = None) -> str:
    def part(data: bytes) -> str:
        return base64.urlsafe_b64encode(data).rstrip(b"=").decode()

    algorithm = signed.partition(" ")[0]
    auth = AuthConfig()
    claims = {
        "sub": "mallory",
        "roles": ["admin"],
        "exp": JWT_NOW + 600,
        "iss": auth.jwt_issuer,
        "aud": auth.jwt_audience,
    }
    header = {"alg": algorithm, "typ": "JWT"} | ({} if kid is None else {"kid": kid})
    message = f"{part(json.dumps(header).encode())}.{part(json.dumps(claims).encode())}"
    data = message.encode()
    if algorithm == "RS256":
        signature = _private_key(RSA_PRIVATE).sign(data, padding.PKCS1v15(), hashes.SHA256())
    elif algorithm == "ES256":
        # Deterministic, so the corpus is the same every time.
        ecdsa = ec.ECDSA(hashes.SHA256(), deterministic_signing=True)
        r, s = decode_dss_signature(_private_key(EC_PRIVATE).sign(data, ecdsa))
        signature = r.to_bytes(32) + s.to_bytes(32)
    elif algorithm == "none":
        signature = b""
    else:
        key = secret.strip() if signed.endswith("stripped") else secret
        signature = hmac.new(key.encode(), data, algorithm.replace("HS", "sha")).digest()
    return f"{message}.{part(signature)}"


def jwt_outcome(auth: AuthConfig, token: str) -> str:
    with mock.patch("jwt.api_jwt.datetime", _JwtClock), warnings.catch_warnings():
        warnings.simplefilter("ignore")  # the shared secret is short for HS512
        try:
            principal = LocalIdentityProvider(auth)._principal_from_jwt_token(token)
        except (jwt.PyJWTError, TypeError, ValueError):
            return "refused"
    assert (principal.subject_id, principal.roles) == ("mallory", frozenset({"admin"}))
    return "accepted"


def jwt_cases() -> dict[str, Any]:
    keys = _jwt_keys()
    cases = []
    for key, text in keys.items():
        for algorithms in SHORT_JWT_ALGORITHMS if key.startswith(("bare", "secret")) else JWT_ALGORITHMS:
            auth = AuthConfig(jwt_public_key_pem=text, **({} if algorithms is None else {"jwt_algorithms": algorithms}))
            config = default_server_config()
            config.auth = auth
            try:
                _validate_no_jwt_algorithm_confusion(config)
                startup = "accepted"
            except ValueError:
                startup = "refused"
            for signed in JWT_SIGNERS:
                token = _jwt(signed, text)
                cases.append(
                    {
                        "key": key,
                        "algorithms": algorithms,
                        "startup": startup,
                        "signed": signed,
                        "token": token,
                        "outcome": jwt_outcome(auth, token),
                    }
                )
    return {"now": JWT_NOW, "keys": keys, "cases": cases}


def jwks_cases() -> dict[str, Any]:
    pem = _jwt_keys()["rsa"]
    rsa_jwk = jwt.algorithms.RSAAlgorithm.to_jwk(_private_key(RSA_PRIVATE).public_key(), as_dict=True)
    rsa_jwk = {name: rsa_jwk[name] for name in ("kty", "n", "e")}
    octet = base64.urlsafe_b64encode(JWT_SECRET.encode()).rstrip(b"=").decode()
    pem_octet = base64.urlsafe_b64encode(pem.encode()).rstrip(b"=").decode()
    keys = [
        {**rsa_jwk, "kid": "rsa", "use": "sig"},
        {**rsa_jwk, "kid": "rsa with alg", "use": "sig", "alg": "RS256"},
        {"kty": "oct", "kid": "oct", "use": "sig", "k": octet},
        {"kty": "oct", "kid": "oct that holds the RSA key", "use": "sig", "k": pem_octet},
    ]
    signers = [("RS256", "pem"), ("HS256", "pem"), ("HS256", "secret"), ("HS256", "n"), ("none", "pem")]
    secrets = {"pem": pem, "secret": JWT_SECRET, "n": rsa_jwk["n"]}
    cases = []
    for key in keys:
        for algorithms in (["RS256"], ["RS256", "HS256"], ["HS256"]):
            auth = AuthConfig(jwt_jwks_url="https://idp.invalid/jwks", jwt_algorithms=algorithms)
            for signed, secret in signers:
                token = _jwt(signed, secrets[secret], kid=key["kid"])
                _JWKS_CLIENT_CACHE.clear()
                with mock.patch.object(jwks.JwksClient, "fetch_data", return_value={"keys": keys}):
                    outcome = jwt_outcome(auth, token)
                cases.append(
                    {
                        "kid": key["kid"],
                        "algorithms": algorithms,
                        "signed": signed,
                        "with": secret if signed.startswith("HS") else None,
                        "token": token,
                        "outcome": outcome,
                    }
                )
    _JWKS_CLIENT_CACHE.clear()
    return {"now": JWT_NOW, "keys": keys, "pem": pem, "secret": JWT_SECRET, "cases": cases}


JWKS_FETCH_URL = "https://idp.example/jwks"


def _jwks_fetch_case(name: str, status: int, headers: dict[str, str], body: str, padded_to: int = 0) -> dict[str, Any]:
    requests: list[str] = []

    async def answer(_transport: Any, request: httpx2.Request) -> httpx2.Response:
        requests.append(f"{request.method} {request.url.copy_with(host=request.extensions['sni_hostname'])}")
        assert request.url.host == "10.0.0.1"
        return httpx2.Response(status, headers=headers, content=body.encode().ljust(padded_to))

    with (
        mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", answer),
        mock.patch.object(egress, "_resolve_cached", mock.AsyncMock(return_value=("10.0.0.1",))),
    ):
        try:
            outcome = {"key": jwks.JwksClient(JWKS_FETCH_URL).get_signing_key("k1").key_id}
        except jwt.PyJWKClientError:
            outcome = {"key": None}
    row = {"name": name, "status": status, "headers": headers, "body": body, "padded_to": padded_to}
    return {**row, "requests": requests, **outcome}


# What happens to one key set: seconds since the start, what the issuer publishes
# from then on (null: it is down), and the key ids of the tokens that come then.
JWKS_TIMELINES: list[tuple[str, list[tuple[float, list[str] | None, list[str]]]]] = [
    ("a withdrawn key", [(0, ["k1"], ["k1"]), (299, ["k2"], ["k1"]), (301, ["k2"], ["k1", "k2"])]),
    ("a new key", [(0, ["k1"], ["k1"]), (29, ["k1", "k2"], ["k2", "k1"]), (31, ["k1", "k2"], ["k2", "k1"])]),
    ("a key replaced early", [(0, ["k1"], ["k1"]), (31, ["k2"], ["k2", "k1"])]),
    (
        "made-up key ids",
        [
            (0, ["k1"], ["x1", "x2", "k1", "x3"]),
            (29, ["k1"], ["x4", "x5"]),
            (31, ["k1"], ["x6", "x7", "x8", "k1"]),
            (60, ["k1"], ["x9"]),
            (62, ["k1"], ["x10", "x11"]),
        ],
    ),
    (
        "an issuer that goes down",
        [
            (0, ["k1"], ["k1"]),
            (200, None, ["x1", "x2", "k1"]),
            (204, None, ["x3"]),
            (206, None, ["x4", "x5", "k1"]),
            (299, None, ["k1"]),
            (301, None, ["k1", "k1"]),
            (305, None, ["k1"]),
            (307, ["k1"], ["k1", "x6"]),
        ],
    ),
    ("an issuer that was never up", [(0, None, ["k1", "k1", "x1"]), (4, ["k1"], ["k1"]), (6, ["k1"], ["k1"])]),
]


def _jwks_timeline(name: str, moments: list[tuple[float, list[str] | None, list[str]]]) -> dict[str, Any]:
    public = jwt.algorithms.RSAAlgorithm.to_jwk(_private_key(RSA_PRIVATE).public_key(), as_dict=True)
    clock = SimpleNamespace(now=1000.0)
    published: list[str] | None = None
    fetches = 0

    async def answer(*_args: Any, **_kwargs: Any) -> httpx2.Response:
        nonlocal fetches
        fetches += 1
        if published is None:
            return httpx2.Response(503)
        return httpx2.Response(200, json={"keys": [{**public, "kid": kid} for kid in published]})

    steps = []
    fake_time = SimpleNamespace(monotonic=lambda: clock.now)
    with (
        mock.patch.object(_http, "send_checked", answer),
        mock.patch.object(jwks, "time", fake_time),
        mock.patch("jwt.jwks_client.time", fake_time),
        mock.patch("jwt.jwk_set_cache.time", fake_time),
        mock.patch("jwt.api_jwk.time", fake_time),
    ):
        client = jwks.JwksClient(JWKS_FETCH_URL)
        for at, published, kids in moments:
            clock.now = 1000.0 + at
            for kid in kids:
                before = fetches
                try:
                    found = client.get_signing_key(kid).key_id == kid
                except jwt.PyJWKClientError:
                    found = False
                steps.append(
                    {"at": at, "published": published, "kid": kid, "found": found, "fetched": fetches > before}
                )
    return {"name": name, "steps": steps}


def jwks_cache_cases() -> list[dict[str, Any]]:
    return [_jwks_timeline(name, moments) for name, moments in JWKS_TIMELINES]


def jwks_fetch_cases() -> dict[str, Any]:
    rsa_jwk = jwt.algorithms.RSAAlgorithm.to_jwk(_private_key(RSA_PRIVATE).public_key(), as_dict=True)
    key = {name: rsa_jwk[name] for name in ("kty", "n", "e")}
    good = json.dumps({"keys": [{**key, "kid": "k1", "use": "sig"}]})
    other = json.dumps({"keys": [{**key, "kid": "k2", "use": "sig"}]})
    elsewhere = {"Location": "https://idp.example/elsewhere"}
    limit = _http.MAX_ANSWER_BYTES
    return {
        "url": JWKS_FETCH_URL,
        "resolved": ["10.0.0.1"],
        "limits": {
            "answer_bytes": limit,
            "fetch_s": jwks._FETCH_TIMEOUT_S,
            "lifespan_s": jwks._LIFESPAN_S,
            "unknown_key_cooldown_s": jwks._COOLDOWN_S,
            "failure_backoff_s": jwks._FAILURE_BACKOFF_S,
        },
        "cases": [
            _jwks_fetch_case("a key set on a private network", 200, {}, good),
            _jwks_fetch_case("a key set without the key", 200, {}, other),
            *(_jwks_fetch_case(f"redirect {status}", status, elsewhere, good) for status in (301, 302, 303, 307, 308)),
            *(_jwks_fetch_case(f"status {status}", status, {}, good) for status in (201, 404, 500)),
            _jwks_fetch_case("not JSON", 200, {}, "<html>"),
            _jwks_fetch_case("not an object", 200, {}, "[]"),
            _jwks_fetch_case("no keys", 200, {}, '{"keys": []}'),
            _jwks_fetch_case("as long as may be", 200, {}, good, limit),
            _jwks_fetch_case("one byte longer", 200, {}, good, limit + 1),
        ],
    }


WORKER_TOKEN = "corpus-worker-bearer-value-of-forty-two-ch"  # noqa: S105
HOSTS = ["127.0.0.1", "::1", "localhost", "LOCALHOST", " 127.0.0.1 ", "\tlocalhost\n"]
# Each reads like a loopback address to somebody, and none is taken for one.
ROUTABLE = ["0.0.0.0", "::", "", " ", "127.0.0.2", "[::1]", "0:0:0:0:0:0:0:1", "localhost.", "127.1", "192.0.2.1"]
HEADER = {"mode": "header", "worker_bearer_token": WORKER_TOKEN}
JWT = {"mode": "jwt", "worker_bearer_token": WORKER_TOKEN, "jwt_public_key_pem": JWT_SECRET}
WEBHOOK = {**JWT, "identity_provider": "webhook", "webhook_idp_url": "https://idp.invalid/resolve"}
JWKS_URL = "https://idp.invalid/jwks"
PLACEHOLDERS = [
    *("key", "token", "secret", "secret123", "dummy-token", "dummy-secret", "worker-token", "worker-secret"),
    *("jwt-secret", "jwt-secret-key", " Secret ", "change-me", "changeme", "placeholder", "replace-me"),
    *("REPLACE_WITH_A_REAL_VALUE_OF_ENOUGH_CHARACTERS", "replace-with", f"{'x' * 32}-ChangeMe"),
]
# Around the floor of 32 characters. Whitespace at the ends does not count for a
# signing secret, and does for the other two.
LENGTHS = ["x" * 31, "x" * 32, "x" * 31 + " ", " " + "x" * 32, "\u00e9" * 31, "\u00e9" * 32, "\U0001f511" * 31]


def _startup_settings() -> list[tuple[str, dict[str, Any]]]:
    """Every (bind host, auth settings) the corpus asks about."""
    everywhere = ["127.0.0.1", "0.0.0.0"]
    rows: list[tuple[str, dict[str, Any]]] = []
    for host in HOSTS + ROUTABLE:
        rows.append((host, {"mode": "dev_token"}))
        rows.extend(
            (host, {**HEADER, "header_mode_acknowledged": acknowledged, "trusted_proxy_ips": proxies})
            for acknowledged in (False, True)
            for proxies in ([], ["192.0.2.7"])
        )
        rows.append((host, {**JWT, "jwt_public_key_pem": "short"}))
    for host in everywhere:
        rows.extend((host, {**JWT, "mode": mode}) for mode in ("dev", "none", " DEV ", "None", " JWT "))
        # No request is ever let in by the first two but by an API key. Startup does
        # not look at a signing key nothing will use. The others are no modes.
        for mode in ("api_key", "webhook", "", "unheard-of"):
            rows.append((host, {"mode": mode, "worker_bearer_token": WORKER_TOKEN}))
            rows.append((host, {"mode": mode, "worker_bearer_token": WORKER_TOKEN, "jwt_public_key_pem": "short"}))
            rows.append((host, {"mode": mode}))
        for base in (JWT, {**HEADER, "header_mode_acknowledged": True, "trusted_proxy_ips": ["192.0.2.7"]}):
            rows.extend((host, {**base, "worker_bearer_token": token}) for token in (None, "", " ", " " * 40))
            rows.extend((host, {**base, "worker_bearer_token": token}) for token in PLACEHOLDERS + LENGTHS)
        rows.extend((host, {**JWT, "jwt_public_key_pem": key}) for key in (None, "", " ", " " * 40))
        rows.extend((host, {**JWT, "jwt_public_key_pem": key}) for key in PLACEHOLDERS + LENGTHS)
        # The floor is for signing secrets: not for a key that is no secret.
        rows.extend(
            (host, {**JWT, "jwt_public_key_pem": key, "jwt_algorithms": algorithms})
            for key in ("short", "-----BEGIN X")
            for algorithms in (["HS512"], ["RS256"], [" hs256 "], ["RS256", "HS256"])
        )
        rows.extend(
            (host, {**JWT, "jwt_algorithms": algorithms})
            for algorithms in ([], ["none"], [" NONE "], ["HS256", "none"], ["RS256"], ["HS256", "ES256"])
        )
        rows.extend(
            (host, {**JWT, "jwt_public_key_pem": key, "jwt_jwks_url": JWKS_URL, "jwt_algorithms": algorithms})
            for key in (None, " ")
            for algorithms in (["RS256"], ["HS256"])
        )
        rows.extend(
            (host, {**WEBHOOK, "webhook_idp_secret": secret}) for secret in (None, " ", *PLACEHOLDERS, *LENGTHS)
        )
        # Unsigned answers need no secret; one that is there is held to the same.
        rows.extend(
            (host, {**WEBHOOK, "webhook_idp_require_signed_response": False, "webhook_idp_secret": secret})
            for secret in (None, "short", "x" * 32)
        )
        rows.append((host, {**JWT, "webhook_idp_secret": "short"}))
        # A webhook to ask, and no place to ask it at: nobody else answers for it.
        rows.extend(
            (host, {**WEBHOOK, "webhook_idp_secret": WORKER_TOKEN, "webhook_idp_url": url} | settings)
            for url in (None, "")
            for settings in ({}, {"mode": "api_key"}, {"webhook_idp_require_signed_response": False})
        )
    # The switch that asks for on loopback what a routable bind always gets.
    strict = {"require_jwt_in_production": True}
    rows.extend(
        ("127.0.0.1", {**settings, **strict})
        for settings in (
            {"mode": "dev_token"},
            {**HEADER, "header_mode_acknowledged": True},
            JWT,
            {**JWT, "worker_bearer_token": "short"},
            {**JWT, "worker_bearer_token": "changeme"},
            {**JWT, "jwt_public_key_pem": "short"},
            {**JWT, "jwt_public_key_pem": "changeme"},
            {**WEBHOOK, "webhook_idp_secret": "short"},
            {**WEBHOOK, "webhook_idp_secret": "changeme"},
        )
    )
    return rows


def _startup_case(host: str, auth: dict[str, Any]) -> dict[str, Any]:
    error = None
    try:
        _validate_auth_config(config_from_mapping({"server": {"host": host}, "auth": auth}))
    except (ValueError, RuntimeError) as exc:
        error = str(exc)
    for name in ("worker_bearer_token", "jwt_public_key_pem", "webhook_idp_secret"):
        # Those as short as a word of the text are left out: they prove nothing.
        secret = str(auth.get(name) or "").strip()
        assert len(secret) < 16 or secret not in str(error), name
    return {"host": host, "auth": auth, "error": error}


def startup_cases() -> list[dict[str, Any]]:
    with tempfile.TemporaryDirectory() as home:
        isolated = {"HOME": home, "XDG_CACHE_HOME": f"{home}/cache", "UTERM_DEV_TOKEN_PATH": f"{home}/dev_token"}
        with mock.patch.dict(os.environ, isolated):
            return [_startup_case(*row) for row in _startup_settings()]
