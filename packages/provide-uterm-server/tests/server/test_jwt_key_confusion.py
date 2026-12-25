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
from typing import Any

import jwt
import pytest
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from provide.uterm.server.app.auth import _validate_no_jwt_algorithm_confusion
from provide.uterm.server.auth import LocalIdentityProvider, is_public_key_text
from provide.uterm.server.config import default_server_config
from provide.uterm.server.models import AuthConfig

_KEY = rsa.generate_private_key(65537, 2048).public_key()
SSH = _KEY.public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH).decode()
PEM = _KEY.public_bytes(Encoding.PEM, PublicFormat.SubjectPublicKeyInfo).decode()

PUBLIC = [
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


@pytest.mark.parametrize("secret", ["s" * 40, f"my-ssh-rsa {'s' * 40}", f"ssh-tunnel-{'s' * 40}"])
def test_a_shared_secret_still_signs(secret: str) -> None:
    auth = AuthConfig(jwt_public_key_pem=secret, jwt_algorithms=["HS256"])
    assert not is_public_key_text(secret)
    assert LocalIdentityProvider(auth)._principal_from_jwt_token(_signed_with(secret, auth)).subject_id == "mallory"


@pytest.mark.parametrize("secret", [PEM, f" {SSH}", "s" * 40], ids=["a PEM", "an ssh key", "a secret"])
def test_a_symmetric_key_verifies_no_asymmetric_token(secret: str) -> None:
    # An "oct" key arrives as bytes. PyJWT reads those as a PEM when asked for RS256.
    provider = LocalIdentityProvider(AuthConfig(jwt_algorithms=["RS256", "HS256"]))
    allowed = provider._jwt_algorithms(secret.encode())
    assert allowed == ([] if is_public_key_text(secret) else ["HS256"])
