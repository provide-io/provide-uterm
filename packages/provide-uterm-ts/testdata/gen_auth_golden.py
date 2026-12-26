#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the fingerprint of an SSH public key.

It is the string that ``ssh-keygen -lf`` prints: base64 of the SHA-256 of the
*decoded* wire bytes, with the padding stripped. A fingerprint of other bytes,
or one that keeps the ``=``, names no key anybody knows.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_auth_golden.py
"""

from __future__ import annotations

import base64
import json
from pathlib import Path
from typing import Any

from provide.uterm.auth import fingerprint_from_openssh_blob

OUT = Path(__file__).with_name("auth_golden.json")

# Deterministic stand-ins for real key payloads. What matters is that the
# same bytes fingerprint the same way, not that they are valid curve points.
PAYLOADS = {
    "ed25519": base64.b64encode(b"\x00\x00\x00\x0bssh-ed25519" + bytes(range(32))).decode(),
    "rsa": base64.b64encode(b"\x00\x00\x00\x07ssh-rsa" + bytes(range(64))).decode(),
    "ecdsa": base64.b64encode(b"\x00\x00\x00\x13ecdsa-sha2-nistp256" + bytes(range(16))).decode(),
    "sk": base64.b64encode(b"\x00\x00\x00\x22sk-ssh-ed25519@openssh.com" + bytes(range(8))).decode(),
}

# (name, blob) — every input shape the fingerprint helper is handed.
BLOB_CASES: list[tuple[str, bytes]] = [
    ("openssh text", f"ssh-ed25519 {PAYLOADS['ed25519']}".encode()),
    ("openssh text with a comment", f"ssh-ed25519 {PAYLOADS['ed25519']} alice@laptop".encode()),
    ("openssh text with trailing space", f"ssh-ed25519 {PAYLOADS['ed25519']} \n".encode()),
    # Leading whitespace too: without the strip the key type no longer starts
    # the string, and the *text* gets fingerprinted instead of the key.
    ("openssh text with leading space", f"  ssh-ed25519 {PAYLOADS['ed25519']}".encode()),
    ("rsa", f"ssh-rsa {PAYLOADS['rsa']}".encode()),
    ("ecdsa", f"ecdsa-sha2-nistp256 {PAYLOADS['ecdsa']}".encode()),
    ("security key", f"sk-ssh-ed25519@openssh.com {PAYLOADS['sk']}".encode()),
    ("binary wire format", base64.b64decode(PAYLOADS["ed25519"])),
    # One Ed25519 key in 43 ends in a byte that reads as space. It is part of the key.
    *(
        (f"binary wire format that {how} in byte {space[0]:#04x}", blob)
        for space in (b"\t", b"\n", b"\x0b", b"\x0c", b"\r", b" ")
        for how, blob in (
            ("ends", base64.b64decode(PAYLOADS["ed25519"])[:-1] + space),
            ("begins", space + base64.b64decode(PAYLOADS["ed25519"])),
        )
    ),
    # Only the first token after the key type is the payload; anything after
    # it is a comment, even when it looks like more base64.
    ("a second base64 token is a comment", b"ssh-ed25519 AAAA BBBB"),
    ("empty", b""),
]

# (name, blob) — inputs the helper refuses.
BAD_BLOB_CASES: list[tuple[str, bytes]] = [
    ("keytype with no payload", b"ssh-ed25519"),
    ("keytype with only whitespace after it", b"ssh-ed25519   "),
    ("payload that is not base64", b"ssh-ed25519 not-base64!!"),
]


def _describe_blob(blob: bytes) -> dict[str, Any]:
    """Fingerprint one blob and record the result, or the refusal."""
    try:
        return {"ok": True, "fingerprint": fingerprint_from_openssh_blob(blob)}
    except ValueError as exc:
        return {"ok": False, "error": str(exc)}


def main() -> int:
    """Write the golden corpus and report the case count."""
    corpus = {
        "payloads": PAYLOADS,
        "blobs": [{"name": name, "blob": list(blob), **_describe_blob(blob)} for name, blob in BLOB_CASES],
        "bad_blobs": [{"name": name, "blob": list(blob), **_describe_blob(blob)} for name, blob in BAD_BLOB_CASES],
        "fingerprint_prefix": "SHA256:",
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(corpus['blobs'])} blobs)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
