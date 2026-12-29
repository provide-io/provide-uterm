#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tokens for a worker that is configured as a deployed one is: RS256 and a JWKS URL.

``conftest.py`` has the worker remember the key set of ``JWKS_URL``, so no test
asks for it.
"""

from __future__ import annotations

import json
from typing import Any

import jwt
from cryptography.hazmat.primitives.asymmetric import rsa

JWKS_URL = "https://idp.example.test/jwks.json"

_KEY = rsa.generate_private_key(public_exponent=65537, key_size=2048)
JWKS: dict[str, Any] = {
    "keys": [{**json.loads(jwt.algorithms.RSAAlgorithm.to_jwk(_KEY.public_key())), "kid": "k1", "alg": "RS256"}]
}


def signed(claims: dict[str, Any], *, key: rsa.RSAPrivateKey = _KEY) -> str:
    """A token of *claims* that the worker takes, unless another *key* signed it."""
    return jwt.encode(claims, key, algorithm="RS256", headers={"kid": "k1"})
