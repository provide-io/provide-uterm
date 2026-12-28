#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The pass an SSH gateway makes for one request, and what a server believes of it.

A pass is a JWT that opens one door once: it says which gateway asks, which SSH
key a person has proved to it, and from where. It never says who the person is
or what they may do. The design is ``docs/decisions/ard-ssh-gateway-login.md``; the corpus
``gatewaypass`` holds every port to the answers given here.

Nothing here knows a web framework: :class:`PassVerifier` is given the header
values and the clock, and either returns the pass or raises
:class:`PassRefusedError`, whose ``reason`` is for the log and the audit trail
and never for whoever sent the pass.
"""

from __future__ import annotations

import base64
import heapq
import json
import re
import secrets
from dataclasses import dataclass
from ipaddress import IPv6Address, ip_address
from typing import TYPE_CHECKING, Any, NoReturn

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature, encode_dss_signature
from cryptography.hazmat.primitives.hashes import SHA256
from cryptography.hazmat.primitives.serialization import load_pem_public_key

from provide.uterm.server.config_schema_session import MAX_SESSION_ID_BYTES, is_session_id_text

if TYPE_CHECKING:
    from collections.abc import Callable, Mapping, Sequence

#: The scheme of the ``Authorization`` header that carries a pass.
PASS_SCHEME = "UtermGateway"  # noqa: S105 — a scheme
PASS_ALGORITHM = "ES256"  # noqa: S105 — an algorithm
PASS_TYPE = "uterm-gateway+jwt"  # noqa: S105 — a media type

#: The doors, by the ``act`` that opens each.
ACT_KEY = "key"
ACT_SESSIONS = "sessions"
ACT_OPEN = "open"

#: Where a person registers a key. A gateway names it to whoever it refuses, and
#: it does not know where the server has its other pages.
KEYS_PAGE = "/app/ssh-keys"

#: The longest time a pass may be good for, the most any clock may be off by,
#: and what a gateway gives the passes it makes.
MAX_PASS_LIFETIME_S = 60
MAX_PASS_SKEW_S = 15
#: The most a gateway's clock may be ahead. For as long after its start a server
#: takes no pass, so this one is short.
MAX_PASS_AHEAD_S = 3
PASS_LIFETIME_S = 30
#: Used passes that are remembered at once.
MAX_USED_PASSES = 100_000
#: The longest token that is read at all, in characters.
MAX_PASS_CHARS = 4096
#: The largest number that every port reads exactly.
MAX_SAFE_INTEGER = 9_007_199_254_740_991

# At the start of a header, or of another one that a proxy has joined to it.
_SCHEME = re.compile(rf"(?:\A|,)[ \t]*{PASS_SCHEME}(?:[ \t,]|\Z)", re.IGNORECASE)
_CREDENTIALS = re.compile(rf"(?i:{PASS_SCHEME}) ([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)")
_GATEWAY_ID = re.compile(r"[a-z0-9][a-z0-9-]{0,62}")
_PASS_ID = re.compile(r"[0-9a-f]{32}")
# 32 bytes in base64 without padding: the last character carries four bits.
_FINGERPRINT = re.compile(r"SHA256:[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]")
_URL = re.compile(r"(?i:(https?))://(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9._-]+)(?::([0-9]{1,5}))?(/[^?#\s\\]*)?")
_DEFAULT_PORTS = {"http": 80, "https": 443}
_LOOPBACK = frozenset({"localhost", "127.0.0.1", "[::1]"})

_COORDINATE_BYTES = 32
_HEADER = {"alg": PASS_ALGORITHM, "typ": PASS_TYPE}
_CLAIMS = frozenset({"iss", "aud", "iat", "exp", "jti", "act", "fp", "ip"})


class PassRefusedError(Exception):
    """A pass that opens nothing.

    ``gateway`` is set once the signature has proved who made the pass, and
    ``refused`` is then what it says; before that nothing in it is evidence.
    """

    #: What the request is answered with.
    status = 401

    def __init__(self, reason: str, refused: GatewayPass | None = None) -> None:
        super().__init__(reason)
        self.reason = reason
        self.refused = refused


class PassRateError(PassRefusedError):
    """A good pass from a gateway that has asked too often in this second."""

    status = 429


class PassEarlyError(PassRefusedError):
    """A gateway's own pass that may have been used before the server started; the next one is good."""

    status = 503


@dataclass(frozen=True, slots=True)
class GatewayPass:
    """What a pass says."""

    gateway: str
    audience: str
    issued_at: int
    expires_at: int
    pass_id: str
    act: str
    fingerprint: str
    address: str
    session_id: str | None = None


def is_gateway_id(text: str) -> bool:
    """Whether *text* may name a gateway."""
    return _GATEWAY_ID.fullmatch(text) is not None


def is_fingerprint(text: str) -> bool:
    """Whether *text* is the SHA-256 fingerprint of a key, as OpenSSH writes it."""
    return _FINGERPRINT.fullmatch(text) is not None


def pass_audience(url: str) -> str:
    """The origin of *url*, which is what a pass for that server names.

    Lower case, without the port its scheme has anyway; an IPv6 address in its
    shortest form. What cannot be read, or holds a password, a query or a
    fragment, raises ``ValueError`` without quoting it.
    """
    match = _URL.fullmatch(url)
    if match is None:
        raise ValueError("must be an http(s) URL without a user, a query or a fragment")
    scheme, host = match[1].lower(), match[2].lower()
    if host.startswith("["):
        try:
            host = f"[{IPv6Address(host[1:-1])}]"
        except ValueError:
            raise ValueError("holds an IPv6 address that is none") from None
    port = int(match[3]) if match[3] else _DEFAULT_PORTS[scheme]
    if not 0 < port < 65536:
        raise ValueError("holds a port that is none")
    return f"{scheme}://{host}" if port == _DEFAULT_PORTS[scheme] else f"{scheme}://{host}:{port}"


def is_safe_origin(origin: str) -> bool:
    """Whether a pass may travel to *origin*: over TLS, or not leave this machine."""
    scheme, _, rest = origin.partition("://")
    return scheme == "https" or re.sub(r":[0-9]+\Z", "", rest) in _LOOPBACK


def load_gateway_key(pem: str) -> ec.EllipticCurvePublicKey:
    """The public key of a gateway from its PEM; ``ValueError`` if it is no P-256 public key."""
    try:
        key = load_pem_public_key(pem.strip().encode())
    except Exception:
        # Not chained: whatever was pasted here may be a private key.
        raise ValueError("is not a public key in PEM") from None
    if not isinstance(key, ec.EllipticCurvePublicKey) or not isinstance(key.curve, ec.SECP256R1):
        raise ValueError("is not a P-256 key")
    return key


def carries_pass(authorization: Sequence[str]) -> bool:
    """Whether any of the ``Authorization`` headers is meant to be a pass."""
    return any(_SCHEME.search(value) for value in authorization)


def make_pass(
    key: ec.EllipticCurvePrivateKey,
    *,
    gateway: str,
    audience: str,
    act: str,
    fingerprint: str,
    address: str,
    now: float,
    session_id: str | None = None,
) -> str:
    """The value of the ``Authorization`` header for one request."""
    claims: dict[str, Any] = {
        "iss": gateway,
        "aud": audience,
        "iat": int(now),
        "exp": int(now) + PASS_LIFETIME_S,
        "jti": secrets.token_hex(16),
        "act": act,
        "fp": fingerprint,
        "ip": address,
    }
    if session_id is not None:
        claims["sid"] = session_id
    signed = f"{_encode(_json(_HEADER))}.{_encode(_json(claims))}"
    r, s = decode_dss_signature(key.sign(signed.encode(), ec.ECDSA(SHA256())))
    signature = _encode(r.to_bytes(_COORDINATE_BYTES) + s.to_bytes(_COORDINATE_BYTES))
    return f"{PASS_SCHEME} {signed}.{signature}"


class UsedPasses:
    """The ids of the passes that were used, each until its pass has expired.

    It never drops one that is still good: when it is full, there is no room for
    another.
    """

    def __init__(self, limit: int = MAX_USED_PASSES) -> None:
        self._limit = limit
        self._ids: set[str] = set()
        self._expiry: list[tuple[float, str]] = []

    def __len__(self) -> int:
        return len(self._ids)

    def use(self, pass_id: str, *, until: float, now: float) -> str | None:
        """Take note of *pass_id*; the reason if it cannot be used."""
        while self._expiry and self._expiry[0][0] <= now:
            self._ids.remove(heapq.heappop(self._expiry)[1])
        if pass_id in self._ids:
            return "used"
        if len(self._ids) >= self._limit:
            return "full"
        self._ids.add(pass_id)
        heapq.heappush(self._expiry, (until, pass_id))
        return None


class PassVerifier:
    """Judges the passes of the configured gateways for one server.

    ``allow`` is asked, once a pass has proved good, whether its gateway may have
    another lookup now. It is asked before the pass counts as used, so that no
    gateway can fill the table of used passes for the others.
    """

    def __init__(
        self,
        gateways: Mapping[str, ec.EllipticCurvePublicKey],
        audience: str,
        *,
        clock_skew_s: int,
        started_at: float,
        allow: Callable[[str], bool],
        used: UsedPasses | None = None,
    ) -> None:
        self._gateways = dict(gateways)
        self._audience = audience
        self._skew = min(max(clock_skew_s, 0), MAX_PASS_SKEW_S)
        self._ahead = min(self._skew, MAX_PASS_AHEAD_S)
        # Any pass from before this may have been used already, by the clock that
        # is furthest ahead, and the table of used ones begins empty.
        self._first = started_at + self._ahead
        self._allow = allow
        self._used = UsedPasses() if used is None else used

    def verify(
        self,
        authorization: Sequence[str],
        *,
        other_credentials: bool,
        act: str,
        session_id: str | None,
        now: float,
    ) -> GatewayPass:
        """The pass in *authorization*, if it opens the door *act* now.

        *other_credentials* says whether the request carries a cookie or an API
        key also; *session_id* is the session the request asks for.
        """
        if len(authorization) != 1 or other_credentials:
            raise PassRefusedError("credentials")
        signed, header, claims, signature = _read(authorization[0])
        if header != _HEADER:
            raise PassRefusedError("header")
        said = _claims(claims)
        key = self._gateways.get(said.gateway)
        if key is None:
            raise PassRefusedError("gateway")
        if not _is_signed(key, signed, signature):
            raise PassRefusedError("signature")
        until = said.expires_at + self._skew
        self._judge(said, act, session_id, now, until)
        if not self._allow(said.gateway):
            raise PassRateError("rate", said)
        unusable = self._used.use(said.pass_id, until=until, now=now)
        if unusable is not None:
            raise PassRefusedError(unusable, said)
        return said

    def _judge(self, said: GatewayPass, act: str, session_id: str | None, now: float, until: int) -> None:
        reason = None
        if said.audience != self._audience:
            reason = "audience"
        elif not 0 < said.expires_at - said.issued_at <= MAX_PASS_LIFETIME_S:
            reason = "lifetime"
        elif said.issued_at > now + self._ahead:
            reason = "not_yet"
        elif now >= until:
            reason = "expired"
        elif said.issued_at < self._first:
            raise PassEarlyError("before_start", said)
        elif said.act != act:
            reason = "door"
        elif said.session_id != session_id:
            reason = "session"
        if reason is not None:
            raise PassRefusedError(reason, said)


def _json(value: dict[str, Any]) -> bytes:
    return json.dumps(value, separators=(",", ":")).encode()


def _encode(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def _malformed() -> NoReturn:
    raise PassRefusedError("malformed") from None


def _decode(text: str) -> bytes:
    """What base64url *text* spells, if it is the one way to spell it."""
    if len(text) % 4 == 1:
        _malformed()
    data = base64.urlsafe_b64decode(text + "==")
    if _encode(data) != text:
        _malformed()
    return data


def _object(data: bytes) -> dict[str, Any]:
    """The JSON object *data* is; a name that comes twice, or what is no JSON, is refused.

    A number that is not written in digits alone becomes ``None`` or a float,
    neither of which a claim may be.
    """

    def _pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
        found = dict(pairs)
        if len(found) != len(pairs):
            _malformed()
        return found

    def _digits(text: str) -> int | None:
        return int(text) if text.isdigit() else None

    try:
        value = json.loads(
            data.decode(),
            object_pairs_hook=_pairs,
            parse_int=_digits,
            parse_constant=lambda _text: _malformed(),
        )
        # Half of a surrogate pair is no character: this raises for one, in any text.
        json.dumps(value, ensure_ascii=False).encode()
    except (ValueError, RecursionError):
        _malformed()
    if not isinstance(value, dict):
        _malformed()
    return value


def _read(authorization: str) -> tuple[bytes, dict[str, Any], dict[str, Any], bytes]:
    match = _CREDENTIALS.fullmatch(authorization)
    if match is None or len(authorization) > len(PASS_SCHEME) + 1 + MAX_PASS_CHARS:
        _malformed()
    header, claims, signature = match.groups()
    return f"{header}.{claims}".encode(), _object(_decode(header)), _object(_decode(claims)), _decode(signature)


def _claims(claims: dict[str, Any]) -> GatewayPass:
    names = _CLAIMS | {"sid"} if claims.get("act") == ACT_OPEN else _CLAIMS
    if set(claims) != names:
        raise PassRefusedError("claims")
    texts = {name: value for name, value in claims.items() if isinstance(value, str)}
    times = [claims[name] for name in ("iat", "exp")]
    # ``type`` and not ``isinstance``: to Python a boolean is a number.
    if len(texts) != len(claims) - len(times) or any(type(at) is not int or at > MAX_SAFE_INTEGER for at in times):
        raise PassRefusedError("claims")
    session_id = texts.get("sid")
    if not (
        is_gateway_id(texts["iss"])
        and _PASS_ID.fullmatch(texts["jti"])
        and texts["act"] in (ACT_KEY, ACT_SESSIONS, ACT_OPEN)
        and is_fingerprint(texts["fp"])
        and _is_address(texts["ip"])
        and (session_id is None or _is_session_id(session_id))
    ):
        raise PassRefusedError("claims")
    return GatewayPass(
        gateway=texts["iss"],
        audience=texts["aud"],
        issued_at=times[0],
        expires_at=times[1],
        pass_id=texts["jti"],
        act=texts["act"],
        fingerprint=texts["fp"],
        address=texts["ip"],
        session_id=session_id,
    )


def _is_session_id(text: str) -> bool:
    return is_session_id_text(text) and len(text.encode()) <= MAX_SESSION_ID_BYTES


def _is_address(text: str) -> bool:
    """Whether *text* is an IP address in its one short form, without a zone.

    An IPv4 address is written as one, never as the IPv6 address it maps to.
    """
    try:
        address = ip_address(text)
    except ValueError:
        return False
    if isinstance(address, IPv6Address) and (address.scope_id is not None or address.ipv4_mapped is not None):
        return False
    return str(address) == text


def _is_signed(key: ec.EllipticCurvePublicKey, signed: bytes, signature: bytes) -> bool:
    if len(signature) != 2 * _COORDINATE_BYTES:
        return False
    r = int.from_bytes(signature[:_COORDINATE_BYTES])
    s = int.from_bytes(signature[_COORDINATE_BYTES:])
    try:
        key.verify(encode_dss_signature(r, s), signed, ec.ECDSA(SHA256()))
    except InvalidSignature:
        return False
    return True
