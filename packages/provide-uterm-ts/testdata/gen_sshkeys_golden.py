#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the lines of public SSH keys.

A person registers the line of ``id_ed25519.pub`` to log in through a gateway
(``docs/decisions/ard-ssh-gateway-login.md``). Two ports that read one line differently
would know two keys, or take one that the others refuse.

* ``lines``: the ``line``, and either what is kept of it (``key_type``, ``text``
  without its comment, ``fingerprint``) or the ``refused`` reason. ``message`` is what
  the person is told. A line too long to repeat is ``head``, ``times`` times
  ``repeat``, then ``tail``.
* ``names``: what a person calls a key, and the name kept, or null for one that is
  not taken. ``shown`` is the text as a terminal may be sent it.
* ``limits``: the numbers all of this goes by.

The keys are made up. Nobody holds their private halves, and the RSA moduli are
numbers of the right length and no more.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_sshkeys_golden.py
"""

from __future__ import annotations

import base64
import hashlib
import json
from pathlib import Path
from typing import Any

from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from provide.uterm.server import ssh_key_text as skt

OUT = Path(__file__).resolve().parent / "sshkeys_golden.json"


def packed(*parts: bytes) -> bytes:
    return b"".join(len(part).to_bytes(4) + part for part in parts)


def line(key_type: str, *parts: bytes, inner: str | None = None, after: bytes = b"") -> str:
    blob = packed((inner or key_type).encode(), *parts) + after
    return f"{key_type} {base64.b64encode(blob).decode()}"


def point(curve: ec.EllipticCurve, *, compressed: bool = False) -> bytes:
    shape = PublicFormat.CompressedPoint if compressed else PublicFormat.UncompressedPoint
    return ec.derive_private_key(0x7573657273, curve).public_key().public_bytes(Encoding.X962, shape)


def mpint(number: int) -> bytes:
    return number.to_bytes(number.bit_length() // 8 + 1)


def modulus(bits: int) -> int:
    noise = int.from_bytes(hashlib.shake_256(b"uterm test rsa").digest(bits // 8 + 1))
    return (noise >> (noise.bit_length() - bits)) | 1


ED_KEY = hashlib.sha256(b"uterm test ed25519").digest()
P256, P384, P521 = point(ec.SECP256R1()), point(ec.SECP384R1()), point(ec.SECP521R1())
APPLICATION = b"ssh:"
E = mpint(65537)
ED = line("ssh-ed25519", ED_KEY)
ED_BLOB = ED.split(" ")[1]
SK_ED, SK_EC = "sk-ssh-ed25519@openssh.com", "sk-ecdsa-sha2-nistp256@openssh.com"
CERTIFICATE = "ssh-ed25519-cert-v01@openssh.com"


def taken() -> dict[str, str]:
    return {
        "Ed25519": ED,
        "with a comment": f"{ED} alice@laptop",
        "with a comment of several words": f"{ED} Alice's  laptop ☕",
        "with a line break at the end": f"{ED} alice@laptop\n",
        "with a line break as Windows writes it": f"{ED} alice@laptop\r\n",
        "with space before it": f"  \t\n{ED}",
        "with tabs between": ED.replace(" ", "\t\t") + "\tcomment",
        "a comment that names a type": f"{ED} ssh-rsa",
        # One key in 43 ends in a byte that reads as space.
        "Ed25519 that ends in a line break": line("ssh-ed25519", ED_KEY[:-1] + b"\n"),
        "Ed25519 that ends in a space": line("ssh-ed25519", ED_KEY[:-1] + b" "),
        "Ed25519 in hardware": line(SK_ED, ED_KEY, APPLICATION),
        "Ed25519 in hardware, another application": line(SK_ED, ED_KEY, b"ssh:work"),
        "P-256": line("ecdsa-sha2-nistp256", b"nistp256", P256),
        "P-384": line("ecdsa-sha2-nistp384", b"nistp384", P384),
        "P-521": line("ecdsa-sha2-nistp521", b"nistp521", P521),
        "P-256 in hardware": line(SK_EC, b"nistp256", P256, APPLICATION),
        "a point that is on no curve": line("ecdsa-sha2-nistp256", b"nistp256", b"\4" + bytes(64)),
        "RSA with 3072 bits": line("ssh-rsa", E, mpint(modulus(3072))),
        "RSA with 4096 bits": line("ssh-rsa", E, mpint(modulus(4096))),
        "RSA with 3079 bits": line("ssh-rsa", E, mpint(modulus(3079))),
        "RSA with 16384 bits": line("ssh-rsa", E, mpint(modulus(16384))),
        "RSA with the exponent 3": line("ssh-rsa", mpint(3), mpint(modulus(3072))),
        "RSA with the largest exponent": line("ssh-rsa", mpint((1 << 24) - 1), mpint(modulus(3072))),
    }


def refused() -> dict[str, tuple[str, str]]:
    good_n = mpint(modulus(3072))
    raw = base64.b64decode(ED_BLOB)
    return {
        "nothing": ("empty", ""),
        "only space": ("empty", " \t\r\n"),
        "two keys": ("lines", f"{ED}\n{ED}"),
        "two keys with an old line break": ("lines", f"{ED}\r{ED}"),
        "a second line that is a comment": ("lines", f"{ED}\n# mine"),
        "a key that was wrapped": ("lines", f"{ED[:40]}\n{ED[40:]}"),
        "a private key": ("private", "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaA==\n-----END OPENSSH PRIVATE KEY-----"),
        "a private key on one line": ("private", "-----BEGIN PRIVATE KEY----- MIG= -----END PRIVATE KEY-----"),
        "a zero byte": ("characters", f"{ED}\0"),
        "a colour in the comment": ("characters", f"{ED} \x1b[31mred"),
        "a page break": ("characters", f"{ED}\x0c{ED}"),
        "a page break at the end": ("characters", f"{ED}\x0c"),
        "DEL": ("characters", f"{ED} \x7f"),
        "DSA": ("dsa", line("ssh-dss", b"\1", b"\1", b"\1", b"\1")),
        "DSA with options": ("options", "no-pty " + line("ssh-dss", b"\1", b"\1", b"\1", b"\1")),
        "a certificate": ("certificate", line(CERTIFICATE, ED_KEY)),
        "an RSA certificate": ("certificate", line("ssh-rsa-cert-v01@openssh.com", E, good_n)),
        "a certificate that names a plain type outside": ("damaged", line("ssh-ed25519", ED_KEY, inner=CERTIFICATE)),
        "options": ("options", f"no-pty,no-port-forwarding {ED}"),
        "options with a command": ("options", f'command="echo hi" {ED}'),
        "the mark of an authority": ("options", f"@cert-authority *.example.com {ED}"),
        "a line of known_hosts": ("options", f"example.com {ED}"),
        "a type nobody has": ("type", f"ssh-ed448 {ED_BLOB}"),
        "a letter before the type": ("type", f"X{ED}"),
        "a type in capitals": ("type", f"SSH-ED25519 {ED_BLOB}"),
        "the blob without its type": ("type", ED_BLOB),
        "a PEM key on one line": ("type", "-----BEGIN PUBLIC KEY----- MFkw -----END PUBLIC KEY-----"),
        "a space that is none": ("type", ED.replace(" ", "\u00a0")),
        "a byte order mark": ("type", f"\ufeff{ED}"),
        "a signature type of RSA": ("type", f"rsa-sha2-512 {ED_BLOB}"),
        "PuTTY's form": ("type", "---- BEGIN SSH2 PUBLIC KEY ----"),
        "a type and nothing else": ("damaged", "ssh-ed25519"),
        "base64 without padding": ("damaged", line(SK_ED, ED_KEY, APPLICATION).rstrip("=")),
        "base64 with too much padding": ("damaged", f"{ED}===="),
        "base64 for URLs": ("damaged", _for_urls()),
        "base64 with a sign that is none": ("damaged", f"ssh-ed25519 {ED_BLOB[:-1]}*"),
        "base64 with bits nobody reads": ("damaged", _stray_bits()),
        "another type inside": ("damaged", line("ssh-ed25519", ED_KEY, inner="ssh-rsa")),
        "a byte after the key": ("damaged", line("ssh-ed25519", ED_KEY, after=b"\0")),
        "a string after the key": ("damaged", line("ssh-ed25519", ED_KEY, b"")),
        "cut in the key": ("damaged", f"ssh-ed25519 {base64.b64encode(raw[:-3]).decode()}"),
        "cut in a length": ("damaged", f"ssh-ed25519 {base64.b64encode(raw[:17]).decode()}"),
        "a length past the end": ("damaged", f"ssh-ed25519 {base64.b64encode(bytes([255] * 4) + raw).decode()}"),
        "a type and no key inside": ("damaged", line("ssh-ed25519")),
        "nothing inside": ("damaged", f"ssh-ed25519 {base64.b64encode(bytes(4)).decode()}"),
        "Ed25519 with 31 bytes": ("damaged", line("ssh-ed25519", ED_KEY[:-1])),
        "hardware with half a length for its application": (
            "damaged",
            line(SK_ED, ED_KEY, after=b"\0"),
        ),
        "hardware without an application": ("damaged", line(SK_ED, ED_KEY)),
        # Nothing is asked of the application, so only its length can tell.
        "cut in the application": (
            "damaged",
            f"{SK_ED} {base64.b64encode(packed(SK_ED.encode(), ED_KEY, APPLICATION)[:-1]).decode()}",
        ),
        "a compressed point": ("damaged", line("ecdsa-sha2-nistp256", b"nistp256", point(ec.SECP256R1(), compressed=True))),
        "a point of the wrong form": ("damaged", line("ecdsa-sha2-nistp256", b"nistp256", b"\6" + P256[1:])),
        "a point that is empty": ("damaged", line("ecdsa-sha2-nistp256", b"nistp256", b"")),
        "a point of another curve": ("damaged", line("ecdsa-sha2-nistp256", b"nistp256", P384)),
        "the name of another curve": ("damaged", line("ecdsa-sha2-nistp256", b"nistp384", P256)),
        "a curve and no point": ("damaged", line("ecdsa-sha2-nistp256", b"nistp256")),
        "RSA with 3071 bits": ("rsa_size", line("ssh-rsa", E, mpint(modulus(3071)))),
        "RSA with 2048 bits": ("rsa_size", line("ssh-rsa", E, mpint(modulus(2048)))),
        "RSA with 3065 bits, as many bytes as 3072": ("rsa_size", line("ssh-rsa", E, mpint(modulus(3065)))),
        "RSA with 16385 bits": ("rsa_size", line("ssh-rsa", E, mpint(modulus(16385)))),
        "RSA with an even modulus": ("damaged", line("ssh-rsa", E, mpint(modulus(3072) - 1))),
        "RSA with a negative modulus": ("damaged", line("ssh-rsa", E, good_n[1:])),
        "RSA with a zero too many": ("damaged", line("ssh-rsa", E, b"\0" + good_n)),
        "RSA with the exponent 1": ("damaged", line("ssh-rsa", mpint(1), good_n)),
        "RSA with an even exponent": ("damaged", line("ssh-rsa", mpint(65536), good_n)),
        "RSA with no exponent": ("damaged", line("ssh-rsa", b"", good_n)),
        "RSA with an exponent too large": ("damaged", line("ssh-rsa", mpint((1 << 24) + 1), good_n)),
        "RSA with a string too many": ("damaged", line("ssh-rsa", E, good_n, b"")),
        "RSA with one number": ("damaged", line("ssh-rsa", good_n)),
    }  # fmt: skip


def _for_urls() -> str:
    """A key whose blob is spelt with other signs in the alphabet for URLs."""
    key = line("ssh-ed25519", bytes([0xFB, 0xEF, 0xFF]) * 10 + b"\xfb\xef")
    return key.split(" ")[0] + " " + key.split(" ")[1].replace("+", "-").replace("/", "_")


def _stray_bits() -> str:
    """A key whose last sign before the padding carries bits that say nothing."""
    spelt = line(SK_ED, ED_KEY, APPLICATION)
    body = spelt.rstrip("=")
    return body[:-1] + chr(ord(body[-1]) + 1) + "=" * (len(spelt) - len(body))


def judge(text: str) -> dict[str, Any]:
    try:
        key = skt.parse_public_key(text)
    except skt.SshKeyTextError as exc:
        return {"refused": exc.reason, "message": str(exc)}
    return {"key_type": key.key_type, "text": key.text, "fingerprint": key.fingerprint}


def lines() -> list[dict[str, Any]]:
    recorded: list[dict[str, Any]] = []
    for name, (reason, text) in ({name: (None, text) for name, text in taken().items()} | refused()).items():
        outcome = judge(text)
        if outcome.get("refused") != reason:
            raise SystemExit(f"{name}: expected {reason}, got {outcome}")
        recorded.append({"name": name, "line": text} | outcome)
    room = skt.MAX_KEY_LINE_BYTES - len(ED) - 1
    for name, repeat, times, tail in (
        ("the longest line", "x", room, ""),
        ("a byte longer than that", "x", room, "x"),
        ("longer in bytes than in characters", "é", room // 2, "é"),
        ("too long with a line break that would be dropped", "x", room, "\n"),
    ):
        whole = f"{ED} {repeat * times}{tail}"
        recorded.append({"name": name, "head": f"{ED} ", "repeat": repeat, "times": times, "tail": tail} | judge(whole))
    return recorded


NAMES = [
    "laptop", " laptop ", "Alice's laptop", "café ☕", "x" * 64, "x" * 65, "😀" * 64, "😀" * 65, " " + "x" * 64 + " ",
    "", "   ", "a\tb", "a\nb", "\tlaptop", "a\0b", "a\x1b[31mb", "a\x7fb", "a\x80b", "a\x9bb", "a\u00a0b", "a\u200eb", "a\u200fb",
    "a\u200bb", "a\u2028b", "a\u2029b", "a\u202ab", "a\u202eb", "a\u202fb", "a\u2065b", "a\u2066b", "a\u2069b", "a\u206ab",
    "\x1b]0;title\x07", "\r\x1b[2K", "ab\u202e\u2066cd",
]  # fmt: skip


def main() -> None:
    corpus = {
        "limits": {
            "max_line_bytes": skt.MAX_KEY_LINE_BYTES,
            "min_rsa_bits": skt.MIN_RSA_BITS,
            "max_rsa_bits": skt.MAX_RSA_BITS,
            "max_name_chars": skt.MAX_KEY_NAME_CHARS,
        },
        "lines": lines(),
        "names": [{"text": text, "name": skt.clean_name(text), "shown": skt.without_controls(text)} for text in NAMES],
        # Half of a surrogate pair is no character. JSON spells one; no text of a port may keep it.
        "broken_name": {"json": '"a\\ud83d"', "name": skt.clean_name("a\ud83d")},
    }
    OUT.write_text(json.dumps(corpus, indent=1, ensure_ascii=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
