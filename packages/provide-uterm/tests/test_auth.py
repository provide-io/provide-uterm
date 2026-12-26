#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The fingerprint of an SSH public key."""

from __future__ import annotations

import base64
import hashlib

import pytest

from provide.uterm.auth import fingerprint_from_openssh_blob

# Sample ed25519 public key (base64-decoded bytes below). Picked from an
# ed25519 keypair generated once and stored inline so tests don't depend
# on shelling out to ssh-keygen.
_SAMPLE_ED25519_OPENSSH = (
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIK7nKaxTKmzX0z3V6tGqmmOvkSiGXh3yF2J5vqkQTOY+ alice@laptop"
)


def _compute_expected_fingerprint(openssh_line: str) -> str:
    """Independent recomputation of the fingerprint for cross-check."""
    payload_b64 = openssh_line.split()[1]
    binary = base64.b64decode(payload_b64)
    digest = hashlib.sha256(binary).digest()
    b64 = base64.b64encode(digest).decode("ascii").rstrip("=")
    return f"SHA256:{b64}"


class TestFingerprintHelper:
    def test_fingerprint_from_text_form(self) -> None:
        expected = _compute_expected_fingerprint(_SAMPLE_ED25519_OPENSSH)
        got = fingerprint_from_openssh_blob(_SAMPLE_ED25519_OPENSSH.encode("ascii"))
        assert got == expected
        assert got.startswith("SHA256:")

    def test_fingerprint_from_binary_form(self) -> None:
        import base64

        payload_b64 = _SAMPLE_ED25519_OPENSSH.split()[1]
        binary = base64.b64decode(payload_b64)
        got = fingerprint_from_openssh_blob(binary)
        expected = _compute_expected_fingerprint(_SAMPLE_ED25519_OPENSSH)
        assert got == expected

    def test_malformed_raises(self) -> None:
        with pytest.raises(ValueError):
            fingerprint_from_openssh_blob(b"ssh-ed25519")  # no payload

    @pytest.mark.parametrize("edge", [b" ", b"\t", b"\n", b"\r", b"\x0b", b"\x0c"])
    def test_a_binary_key_keeps_a_byte_that_reads_as_space(self, edge: bytes) -> None:
        """One Ed25519 key in 43 ends in such a byte; it is part of the key."""
        name = b"ssh-ed25519"
        ends = len(name).to_bytes(4) + name + (32).to_bytes(4) + bytes(31) + edge
        for blob in (ends, edge + ends):
            digest = base64.b64encode(hashlib.sha256(blob).digest()).decode().rstrip("=")
            assert fingerprint_from_openssh_blob(blob) == f"SHA256:{digest}"
        # The text of the same key names the same key.
        text = b" ssh-ed25519 " + base64.b64encode(ends) + b" alice\n"
        assert fingerprint_from_openssh_blob(text) == fingerprint_from_openssh_blob(ends)
