#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A public key is no secret: a token "signed" with its text proves nothing."""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import time
from datetime import UTC, datetime, timedelta
from typing import Any

import jwt
import pytest
from cryptography import x509
from cryptography.hazmat.primitives.asymmetric import ec, rsa
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.hashes import SHA256
from cryptography.hazmat.primitives.serialization import Encoding, NoEncryption, PrivateFormat, PublicFormat
from cryptography.x509.oid import NameOID

from provide.uterm.server.app.auth import _validate_no_jwt_algorithm_confusion
from provide.uterm.server.auth import LocalIdentityProvider
from provide.uterm.server.config import default_server_config
from provide.uterm.server.models import AuthConfig
from provide.uterm.server.public_key_text import algorithms_for_key, is_public_key_text

_KEY = rsa.generate_private_key(65537, 2048).public_key()
SSH = _KEY.public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH).decode()
PEM = _KEY.public_bytes(Encoding.PEM, PublicFormat.SubjectPublicKeyInfo).decode()


def _certificate() -> bytes:
    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "test")])
    since = datetime(2026, 1, 1, tzinfo=UTC)
    built = x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
    built = built.serial_number(1).not_valid_before(since).not_valid_after(since + timedelta(days=1))
    return built.sign(key, SHA256()).public_bytes(Encoding.DER)


SPKI = _KEY.public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)
PKCS1 = _KEY.public_bytes(Encoding.DER, PublicFormat.PKCS1)
EC_SPKI = (
    ec.generate_private_key(ec.SECP256R1()).public_key().public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)
)
ED_SPKI = Ed25519PrivateKey.generate().public_key().public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)


def _b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


PUBLIC = [
    pytest.param(_b64(SPKI), id="a bare key"),
    pytest.param(PEM.split("-----")[2], id="the body of a PEM"),
    pytest.param(_b64(SPKI).rstrip("="), id="a bare key without padding"),
    pytest.param(base64.urlsafe_b64encode(SPKI).decode(), id="a bare key, URL-safe"),
    pytest.param(_b64(PKCS1), id="a bare PKCS#1 key"),
    pytest.param(_b64(EC_SPKI), id="a bare EC key"),
    pytest.param(_b64(ED_SPKI), id="a bare Ed25519 key"),
    pytest.param(_b64(_certificate()), id="a bare certificate"),
    pytest.param(SSH, id="an ssh key"),
    pytest.param(f"\n {SSH}", id="an ssh key after whitespace"),
    pytest.param(f"ecdsa-sha2-nistp256 {'A' * 40}", id="an ecdsa ssh key"),
    pytest.param(f"sk-ssh-ed25519@openssh.com {'A' * 40}", id="a security key"),
    pytest.param(PEM, id="a PEM"),
    pytest.param(f"\n {PEM}", id="a PEM after whitespace"),
    pytest.param(f"the key:\n{PEM}", id="a PEM after a comment"),
    pytest.param(PEM.partition("-----END")[0], id="a PEM without its end"),
    pytest.param(PEM.replace("-----", "---- "), id="an SSH2 header"),
]


def _signed_with(secret: str, auth: AuthConfig) -> str:
    def part(data: bytes) -> str:
        return base64.urlsafe_b64encode(data).rstrip(b"=").decode()

    claims: dict[str, Any] = {
        "sub": "mallory",
        "roles": ["admin"],
        "exp": time.time() + 60,
        "iss": auth.jwt_issuer,
        "aud": auth.jwt_audience,
    }
    signed = f"{part(json.dumps({'alg': 'HS256'}).encode())}.{part(json.dumps(claims).encode())}"
    return f"{signed}.{part(hmac.new(secret.encode(), signed.encode(), hashlib.sha256).digest())}"


@pytest.mark.parametrize("algorithms", [["HS256"], ["RS256", "HS256"]])
@pytest.mark.parametrize("key", PUBLIC)
def test_a_token_signed_with_the_public_key_is_refused(key: str, algorithms: list[str]) -> None:
    auth = AuthConfig(jwt_public_key_pem=key, jwt_algorithms=algorithms)
    with pytest.raises(jwt.PyJWTError):
        LocalIdentityProvider(auth)._principal_from_jwt_token(_signed_with(key, auth))


@pytest.mark.parametrize("key", PUBLIC)
def test_a_server_that_would_take_a_public_key_for_a_secret_does_not_start(key: str) -> None:
    config = default_server_config()
    config.auth.jwt_public_key_pem = key
    config.auth.jwt_algorithms = ["HS256"]
    with pytest.raises(ValueError, match="must not combine HMAC"):
        _validate_no_jwt_algorithm_confusion(config)


_PRIVATE = ec.generate_private_key(ec.SECP256R1()).private_bytes(Encoding.DER, PrivateFormat.PKCS8, NoEncryption())


@pytest.mark.parametrize(
    "secret",
    [
        pytest.param("s" * 40, id="text"),
        pytest.param(f"my-ssh-rsa {'s' * 40}", id="text that names ssh"),
        pytest.param(f"ssh-tunnel-{'s' * 40}", id="text that starts like ssh"),
        *(pytest.param(_b64(bytes(range(size))), id=f"{size} bytes") for size in (32, 48, 64)),
        # Each starts, or ends, as a key does and is none.
        pytest.param(_b64(SPKI[:32] + bytes(32)), id="the first bytes of a key"),
        pytest.param(_b64(SPKI + b"x"), id="a key and more"),
        pytest.param(_b64(SPKI[:-1]), id="a key cut short"),
        pytest.param(_b64(b"\x30\x1e" + bytes(30)), id="a sequence of nothing known"),
        pytest.param(_b64(b"\x30\x20\x30\x1e" + bytes(30)), id="a sequence in a sequence"),
        pytest.param(_b64(b"\x30\x80" + bytes(30)), id="an unbounded sequence"),
        pytest.param(_b64(b"\x30" * 32), id="sequences all the way"),
        pytest.param(_b64(bytes([0x30, 30, 0x30, 2, 5, 0, 3, 24]) + bytes(24)), id="an algorithm without a name"),
        pytest.param(_b64(bytes([0x30, 30, 0x30, 0, 3, 26]) + bytes(26)), id="an algorithm of nothing"),
        pytest.param(_b64(_PRIVATE), id="a private key"),
    ],
)
def test_a_shared_secret_still_signs(secret: str) -> None:
    auth = AuthConfig(jwt_public_key_pem=secret, jwt_algorithms=["HS256"])
    assert not is_public_key_text(secret)
    assert LocalIdentityProvider(auth)._principal_from_jwt_token(_signed_with(secret, auth)).subject_id == "mallory"


@pytest.mark.parametrize("secret", [PEM, f" {SSH}", "s" * 40], ids=["a PEM", "an ssh key", "a secret"])
def test_a_symmetric_key_verifies_no_asymmetric_token(secret: str) -> None:
    # An "oct" key arrives as bytes. PyJWT reads those as a PEM when asked for RS256.
    provider = LocalIdentityProvider(AuthConfig(jwt_algorithms=["RS256", "HS256"]))
    allowed = algorithms_for_key(secret.encode(), provider.auth.jwt_algorithms)
    assert allowed == ([] if is_public_key_text(secret) else ["HS256"])


@pytest.mark.parametrize("text", ["", " ", "A", "=", "MA==", "MIIB", "not base64!"])
def test_text_too_short_or_strange_is_no_key(text: str) -> None:
    assert not is_public_key_text(text)
