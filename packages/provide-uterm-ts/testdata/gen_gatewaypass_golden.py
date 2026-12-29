#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the pass of an SSH gateway.

A pass opens one door of a server once (``docs/decisions/ard-ssh-gateway-login.md``). The
corpus holds good ones and every way to spoil one, with fixed keys and a fixed
clock. A port that accepts what the reference refuses lets somebody in.

* ``server`` is the verifier every row is judged by, unless the row names a
  ``server`` setting of its own: the ``audience``, the ``clock_skew_seconds`` as
  configured, the second it was ``started_at``, and the ``gateways`` it knows (names
  in ``keys``).
* ``keys``: a gateway's key pair in PEM. ``stranger`` is known to no server.
* ``passes``: one request each, with an empty table of used passes. The
  ``authorization`` headers it carries, whether it carries a cookie or an API key
  too (``other_credentials``), the door it knocks at (``act``, with the ``session_id``
  asked for) and the clock ``now``, in seconds. ``pass`` is what is read from it,
  or ``refused`` the reason, which goes to the log and never to the caller.
  ``proved`` is whether the refusal may repeat what the pass says: only its
  signature makes any of it evidence.
* ``histories``: passes one after the other against one table of used passes with
  room for ``limit``; ``allowed`` false is a gateway over its rate, which leaves the
  pass unused. ``remembered`` is the size of the table after the step.
* ``carries``: whether these ``Authorization`` headers are meant to be a pass. If so
  no other kind of login is looked at, wherever the request goes.
* ``audiences``: the origin a server's URL stands for, null for one that cannot be
  used, and whether a pass may be sent there (``safe``).
* ``gateway_ids``, ``public_keys``: what a server's configuration takes.
* ``made``: what a gateway puts into a pass made at ``now``; the ``jti`` is random
  and left out.
* ``limits``: the numbers all of this goes by.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_gatewaypass_golden.py
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
from dataclasses import asdict
from pathlib import Path
from typing import Any

from cryptography.hazmat.primitives.asymmetric import ec, ed25519, rsa
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature
from cryptography.hazmat.primitives.hashes import SHA256
from cryptography.hazmat.primitives.serialization import Encoding, NoEncryption, PrivateFormat, PublicFormat

from provide.uterm.server import gateway_pass as gp

OUT = Path(__file__).resolve().parent / "gatewaypass_golden.json"

NOW = 1_800_000_000
AUDIENCE = "https://uterm.example.com"
STARTED_AT = NOW - 1000
SKEW = 15
# The order of P-256, for the other signature that is as good as a given one.
P256_ORDER = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551


def private_key(name: str, curve: ec.EllipticCurve | None = None) -> ec.EllipticCurvePrivateKey:
    """A key that is the same on every run. For tests only: anybody can make it."""
    scalar = int.from_bytes(hashlib.sha256(f"uterm test gateway {name}".encode()).digest())
    return ec.derive_private_key(scalar % P256_ORDER, curve or ec.SECP256R1())


KEYS = {name: private_key(name) for name in ("office", "branch", "stranger")}
PUBLIC = {
    name: key.public_key().public_bytes(Encoding.PEM, PublicFormat.SubjectPublicKeyInfo).decode()
    for name, key in KEYS.items()
}
FINGERPRINT = "SHA256:" + base64.b64encode(hashlib.sha256(b"a person's key").digest()).decode().rstrip("=")
HEADER = {"alg": "ES256", "typ": "uterm-gateway+jwt"}


def jti(name: str) -> str:
    return hashlib.sha256(name.encode()).hexdigest()[:32]


def claims(name: str = "pass", **changes: Any) -> dict[str, Any]:
    """Good claims, for the door ``key`` unless said otherwise. ``...`` leaves one out."""
    said = {
        "iss": "office",
        "aud": AUDIENCE,
        "iat": NOW,
        "exp": NOW + 30,
        "jti": jti(name),
        "act": "key",
        "fp": FINGERPRINT,
        "ip": "192.0.2.7",
    } | changes
    return {key: value for key, value in said.items() if value is not ...}


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def text(value: Any) -> str:
    return value if isinstance(value, str) else json.dumps(value, separators=(",", ":"))


def es256(name: str, signed: str) -> bytes:
    r, s = decode_dss_signature(KEYS[name].sign(signed.encode(), ec.ECDSA(SHA256(), deterministic_signing=True)))
    return r.to_bytes(32) + s.to_bytes(32)


def token(body: Any, *, header: Any = HEADER, key: str = "office", signature: bytes | None = None) -> str:
    signed = f"{b64(text(header).encode())}.{b64(text(body).encode())}"
    return f"{signed}.{b64(es256(key, signed) if signature is None else signature)}"


def bearing(value: str) -> list[str]:
    return [f"UtermGateway {value}"]


def hs256(secret: bytes, body: Any, header: Any) -> str:
    signed = f"{b64(text(header).encode())}.{b64(text(body).encode())}"
    return f"{signed}.{b64(hmac.new(secret, signed.encode(), hashlib.sha256).digest())}"


GOOD = token(claims())
OPEN = claims("open", act="open", sid="demo")
SESSIONS = claims("sessions", act="sessions")
SIGNED, _, SIGNATURE = GOOD.rpartition(".")
RAW_SIGNATURE = base64.urlsafe_b64decode(SIGNATURE + "==")
OTHER_S = RAW_SIGNATURE[:32] + (P256_ORDER - int.from_bytes(RAW_SIGNATURE[32:])).to_bytes(32)
LONG_SID = "s" * 200


def row(name: str, expected: str | None, authorization: list[str], **request: Any) -> dict[str, Any]:
    return {
        "name": name,
        "expected": expected,
        "authorization": authorization,
        "other_credentials": False,
        "act": "key",
        "session_id": None,
        "now": NOW,
        "server": {},
    } | request


def spoiled(name: str, expected: str, **changes: Any) -> dict[str, Any]:
    return row(name, expected, bearing(token(claims(**changes))))


def rows() -> list[dict[str, Any]]:
    ordinary = {"iss": "provide-uterm", "aud": "provide-uterm-server", "sub": "mallory", "exp": NOW + 60}
    named_twice = text(claims())[:-1]
    at_open = {"act": "open", "session_id": "demo"}
    return [
        # Good ones.
        row("a pass for the key door", None, bearing(GOOD)),
        row("a pass for the list of sessions", None, bearing(token(SESSIONS)), act="sessions"),
        row("a pass for one session", None, bearing(token(OPEN)), **at_open),
        row("another gateway", None, bearing(token(claims(iss="branch"), key="branch"))),
        row("the scheme in another case", None, [f"utermgateway {GOOD}"]),
        row("names in another order", None, bearing(token(dict(reversed(list(claims().items())))))),
        row("spaces in the JSON", None, bearing(token(json.dumps(claims(), indent=2)))),
        row("the other signature of the same key", None, bearing(token(claims(), signature=OTHER_S))),
        row("an IPv6 address", None, bearing(token(claims(ip="2001:db8::7")))),
        row("a session id in another script", None, bearing(token(claims(act="open", sid="café-٣"))), act="open", session_id="café-٣"),
        row("the longest session id", None, bearing(token(claims(act="open", sid=LONG_SID))), act="open", session_id=LONG_SID),
        # The clock, at its edges.
        row("the longest lifetime", None, bearing(token(claims(exp=NOW + 60)))),
        spoiled("a second longer than that", "lifetime", exp=NOW + 61),
        row("the shortest lifetime", None, bearing(token(claims(exp=NOW + 1)))),
        spoiled("the last moment that every port reads exactly", "lifetime", exp=2**53 - 1),
        spoiled("no lifetime at all", "lifetime", exp=NOW),
        spoiled("over before it began", "lifetime", exp=NOW - 1),
        row("the last moment, skew included", None, bearing(GOOD), now=NOW + 44.999),
        row("the moment it is over", "expired", bearing(GOOD), now=NOW + 45),
        row("a gateway whose clock is ahead", None, bearing(GOOD), now=NOW - 3),
        row("one that is too far ahead", "not_yet", bearing(GOOD), now=NOW - 3.001),
        row("a small skew: a clock that is ahead", None, bearing(GOOD), now=NOW - 2, server={"clock_skew_seconds": 2}),
        row("a small skew: too far ahead", "not_yet", bearing(GOOD), now=NOW - 2.001, server={"clock_skew_seconds": 2}),
        row("no skew: the last moment", None, bearing(GOOD), now=NOW + 29.999, server={"clock_skew_seconds": 0}),
        row("no skew: over", "expired", bearing(GOOD), now=NOW + 30, server={"clock_skew_seconds": 0}),
        row("no skew: too early", "not_yet", bearing(GOOD), now=NOW - 0.001, server={"clock_skew_seconds": 0}),
        row("a skew below nothing is none", "expired", bearing(GOOD), now=NOW + 30, server={"clock_skew_seconds": -5}),
        row("a wider skew is not honoured here", "expired", bearing(GOOD), now=NOW + 45, server={"clock_skew_seconds": 300}),
        row("made before the server started", "before_start", bearing(GOOD), now=NOW + 5, server={"started_at": NOW + 1}),
        row("made at its start", "before_start", bearing(GOOD), server={"started_at": NOW}),
        row("the last that the clock furthest ahead has made before the start", "before_start", bearing(GOOD), server={"started_at": NOW - 2.999}),
        row("the first that no clock can have made before the start", None, bearing(GOOD), server={"started_at": NOW - 3}),
        row("a small skew: the last from before the start", "before_start", bearing(GOOD), server={"started_at": NOW - 1.999, "clock_skew_seconds": 2}),
        row("a small skew: the first from after it", None, bearing(GOOD), server={"started_at": NOW - 2, "clock_skew_seconds": 2}),
        row("no skew: earlier in the second the server started", "before_start", bearing(GOOD), now=NOW + 0.9, server={"started_at": NOW + 0.9, "clock_skew_seconds": 0}),
        row("no skew: made at its start", None, bearing(GOOD), server={"started_at": NOW, "clock_skew_seconds": 0}),
        # The wrong door.
        row("a key pass at the list", "door", bearing(GOOD), act="sessions"),
        row("a key pass at a session", "door", bearing(GOOD), **at_open),
        row("a list pass at the key door", "door", bearing(token(SESSIONS))),
        row("a list pass at a session", "door", bearing(token(SESSIONS)), **at_open),
        row("a session pass at the key door", "door", bearing(token(OPEN))),
        row("a session pass at the list", "door", bearing(token(OPEN)), act="sessions"),
        row("another session than the pass names", "session", bearing(token(OPEN)), act="open", session_id="other"),
        row("the same session in another case", "session", bearing(token(OPEN)), act="open", session_id="Demo"),
        # Who made it, and for whom.
        spoiled("another server", "audience", aud="https://other.example.com"),
        spoiled("the server's URL and not its origin", "audience", aud=AUDIENCE + "/"),
        spoiled("the server under http", "audience", aud="http://uterm.example.com"),
        spoiled("a gateway nobody configured", "gateway", iss="stranger"),
        row("the name of one gateway, the key of another", "signature", bearing(token(claims(), key="branch"))),
        row("the name of a gateway, a stranger's key", "signature", bearing(token(claims(), key="stranger"))),
        # The algorithm is never the token's choice.
        row("alg none, no signature", "malformed", bearing(token(claims(), header=HEADER | {"alg": "none"}, signature=b""))),
        row("alg none, a good signature", "header", bearing(token(claims(), header=HEADER | {"alg": "none"}))),
        row("HS256 with the public key as the secret", "header", bearing(hs256(PUBLIC["office"].encode(), claims(), HEADER | {"alg": "HS256"}))),
        row("that, called ES256", "signature", bearing(hs256(PUBLIC["office"].encode(), claims(), HEADER))),
        row("alg in another case", "header", bearing(token(claims(), header=HEADER | {"alg": "es256"}))),
        row("ES384", "header", bearing(token(claims(), header=HEADER | {"alg": "ES384"}))),
        row("RS256", "header", bearing(token(claims(), header=HEADER | {"alg": "RS256"}))),
        # An ordinary token is no pass, whoever signed it.
        row("an ordinary JWT", "header", bearing(token(ordinary, header={"alg": "ES256", "typ": "JWT"}))),
        row("good claims under the type of an ordinary JWT", "header", bearing(token(claims(), header={"alg": "ES256", "typ": "JWT"}))),
        row("no type", "header", bearing(token(claims(), header={"alg": "ES256"}))),
        row("the type in another case", "header", bearing(token(claims(), header=HEADER | {"typ": "UTERM-GATEWAY+JWT"}))),
        row("the type with its prefix", "header", bearing(token(claims(), header=HEADER | {"typ": "application/uterm-gateway+jwt"}))),
        row("a key in the header", "header", bearing(token(claims(), header=HEADER | {"kid": "office"}))),
        row("a critical extension", "header", bearing(token(claims(), header=HEADER | {"crit": ["exp"]}))),
        row("a header that names alg twice", "malformed", bearing(token(claims(), header='{"alg":"none","alg":"ES256","typ":"uterm-gateway+jwt"}'))),
        # Claims missing, too many, or of another type.
        *(spoiled(f"no {name}", "claims", **{name: ...}) for name in claims()),
        spoiled("a claim nobody asked for", "claims", sub="mallory"),
        spoiled("a role", "claims", role="admin"),
        spoiled("a session with the key door", "claims", sid="demo"),
        spoiled("a session with the list", "claims", act="sessions", sid="demo"),
        row("no session with a session's door", "claims", bearing(token(claims(act="open"))), **at_open),
        row("a session that is null", "claims", bearing(token(claims(act="open", sid=None))), **at_open),
        spoiled("an audience in a list", "claims", aud=[AUDIENCE]),
        spoiled("a gateway that is a number", "claims", iss=1),
        spoiled("a gateway that is null", "claims", iss=None),
        spoiled("a gateway in capitals", "claims", iss="Office"),
        spoiled("a door nobody has", "claims", act="admin"),
        spoiled("a door in a list", "claims", act=["key"]),
        spoiled("a time in words", "claims", iat=str(NOW)),
        spoiled("a time that is true", "claims", iat=True),
        spoiled("a time that is null", "claims", exp=None),
        *(
            row(f"a time written {shown}", "claims", bearing(token(text(claims(exp="AT")).replace('"AT"', written))))
            for shown, written in (
                ("with a fraction", f"{NOW + 30}.0"),
                ("with an exponent", "18e8"),
                ("negative", f"-{NOW}"),
                ("past what every port reads exactly", str(2**53)),
            )
        ),
        row("a time that is no number", "malformed", bearing(token(text(claims(exp="AT")).replace('"AT"', "NaN")))),
        row("a claim named twice", "malformed", bearing(token(named_twice + ',"iss":"branch"}'))),
        row("the same claim twice, the same way", "malformed", bearing(token(named_twice + ',"act":"key"}'))),
        spoiled("a jti in capitals", "claims", jti=jti("pass").upper()),
        spoiled("a jti that is short", "claims", jti=jti("pass")[:-1]),
        spoiled("a jti with a line break", "claims", jti=jti("pass") + "\n"),
        spoiled("a jti that is a UUID", "claims", jti="b8f2c1d0-6f5e-4d3c-9b2a-1f0e9d8c7b6a"),
        spoiled("a fingerprint in MD5", "claims", fp="MD5:16:27:ac:a5:76:28:2d:36:63:1b:56:4d:eb:df:a6:48"),
        spoiled("a fingerprint with padding", "claims", fp=FINGERPRINT + "="),
        spoiled("a fingerprint of 257 bits", "claims", fp=FINGERPRINT[:-1] + "B"),
        spoiled("a fingerprint without its prefix", "claims", fp=FINGERPRINT.removeprefix("SHA256:")),
        spoiled("an address that is a name", "claims", ip="example.com"),
        spoiled("an address with a port", "claims", ip="192.0.2.7:22"),
        spoiled("an address with zeros", "claims", ip="192.0.2.07"),
        spoiled("an address with a zone", "claims", ip="fe80::1%en0"),
        spoiled("an IPv6 address the long way", "claims", ip="2001:db8:0:0:0:0:0:7"),
        spoiled("an IPv6 address in capitals", "claims", ip="2001:DB8::7"),
        spoiled("an IPv4 address as an IPv6 one", "claims", ip="::ffff:192.0.2.7"),
        spoiled("an address that is empty", "claims", ip=""),
        *(
            row(f"a session id that is {shown}", "claims", bearing(token(claims(act="open", sid=sid))), act="open", session_id=sid)
            for shown, sid in (
                ("a path", "../../api/ssh-keys"),
                ("empty", ""),
                ("two words", "a b"),
                ("a line longer", "demo\n"),
                ("a byte too long", LONG_SID + "s"),
                ("too long only in UTF-8", "é" * 101),
            )
        ),
        # What is no pass to begin with.
        row("no header", "credentials", []),
        row("two passes", "credentials", bearing(GOOD) * 2),
        row("a pass and a bearer token", "credentials", [*bearing(GOOD), "Bearer x"]),
        row("a cookie or an API key beside it", "credentials", bearing(GOOD), other_credentials=True),
        row("two passes that a proxy joined", "malformed", [f"UtermGateway {GOOD}, UtermGateway {GOOD}"]),
        row("a pass sent as a bearer token", "malformed", [f"Bearer {GOOD}"]),
        row("a scheme and nothing else", "malformed", ["UtermGateway"]),
        row("two spaces", "malformed", [f"UtermGateway  {GOOD}"]),
        row("a tab", "malformed", [f"UtermGateway\t{GOOD}"]),
        row("something after it", "malformed", [f"UtermGateway {GOOD} "]),
        row("two parts", "malformed", bearing(SIGNED)),
        row("four parts", "malformed", bearing(f"{GOOD}.{SIGNATURE}")),
        row("padding", "malformed", bearing(f"{GOOD}==")),
        row("the other alphabet", "malformed", bearing(f"{SIGNED}.+{SIGNATURE[1:]}")),
        row("a signature spelt another way", "malformed", bearing(GOOD[:-1] + chr(ord(GOOD[-1]) + 1))),
        row("a part no bytes spell", "malformed", bearing(f"{GOOD}A" + "AA")),
        row("a signature a byte short", "signature", bearing(token(claims(), signature=RAW_SIGNATURE[:-1]))),
        row("a signature two bytes long that ends in X", "signature", bearing(token(claims(), signature=RAW_SIGNATURE + b"\0W"))),
        row("a signature a byte long", "signature", bearing(token(claims(), signature=RAW_SIGNATURE + b"\0"))),
        row("a signature in DER", "signature", bearing(token(claims(), signature=b"\x30\x44\x02\x20" + RAW_SIGNATURE[:32] + b"\x02\x20" + RAW_SIGNATURE[32:]))),
        row("a signature of zeros", "signature", bearing(token(claims(), signature=bytes(64)))),
        row("the signature of other claims", "signature", bearing(token(claims(exp=NOW + 31), signature=RAW_SIGNATURE))),
        row("claims that are a list", "malformed", bearing(token([claims()]))),
        row("claims that are no JSON", "malformed", bearing(token("{"))),
        row("claims with something after them", "malformed", bearing(token(text(claims()) + "{}"))),
        row("claims that are not UTF-8", "malformed", bearing(f"{b64(text(HEADER).encode())}.{b64(bytes([0x22, 0xFF, 0x22]))}.{SIGNATURE}")),
        row("claims after a byte order mark", "malformed", bearing(token("\ufeff" + text(claims())))),
        row("half a character", "malformed", bearing(token(text(claims(aud="AUD")).replace("AUD", "\\ud83d")))),
        row("half a character in a name", "malformed", bearing(token(text(claims(AUD=1)).replace("AUD", "\\ude00")))),
        row("the longest token that is read", "claims", bearing(_of_length(gp.MAX_PASS_CHARS))),
        row("one that is longer", "malformed", bearing(_of_length(gp.MAX_PASS_CHARS + 1))),
    ]  # fmt: skip


def _of_length(chars: int) -> str:
    """A signed token of exactly *chars* characters, with a claim too many in it."""
    for size in range(chars):
        made = token(claims(x="y" * size))
        if len(made) == chars:
            return made
        # The header is there to be padded where the claims cannot hit the number.
        if len(made) > chars:
            break
    made = token(claims(x="y" * (size - 1)))
    return token(claims(x="y" * (size - 1)), header=text(HEADER) + " " * ((chars - len(made)) * 3 // 4 + 1))


def verifier(
    server: dict[str, Any], *, used: gp.UsedPasses | None = None, allowed: list[bool] | None = None
) -> gp.PassVerifier:
    settings = {"clock_skew_seconds": SKEW, "started_at": STARTED_AT} | server
    return gp.PassVerifier(
        {name: gp.load_gateway_key(PUBLIC[name]) for name in ("office", "branch")},
        AUDIENCE,
        clock_skew_s=settings["clock_skew_seconds"],
        started_at=settings["started_at"],
        allow=lambda _gateway: allowed is None or allowed[-1],
        used=used,
    )


def judge(judged_by: gp.PassVerifier, request: dict[str, Any]) -> dict[str, Any]:
    try:
        said = judged_by.verify(
            request["authorization"],
            other_credentials=request["other_credentials"],
            act=request["act"],
            session_id=request["session_id"],
            now=request["now"],
        )
    except gp.PassRefusedError as exc:
        return {"refused": exc.reason, "proved": exc.refused is not None}
    return {"pass": asdict(said)}


def passes() -> list[dict[str, Any]]:
    recorded = []
    for request in rows():
        expected = request.pop("expected")
        outcome = judge(verifier(request["server"]), request)
        if outcome.get("refused") != expected:
            raise SystemExit(f"{request['name']}: expected {expected}, got {outcome}")
        recorded.append(request | outcome)
    return recorded


def histories() -> list[dict[str, Any]]:
    def one(name: str, **step: Any) -> dict[str, Any]:
        issued = step.pop("iat", NOW)
        good = claims(name, iat=issued, exp=issued + 30, iss=step.get("iss", "office"))
        step.pop("iss", None)
        request = row(name, None, bearing(token(good, key=good["iss"]))) | {"now": issued} | step
        return {key: value for key, value in request.items() if key != "expected"} | {
            "allowed": step.get("allowed", True)
        }

    told = [
        ("a pass is good once", 10, [one("a"), one("a"), one("b")]),
        ("not at another door either", 10, [one("a"), one("a", act="sessions")]),
        ("a refusal does not use it up", 10, [one("a", act="sessions"), one("a")]),
        ("over the rate it stays unused", 10, [one("a", allowed=False), one("a")]),
        ("the same id from another gateway", 10, [one("a"), one("a", iss="branch")]),
        ("remembered until it is over", 10, [one("a"), one("a", now=NOW + 44.999), one("a", now=NOW + 45), one("b", iat=NOW + 45)]),
        ("full: refused, and nothing dropped", 2, [one("a"), one("b"), one("c"), one("a"), one("d", iat=NOW + 45)]),
    ]  # fmt: skip
    recorded = []
    for name, limit, steps in told:
        used = gp.UsedPasses(limit)
        allowed: list[bool] = []
        judged_by = verifier({}, used=used, allowed=allowed)
        for step in steps:
            step.pop("server")
            allowed.append(step["allowed"])
            step.update(judge(judged_by, step), remembered=len(used))
        recorded.append({"name": name, "limit": limit, "steps": steps})
    return recorded


CARRIES = [
    [], ["Bearer x"], ["UtermGateway x"], ["utermgateway x"], ["UtermGateway"], ["UtermGateway\tx"], ["UtermGatewayX x"],
    ["Bearer UtermGateway"], ["Bearer x", "UtermGateway y"], ["Bearer x, UtermGateway y"], ["Bearer x,UtermGateway"], [""],
    ["Basic UtermGateway,"],
]  # fmt: skip

URLS = [
    "https://uterm.example.com", "https://uterm.example.com/", "https://UTERM.example.com:443/a/b", "HTTPS://uterm.example.com:8443",
    "https://uterm.example.com:0443", "http://uterm.example.com", "http://uterm.example.com:80", "http://uterm.example.com:443",
    "http://localhost:27780", "http://127.0.0.1:27780", "http://LOCALHOST", "http://[::1]:27780", "http://[0:0:0:0:0:0:0:1]:27780",
    "http://127.0.0.2", "http://[::2]:80", "http://localhost.example.com", "https://[2001:DB8::0:7]", "https://192.0.2.7:8443",
    "https://user:secret@uterm.example.com", "https://uterm.example.com?x=1", "https://uterm.example.com/#x", "https://uterm.example.com:0",
    "https://uterm.example.com:65535", "https://uterm.example.com:65536", "https://uterm.example.com:", "https://", "wss://uterm.example.com",
    "uterm.example.com", " https://uterm.example.com", "https://uterm.example.com\n", "https://uterm.example.com/a b", "https://bücher.example",
    "https://[::1", "https://[nonsense]", "https://[1:2]", "https://[fe80::1%25en0]", "https://uterm.example.com\\@evil.example", "",
]  # fmt: skip


def audiences() -> list[dict[str, Any]]:
    recorded = []
    for url in URLS:
        try:
            audience = gp.pass_audience(url)
        except ValueError:
            recorded.append({"url": url, "audience": None, "safe": False})
        else:
            recorded.append({"url": url, "audience": audience, "safe": gp.is_safe_origin(audience)})
    return recorded


GATEWAY_IDS = [
    "office",
    "a",
    "0",
    "a-",
    "a-1-b",
    "a" * 63,
    "a" * 64,
    "",
    "-a",
    "Office",
    "a_b",
    "a.b",
    "a b",
    "a\n",
    "é",
]


def public_keys() -> list[dict[str, Any]]:
    def spki(key: Any) -> str:
        return key.public_bytes(Encoding.PEM, PublicFormat.SubjectPublicKeyInfo).decode()

    office = PUBLIC["office"]
    seed = hashlib.sha256(b"uterm test ed25519").digest()
    # The primes of a fixed RSA key would only be in the way: a public one is enough.
    modulus = int.from_bytes(hashlib.shake_256(b"uterm test rsa").digest(256)) | (1 << 2047) | 1
    kinds = {
        "P-256": office,
        "with space around it": f"\n  {office}\n\n",
        "P-384": spki(private_key("office", ec.SECP384R1()).public_key()),
        "secp256k1": spki(private_key("office", ec.SECP256K1()).public_key()),
        "Ed25519": spki(ed25519.Ed25519PrivateKey.from_private_bytes(seed).public_key()),
        "RSA": spki(rsa.RSAPublicNumbers(65537, modulus).public_key()),
        "the private key": KEYS["office"].private_bytes(Encoding.PEM, PrivateFormat.PKCS8, NoEncryption()).decode(),
        "without its header lines": "".join(office.splitlines()[1:-1]),
        "empty": "",
        "cut short": "\n".join([*office.splitlines()[:-2], "-----END PUBLIC KEY-----"]),
    }
    recorded = []
    for name, pem in kinds.items():
        try:
            gp.load_gateway_key(pem)
        except ValueError as exc:
            recorded.append({"name": name, "pem": pem, "error": str(exc)})
        else:
            recorded.append({"name": name, "pem": pem, "error": None})
    return recorded


def made() -> list[dict[str, Any]]:
    recorded = []
    for act, session_id, now in (("key", None, NOW), ("sessions", None, NOW + 0.999), ("open", "demo", NOW + 1)):
        header = gp.make_pass(
            KEYS["office"], gateway="office", audience=AUDIENCE, act=act, fingerprint=FINGERPRINT, address="192.0.2.7",
            now=now, session_id=session_id,
        )  # fmt: skip
        parts = [json.loads(base64.urlsafe_b64decode(part + "==")) for part in header.split(" ")[1].split(".")[:2]]
        parts[1].pop("jti")
        recorded.append({"act": act, "session_id": session_id, "now": now, "header": parts[0], "claims": parts[1]})
    return recorded


def main() -> None:
    corpus = {
        "limits": {
            "scheme": gp.PASS_SCHEME,
            "lifetime_s": gp.PASS_LIFETIME_S,
            "max_lifetime_s": gp.MAX_PASS_LIFETIME_S,
            "max_skew_s": gp.MAX_PASS_SKEW_S,
            "max_ahead_s": gp.MAX_PASS_AHEAD_S,
            "max_used": gp.MAX_USED_PASSES,
            "max_chars": gp.MAX_PASS_CHARS,
        },
        "server": {
            "audience": AUDIENCE,
            "clock_skew_seconds": SKEW,
            "started_at": STARTED_AT,
            "gateways": ["office", "branch"],
        },
        "keys": {
            name: {
                "private_pem": key.private_bytes(Encoding.PEM, PrivateFormat.PKCS8, NoEncryption()).decode(),
                "public_pem": PUBLIC[name],
            }
            for name, key in KEYS.items()
        },
        "passes": passes(),
        "histories": histories(),
        "carries": [{"authorization": values, "carries": gp.carries_pass(values)} for values in CARRIES],
        "audiences": audiences(),
        "gateway_ids": [{"id": text, "valid": gp.is_gateway_id(text)} for text in GATEWAY_IDS],
        "public_keys": public_keys(),
        "made": made(),
    }
    OUT.write_text(json.dumps(corpus, indent=1, ensure_ascii=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
