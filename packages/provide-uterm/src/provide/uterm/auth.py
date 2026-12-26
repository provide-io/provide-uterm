#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The fingerprint of an SSH public key, as ``ssh-keygen -lf`` prints it."""

from __future__ import annotations

import base64
import binascii
import hashlib

__all__ = ["fingerprint_from_openssh_blob"]


def fingerprint_from_openssh_blob(blob: bytes) -> str:
    """Compute an OpenSSH-style SHA256 fingerprint from raw key bytes.

    Accepts either:
    - Binary SSH wire format (first 4 bytes = algorithm-name length prefix)
    - Text form starting with ``ssh-`` / ``ecdsa-`` / ``sk-`` / ``ssh-ed25519``

    Returns a string like ``"SHA256:1234…"`` matching ``ssh-keygen -lf`` output.

    Raises:
        ValueError: if the blob cannot be parsed as a public key.
    """
    binary = _coerce_to_binary_pubkey(blob)
    digest = hashlib.sha256(binary).digest()
    b64 = base64.b64encode(digest).decode("ascii").rstrip("=")
    return f"SHA256:{b64}"


def _coerce_to_binary_pubkey(blob: bytes) -> bytes:
    """Extract the base64-decoded SSH wire-format bytes from *blob*.

    Handles the two common input shapes:
    - ``b"ssh-ed25519 AAAAC3…[ comment]"`` (OpenSSH public-key text format)
    - the raw SSH wire format (passed through unchanged)
    """
    stripped = blob.strip()
    if stripped.startswith((b"ssh-", b"ecdsa-", b"sk-ssh-", b"sk-ecdsa-")):
        # Text form: second whitespace-separated token is the base64 payload.
        parts = stripped.split(None, 2)
        if len(parts) < 2:
            raise ValueError("malformed OpenSSH public key line")
        try:
            return base64.b64decode(parts[1], validate=True)
        except (ValueError, binascii.Error) as exc:
            raise ValueError(f"invalid base64 in public key: {exc}") from exc
    # Assume it's already the binary wire format, in which every byte counts:
    # one Ed25519 key in 43 ends in a byte that reads as space.
    return blob
