#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The two keys of an SSH gateway: how they are made and how they are read.

One signs the gateway's passes, the other is the SSH host key. They are made
once, by ``uterm gateway init``: a host key that changes with every start
teaches people to ignore the warning about it.
"""

from __future__ import annotations

import base64
import hashlib
import os
import stat
from dataclasses import dataclass
from typing import TYPE_CHECKING

from cryptography.hazmat.primitives.asymmetric import ec, ed25519
from cryptography.hazmat.primitives.serialization import (
    Encoding,
    NoEncryption,
    PrivateFormat,
    PublicFormat,
    load_pem_private_key,
    load_ssh_private_key,
)

if TYPE_CHECKING:
    from pathlib import Path

PASS_KEY_FILE = "gateway_key.pem"  # noqa: S105 — a file name
HOST_KEY_FILE = "ssh_host_ed25519_key"

_MAX_FILE_BYTES = 64 * 1024


@dataclass(frozen=True, slots=True)
class GatewayKeys:
    """Signs passes, and tells the SSH client that it is at the right gateway."""

    pass_key: ec.EllipticCurvePrivateKey
    host_key: ed25519.Ed25519PrivateKey

    @property
    def public_pem(self) -> str:
        """What the server's configuration holds of the first."""
        public = self.pass_key.public_key()
        return public.public_bytes(Encoding.PEM, PublicFormat.SubjectPublicKeyInfo).decode()

    @property
    def host_key_line(self) -> str:
        """What a ``known_hosts`` holds of the second, after the name of the host."""
        return self.host_key.public_key().public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH).decode()

    @property
    def host_key_fingerprint(self) -> str:
        digest = hashlib.sha256(base64.b64decode(self.host_key_line.split()[1])).digest()
        return "SHA256:" + base64.b64encode(digest).decode().rstrip("=")

    @property
    def host_key_pem(self) -> bytes:
        return self.host_key.private_bytes(Encoding.PEM, PrivateFormat.OpenSSH, NoEncryption())


def create_keys(directory: Path) -> GatewayKeys:
    """Make both keys in *directory*; :class:`FileExistsError` if either is there."""
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    keys = GatewayKeys(ec.generate_private_key(ec.SECP256R1()), ed25519.Ed25519PrivateKey.generate())
    pass_pem = keys.pass_key.private_bytes(Encoding.PEM, PrivateFormat.PKCS8, NoEncryption())
    first = directory / PASS_KEY_FILE
    _write_new(first, pass_pem)
    try:
        _write_new(directory / HOST_KEY_FILE, keys.host_key_pem)
    except BaseException:
        # Half a gateway would stand in the way of the next attempt.
        first.unlink()
        raise
    return keys


def _write_new(path: Path, content: bytes) -> None:
    # Exclusively: neither a file nor a link that is already there is written to.
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as file:
        file.write(content)


def load_keys(directory: Path) -> GatewayKeys:
    """Read both keys; :class:`ValueError` for one that is no such key or that others can read."""
    pass_file, host_file = directory / PASS_KEY_FILE, directory / HOST_KEY_FILE
    pass_pem, host_pem = _read_private(pass_file), _read_private(host_file)
    try:
        pass_key = load_pem_private_key(pass_pem, None)
    except (ValueError, TypeError):
        raise ValueError(f"{pass_file} holds no private key without a passphrase") from None
    if not isinstance(pass_key, ec.EllipticCurvePrivateKey) or not isinstance(pass_key.curve, ec.SECP256R1):
        raise ValueError(f"{pass_file} must hold a P-256 key")
    try:
        host_key = load_ssh_private_key(host_pem, None)
    except (ValueError, TypeError):
        raise ValueError(f"{host_file} holds no OpenSSH private key without a passphrase") from None
    if not isinstance(host_key, ed25519.Ed25519PrivateKey):
        raise ValueError(f"{host_file} must hold an Ed25519 key")
    return GatewayKeys(pass_key, host_key)


def _read_private(path: Path) -> bytes:
    with path.open("rb") as file:
        # Asked of the open file, so that it is the one that is read.
        mode = os.fstat(file.fileno()).st_mode
        if not stat.S_ISREG(mode):
            raise ValueError(f"{path} is not a file")
        if os.name == "posix" and mode & 0o077:
            raise ValueError(f"{path} can be read by others: chmod 600 {path}")
        content = file.read(_MAX_FILE_BYTES + 1)
    if len(content) > _MAX_FILE_BYTES:
        raise ValueError(f"{path} is too large for a key")
    return content
