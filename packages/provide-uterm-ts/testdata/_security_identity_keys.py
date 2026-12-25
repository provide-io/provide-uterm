#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The ``jwt_key_kinds`` section of ``security_identity``: tokens under every kind of public key."""

from __future__ import annotations

import base64
import hashlib
import json
from typing import Any
from unittest import mock

import jwt
from _security_identity_auth import JWT_NOW, jwt_outcome
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, ed448, ed25519, x25519
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature

from provide.uterm.server import jwks
from provide.uterm.server.auth import _JWKS_CLIENT_CACHE
from provide.uterm.server.models import AuthConfig

CURVES: dict[str, tuple[ec.EllipticCurve, str, hashes.HashAlgorithm]] = {
    "P-256": (ec.SECP256R1(), "ES256", hashes.SHA256()),
    "P-384": (ec.SECP384R1(), "ES384", hashes.SHA384()),
    "P-521": (ec.SECP521R1(), "ES512", hashes.SHA512()),
    "secp256k1": (ec.SECP256K1(), "ES256K", hashes.SHA256()),
}
# What a server may be told to accept.
ALGORITHMS = [["EdDSA"], ["ES256K"], ["ES256"], ["ES384", "ES512"], ["RS256", "EdDSA", "ES256", "ES256K"], ["RS256"]]


def _seed(name: str, length: int) -> bytes:
    return hashlib.shake_256(name.encode()).digest(length)


def _private_keys() -> dict[str, Any]:
    keys: dict[str, Any] = {
        "Ed25519": ed25519.Ed25519PrivateKey.from_private_bytes(_seed("Ed25519", 32)),
        "Ed448": ed448.Ed448PrivateKey.from_private_bytes(_seed("Ed448", 57)),
    }
    for name, (curve, _algorithm, _digest) in CURVES.items():
        keys[name] = ec.derive_private_key(int.from_bytes(_seed(name, 31)), curve)
    return keys


def _sign(key: Any, algorithm: str, data: bytes) -> bytes:
    if not isinstance(key, ec.EllipticCurvePrivateKey):
        signature: bytes = key.sign(data)
        return signature
    digest = next(digest for _curve, name, digest in CURVES.values() if name == algorithm)
    r, s = decode_dss_signature(key.sign(data, ec.ECDSA(digest, deterministic_signing=True)))
    size = (key.key_size + 7) // 8
    return r.to_bytes(size) + s.to_bytes(size)


def _part(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def _token(key: Any, algorithm: str, kid: str | None) -> str:
    defaults = AuthConfig()
    claims = {
        "sub": "mallory",
        "roles": ["admin"],
        "exp": JWT_NOW + 600,
        "iss": defaults.jwt_issuer,
        "aud": defaults.jwt_audience,
    }
    header = {"alg": algorithm, "typ": "JWT"} | ({} if kid is None else {"kid": kid})
    message = f"{_part(json.dumps(header).encode())}.{_part(json.dumps(claims).encode())}"
    return f"{message}.{_part(_sign(key, algorithm, message.encode()))}"


def _jwk(name: str, key: Any) -> dict[str, Any]:
    if name in CURVES:
        made = jwt.algorithms.ECAlgorithm.to_jwk(key.public_key(), as_dict=True)
        return {field: made[field] for field in ("kty", "crv", "x", "y")}
    raw = key.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
    return {"kty": "OKP", "crv": name, "x": _part(raw)}


def _key_set(private: dict[str, Any]) -> list[dict[str, Any]]:
    keys = [{**_jwk(name, key), "kid": name, "use": "sig"} for name, key in private.items()]
    exchange = x25519.X25519PrivateKey.from_private_bytes(_seed("X25519", 32))
    ed, p256 = _jwk("Ed25519", private["Ed25519"]), _jwk("P-256", private["P-256"])
    return [
        *keys,
        {**ed, "kid": "Ed25519, with alg", "use": "sig", "alg": "EdDSA"},
        {**_jwk("Ed448", private["Ed448"]), "kid": "Ed448, with alg", "use": "sig", "alg": "EdDSA"},
        {**ed, "kid": "Ed25519, for encryption", "use": "enc"},
        {**ed, "kid": "Ed25519, with the alg of another kind", "use": "sig", "alg": "ES256"},
        {**ed, "kid": "Ed25519, half of it", "use": "sig", "x": ed["x"][:20]},
        {**ed, "kid": "Ed25519 that calls itself Ed448", "use": "sig", "crv": "Ed448"},
        {**_jwk("X25519", exchange), "kid": "X25519", "use": "sig"},
        {**p256, "kid": "P-256, with alg", "use": "sig", "alg": "ES256"},
        {**p256, "kid": "P-256, not on the curve", "use": "sig", "y": p256["x"]},
    ]


def _algorithms_for(name: str) -> list[str]:
    """What a key can sign as; an elliptic curve's key under its own algorithm and one other's."""
    if name not in CURVES:
        return ["EdDSA"]
    own = CURVES[name][1]
    return [own, "ES256" if own == "ES256K" else "ES256K"] if CURVES[name][0].key_size == 256 else [own]


def key_kind_cases() -> dict[str, Any]:
    private = _private_keys()
    spki, pem = serialization.PublicFormat.SubjectPublicKeyInfo, serialization.Encoding.PEM
    pems = {name: key.public_key().public_bytes(pem, spki).decode() for name, key in private.items()}
    key_set = _key_set(private)
    cases = []
    for name, key in private.items():
        for signed in _algorithms_for(name):
            token = _token(key, signed, None)
            for algorithms in ALGORITHMS:
                auth = AuthConfig(jwt_public_key_pem=pems[name], jwt_algorithms=algorithms)
                row = {"pem": name, "algorithms": algorithms, "signed": signed, "token": token}
                cases.append({**row, "outcome": jwt_outcome(auth, token)})
    published = []
    for entry in key_set:
        # A key that is spoilt is spoilt for whoever signed with the sound one.
        signer = next((name for name in private if entry["kid"].startswith(name)), "Ed25519")
        for signed in _algorithms_for(signer):
            token = _token(private[signer], signed, entry["kid"])
            for algorithms in ALGORITHMS:
                auth = AuthConfig(jwt_jwks_url="https://idp.invalid/jwks", jwt_algorithms=algorithms)
                _JWKS_CLIENT_CACHE.clear()
                with mock.patch.object(jwks.JwksClient, "fetch_data", return_value={"keys": key_set}):
                    outcome = jwt_outcome(auth, token)
                row = {"kid": entry["kid"], "algorithms": algorithms, "signed": signed, "token": token}
                published.append({**row, "outcome": outcome})
    _JWKS_CLIENT_CACHE.clear()
    return {"now": JWT_NOW, "pems": pems, "cases": cases, "keys": key_set, "jwks_cases": published}
