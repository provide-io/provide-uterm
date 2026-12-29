#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Telling a public key from a shared secret.

Both are configured as text in the same setting. A public key taken for an HMAC
secret lets anybody who has read it sign. Only the standard library is used: the
Cloudflare worker asks the same question.
"""

from __future__ import annotations

import base64
import re
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Iterable

# The algorithms whose key is a shared secret.
HMAC_ALGORITHMS = frozenset({"HS256", "HS384", "HS512"})

# A PEM or SSH2 header anywhere, or an OpenSSH public key.
_MARKED = re.compile(r"----[- ]BEGIN |\A\s*(?:ssh-(?:rsa|dss|ed25519)|ecdsa-sha2-nistp\d+|sk-(?:ssh|ecdsa)-\S+)\s")
_BASE64 = re.compile(r"([A-Za-z0-9+/_-]+)=*")
_URL_SAFE = str.maketrans("-_", "+/")

_INTEGER, _BIT_STRING, _OID, _SEQUENCE = 0x02, 0x03, 0x06, 0x30


def is_public_key_text(text: str) -> bool:
    """Whether *text* is, or holds, a key anybody may know.

    PyJWT looks for the same thing, but not past whitespace before an ssh key,
    nor for a key whose PEM header lines are missing.
    """
    return _MARKED.search(text) is not None or _is_public_der(_from_base64(text))


def algorithms_for_key(key: Any, algorithms: Iterable[str]) -> list[str]:
    """Those of *algorithms* that *key* may be used with.

    A public key's text signs nothing, and a JWKS ``oct`` key, which arrives
    as bytes, verifies nothing but an HMAC, whatever the bytes spell.
    """
    names = list(algorithms)
    symmetric = isinstance(key, bytes)
    text = key.decode("latin-1") if symmetric else key
    if isinstance(text, str) and is_public_key_text(text):
        names = [name for name in names if name not in HMAC_ALGORITHMS]
    if symmetric:
        names = [name for name in names if name in HMAC_ALGORITHMS]
    return names


def _from_base64(text: str) -> bytes:
    """What *text* spells in either base64 alphabet, padded or not; empty if nothing."""
    match = _BASE64.fullmatch("".join(text.split()))
    if match is None or len(match[1]) % 4 == 1:
        return b""
    # Padding that is not needed is ignored.
    return base64.b64decode(match[1].translate(_URL_SAFE) + "==")


def _elements(data: bytes) -> list[tuple[int, bytes]]:
    """The DER elements *data* consists of, as tag and content; empty unless they fill it."""
    found = []
    at = 0
    while at < len(data):
        size = int.from_bytes(data[at + 1 : at + 2])
        start = at + 2
        if size >= 0x80:
            start += size - 0x80
            size = int.from_bytes(data[at + 2 : start])
        end = start + size
        if end > len(data):
            return []
        found.append((data[at], data[start:end]))
        at = end
    return found


def _is_public_der(data: bytes) -> bool:
    """Whether *data* is a SubjectPublicKeyInfo, a PKCS#1 public key or a certificate."""
    outer = _elements(data)
    if [tag for tag, _ in outer] != [_SEQUENCE]:
        return False
    parts = _elements(outer[0][1])
    tags = [tag for tag, _ in parts]
    if tags == [_INTEGER, _INTEGER]:
        return True
    if tags not in ([_SEQUENCE, _BIT_STRING], [_SEQUENCE, _SEQUENCE, _BIT_STRING]):
        return False
    # The algorithm stands before the bits, and starts with its name.
    return [tag for tag, _ in _elements(parts[-2][1])][:1] == [_OID]
