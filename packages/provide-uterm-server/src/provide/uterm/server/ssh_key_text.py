#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Reading the line of a public SSH key, and the names people give to things.

A person pastes the content of ``id_ed25519.pub``. What is taken and what is
refused is in ``docs/decisions/ard-ssh-gateway-login.md``, and the corpus ``sshkeys``
holds every port to it. Only the standard library is used.

Whether the point of an elliptic key is on its curve is not asked: with a point
that is not, nobody can log in.
"""

from __future__ import annotations

import base64
import binascii
import hashlib
import re
from dataclasses import dataclass

#: The longest line that is read, in bytes of UTF-8.
MAX_KEY_LINE_BYTES = 16 * 1024
MIN_RSA_BITS = 3072
MAX_RSA_BITS = 16384
#: The longest name of a key, in code points.
MAX_KEY_NAME_CHARS = 64

# Of each type that is taken: the curve, and the length of its uncompressed point.
_ED25519: dict[str, bool] = {"ssh-ed25519": False, "sk-ssh-ed25519@openssh.com": True}
_ECDSA: dict[str, tuple[bytes, int, bool]] = {
    "ecdsa-sha2-nistp256": (b"nistp256", 65, False),
    "ecdsa-sha2-nistp384": (b"nistp384", 97, False),
    "ecdsa-sha2-nistp521": (b"nistp521", 133, False),
    "sk-ecdsa-sha2-nistp256@openssh.com": (b"nistp256", 65, True),
}
_RSA = "ssh-rsa"
KEY_TYPES: frozenset[str] = frozenset({*_ED25519, *_ECDSA, _RSA})

_TAKEN = "ssh-ed25519, ecdsa-sha2-nistp256/384/521, their sk- forms, and ssh-rsa from 3072 bits"
_MESSAGES = {
    "size": "the public key is longer than 16 KiB",
    "private": "this is a private key, which nobody but its owner may see: make a new key pair,"
    " and add the file that ends in .pub",
    "lines": "a public key is one line",
    "characters": "the public key holds control characters",
    "empty": "the public key is empty",
    "dsa": "DSA keys are not taken",
    "certificate": "certificates are not taken: add the key itself",
    "options": "the line starts with options: add the key without them",
    "type": f"this is no public key of a type that is taken: {_TAKEN}",
    "damaged": "the public key is damaged: copy the whole line of the file that ends in .pub",
    "rsa_size": "an RSA key needs 3072 to 16384 bits",
}

_CERTIFICATE = re.compile(r".+-cert-v[0-9]+@openssh\.com")
_CONTROLS = re.compile(r"[\x00-\x08\x0a-\x1f\x7f]")
# What can hide or turn around the text beside it: the controls of ASCII and
# Latin-1, the breaks of lines and paragraphs, and the marks of direction.
_UNSEEN = re.compile("[\x00-\x1f\x7f-\x9f\u200e\u200f\u2028-\u202e\u2066-\u2069]")


class SshKeyTextError(ValueError):
    """Text that is no key to log in with; the message is for the person who sent it."""

    def __init__(self, reason: str) -> None:
        super().__init__(_MESSAGES[reason])
        self.reason = reason


@dataclass(frozen=True, slots=True)
class PublicKey:
    """A public key without its comment."""

    key_type: str
    text: str
    fingerprint: str


def parse_public_key(line: str) -> PublicKey:
    """The key in *line*, as in ``id_ed25519.pub``; :class:`SshKeyTextError` if it is not taken."""
    if len(line.encode("utf-8", "replace")) > MAX_KEY_LINE_BYTES:
        raise SshKeyTextError("size")
    if "PRIVATE KEY-" in line:
        raise SshKeyTextError("private")
    line = line.strip(" \t\r\n")
    if "\n" in line or "\r" in line:
        raise SshKeyTextError("lines")
    if _CONTROLS.search(line):
        raise SshKeyTextError("characters")
    fields = [field for field in re.split("[ \t]", line) if field]
    if not fields:
        raise SshKeyTextError("empty")
    if fields[0] not in KEY_TYPES:
        raise SshKeyTextError(_why_not(fields))
    if len(fields) == 1:
        raise SshKeyTextError("damaged")
    blob = _blob(fields[1])
    _check(fields[0], blob)
    # 32 bytes end in one "=", which ssh-keygen leaves out.
    digest = base64.b64encode(hashlib.sha256(blob).digest()).decode()[:-1]
    return PublicKey(key_type=fields[0], text=f"{fields[0]} {fields[1]}", fingerprint=f"SHA256:{digest}")


def clean_name(text: str) -> str | None:
    """*text* without the spaces around it, or None if it cannot name anything."""
    name = text.strip(" ")
    return name if is_plain_text(name, MAX_KEY_NAME_CHARS) else None


def is_plain_text(text: str, max_chars: int) -> bool:
    """Whether *text* can name something: not empty, not too long, no controls, no space around it."""
    return 0 < len(text) <= max_chars and text == text.strip(" ") == without_controls(text) and _is_text(text)


def without_controls(text: str) -> str:
    """*text* without what a terminal would act on or a reader would not see."""
    return _UNSEEN.sub("", text)


def _is_text(text: str) -> bool:
    try:
        text.encode()
    except UnicodeEncodeError:
        return False
    return True


def _why_not(fields: list[str]) -> str:
    """Why a line whose first field is no type that is taken is refused."""
    if fields[0] == "ssh-dss":
        return "dsa"
    if _CERTIFICATE.fullmatch(fields[0]):
        return "certificate"
    named = any(field in KEY_TYPES or field == "ssh-dss" or _CERTIFICATE.fullmatch(field) for field in fields[1:])
    return "options" if named else "type"


def _blob(text: str) -> bytes:
    try:
        blob = base64.b64decode(text)
    except (binascii.Error, ValueError):
        raise SshKeyTextError("damaged") from None
    # Another spelling of the same bytes would be the same key under another text.
    # This also refuses the signs that are no base64, which b64decode passes over.
    if base64.b64encode(blob).decode() != text:
        raise SshKeyTextError("damaged")
    return blob


def _check(key_type: str, blob: bytes) -> None:
    parts = _strings(blob)
    if parts[:1] != [key_type.encode()]:
        raise SshKeyTextError("damaged")
    parts = parts[1:]
    if key_type == _RSA:
        _check_rsa(parts)
        return
    if key_type in _ED25519:
        hardware = _ED25519[key_type]
        sound = len(parts) == 1 + hardware and len(parts[0]) == 32
    else:
        curve, length, hardware = _ECDSA[key_type]
        sound = len(parts) == 2 + hardware and parts[0] == curve and len(parts[1]) == length and parts[1][0] == 4
    if not sound:
        raise SshKeyTextError("damaged")


def _strings(blob: bytes) -> list[bytes]:
    """The strings that *blob* is made of; each has its length before it."""
    parts = []
    while blob:
        length = int.from_bytes(blob[:4])
        if len(blob) < 4 + length:
            raise SshKeyTextError("damaged")
        rest = blob[4:]
        parts.append(rest[:length])
        blob = rest[length:]
    return parts


def _check_rsa(parts: list[bytes]) -> None:
    if len(parts) != 2:
        raise SshKeyTextError("damaged")
    exponent, modulus = (int.from_bytes(part) for part in parts)
    for number, part in ((exponent, parts[0]), (modulus, parts[1])):
        # The one spelling of a positive number: a zero before a first bit that is set, and no other.
        if part != number.to_bytes(number.bit_length() // 8 + 1) or not number & 1:
            raise SshKeyTextError("damaged")
    if exponent < 3 or exponent.bit_length() > 24:
        raise SshKeyTextError("damaged")
    if not MIN_RSA_BITS <= modulus.bit_length() <= MAX_RSA_BITS:
        raise SshKeyTextError("rsa_size")
