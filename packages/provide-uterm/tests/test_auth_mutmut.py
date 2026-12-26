#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Surgical mutmut-killer tests for ``provide.uterm.auth``.

Targets remaining mutations in:
- ``_coerce_to_binary_pubkey`` (text/binary detection, error path)
- ``fingerprint_from_openssh_blob`` (SHA256 prefix + digest format)
"""

from __future__ import annotations

import base64
import hashlib

import pytest

from provide.uterm.auth import _coerce_to_binary_pubkey, fingerprint_from_openssh_blob

# ---------------------------------------------------------------------------
# fingerprint_from_openssh_blob — SHA256 prefix + format
# ---------------------------------------------------------------------------


class TestFingerprintFormat:
    def test_starts_with_sha256_prefix(self) -> None:
        blob = b"ssh-ed25519 " + base64.b64encode(b"hello-key-bytes")
        fp = fingerprint_from_openssh_blob(blob)
        assert fp.startswith("SHA256:"), f"missing SHA256: prefix: {fp!r}"

    def test_digest_matches_manual_sha256(self) -> None:
        payload = b"hello-key-bytes"
        blob = b"ssh-ed25519 " + base64.b64encode(payload)
        fp = fingerprint_from_openssh_blob(blob)
        expected = base64.b64encode(hashlib.sha256(payload).digest()).decode("ascii").rstrip("=")
        assert fp == f"SHA256:{expected}"

    def test_fingerprint_excludes_padding_equals(self) -> None:
        """``rstrip('=')`` strips base64 padding from the fingerprint."""
        blob = b"ssh-ed25519 " + base64.b64encode(b"x")
        fp = fingerprint_from_openssh_blob(blob)
        # Past the "SHA256:" prefix there must be no trailing '='.
        assert not fp.endswith("=")


# ---------------------------------------------------------------------------
# _coerce_to_binary_pubkey — text vs binary detection
# ---------------------------------------------------------------------------


class TestCoerceToBinaryPubkey:
    def test_ssh_dash_prefix_decoded_as_text(self) -> None:
        decoded = _coerce_to_binary_pubkey(b"ssh-ed25519 " + base64.b64encode(b"key"))
        assert decoded == b"key"

    def test_ecdsa_dash_prefix_decoded_as_text(self) -> None:
        decoded = _coerce_to_binary_pubkey(b"ecdsa-sha2-nistp256 " + base64.b64encode(b"key"))
        assert decoded == b"key"

    def test_sk_ssh_dash_prefix_decoded_as_text(self) -> None:
        decoded = _coerce_to_binary_pubkey(b"sk-ssh-ed25519 " + base64.b64encode(b"key"))
        assert decoded == b"key"

    def test_sk_ecdsa_dash_prefix_decoded_as_text(self) -> None:
        decoded = _coerce_to_binary_pubkey(b"sk-ecdsa-sha2-nistp256 " + base64.b64encode(b"key"))
        assert decoded == b"key"

    def test_unrecognised_prefix_passes_through_unchanged(self) -> None:
        raw = b"\x00\x00\x00\x0bssh-ed25519binarykeydata"
        assert _coerce_to_binary_pubkey(raw) == raw

    def test_malformed_text_form_raises_valueerror(self) -> None:
        with pytest.raises(ValueError, match="malformed OpenSSH public key"):
            _coerce_to_binary_pubkey(b"ssh-ed25519")  # no payload token

    def test_malformed_text_form_message_is_exact(self) -> None:
        # ``match=`` does a substring search, so a mutant that wraps the message
        # (``"XXmalformed OpenSSH public key lineXX"``) still matches. Pin the
        # EXACT message so the wrapper mutant is killed.
        with pytest.raises(ValueError) as exc_info:
            _coerce_to_binary_pubkey(b"ssh-ed25519")  # no payload token
        assert str(exc_info.value) == "malformed OpenSSH public key line"

    def test_invalid_base64_raises_valueerror(self) -> None:
        with pytest.raises(ValueError, match="invalid base64"):
            _coerce_to_binary_pubkey(b"ssh-ed25519 not!!base64!!")

    def test_strips_whitespace_before_prefix_check(self) -> None:
        decoded = _coerce_to_binary_pubkey(b"  ssh-ed25519 " + base64.b64encode(b"k") + b" \n")
        assert decoded == b"k"


# ---------------------------------------------------------------------------
# Documented EQUIVALENT mutants in ``auth.py``
#
# The following mutmut mutants produce byte-for-byte identical behaviour to the
# original — no test can distinguish them, so they are documented here (mirroring
# the existing equivalent-mutant skips in ``test_high_roi_mutmut.py``) rather than
# pinned with a bogus assertion. Each test states *why* the mutant is equivalent
# and exercises the code path so the reasoning is visible and regression-checked.
# ---------------------------------------------------------------------------


class TestEquivalentAuthMutants:
    def test_fingerprint_decode_codec_name_is_case_insensitive(self) -> None:
        """fingerprint_from_openssh_blob__mutmut_11: ``.decode("ascii")`` →
        ``.decode("ASCII")``.

        Python codec names are case-insensitive and normalised, so
        ``b.decode("ascii") == b.decode("ASCII")`` for every input. EQUIVALENT.
        """
        lower, upper = "ascii", "ASCII"
        assert b"abc".decode(lower) == b"abc".decode(upper)
        # Exercise the real function so the path stays covered.
        blob = b"ssh-ed25519 " + base64.b64encode(b"k")
        assert fingerprint_from_openssh_blob(blob).startswith("SHA256:")
        pytest.skip("equivalent mutant — codec name 'ascii'/'ASCII' resolve to the same codec")

    def test_fingerprint_rstrip_charset_superset_is_inert(self) -> None:
        """fingerprint_from_openssh_blob__mutmut_12: ``.rstrip("=")`` →
        ``.rstrip("XX=XX")`` (strip-set {'X', '='}).

        The value stripped is always ``base64(sha256(...))`` of a 32-byte digest:
        exactly 43 base64 chars + one '=' pad. The final (pre-padding) char
        encodes a 2-byte group, so its low 2 bits are always zero — it is always
        one of the 16 "low-2-bits-zero" base64 chars and never 'X' (whose low 2
        bits are ``11``). So stripping {'X','='} removes the same characters as
        stripping {'='}. EQUIVALENT.
        """
        low2_zero = {
            c for i, c in enumerate("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/") if i % 4 == 0
        }
        last_chars = set()
        for i in range(2000):
            digest = hashlib.sha256(str(i).encode()).digest()
            full = base64.b64encode(digest).decode("ascii")
            last_chars.add(full.rstrip("=")[-1])
        # The trailing (pre-padding) base64 char of a 32-byte digest has low 2 bits = 0.
        assert last_chars <= low2_zero
        assert "X" not in last_chars
        pytest.skip("equivalent mutant — sha256 digest base64 never ends in 'X' before padding")

    def test_coerce_split_limit_does_not_affect_payload_token(self) -> None:
        """_coerce_to_binary_pubkey__mutmut_14 (``split(None,2)`` → ``split(None)``)
        and __mutmut_16 (``→ split(None, 3)``).

        Only ``parts[1]`` (the base64 payload) is ever read. ``parts[1]`` is the
        second whitespace-delimited token regardless of any maxsplit ≥ 1, so the
        limit is irrelevant here. EQUIVALENT. (Mirrors the existing skips for the
        same mutants in test_high_roi_mutmut.py.)
        """
        blob = b"ssh-ed25519 " + base64.b64encode(b"PAY") + b" word1 word2 word3"
        assert _coerce_to_binary_pubkey(blob) == b"PAY"
        pytest.skip("equivalent mutant — split-limit doesn't affect parts[1]")
