#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Webhook IdP delegation and its replay-protection cache."""

from __future__ import annotations

import hmac
import secrets
import time
from collections import OrderedDict
from typing import TYPE_CHECKING

from provide.telemetry import get_logger
from provide.uterm.json_nesting import loads
from provide.uterm.server.api_keys import canonical_tenant_id
from provide.uterm.server.audit import audit_event as _direct_audit_event
from provide.uterm.server.auth_roles import _DEFAULT_ROLE, _filter_known_roles
from provide.uterm.server.bridge.identity import IdentityProvider, Principal
from provide.uterm.server.connector_secrets import display_url
from provide.uterm.server.tracing import inject_trace_context

if TYPE_CHECKING:
    from typing import Any

    from fastapi import Request, WebSocket

logger = get_logger(__name__)


def audit_event(action: str, **kwargs: Any) -> None:
    """Emit an audit event, honouring a monkeypatch on the ``auth`` facade.

    The webhook IdP historically lived in ``provide.uterm.server.auth`` and
    tests patch ``auth.audit_event`` to spy on the failure path. Resolving the
    callable through that facade at call time (with a lazy import to avoid a
    module-load cycle) keeps those patches effective now that the code lives
    here, while plain calls dispatch to the real audit sink.
    """
    from provide.uterm.server import auth as _auth_facade

    sink = getattr(_auth_facade, "audit_event", _direct_audit_event)
    sink(action, **kwargs)


_REPLAY_CACHE_MAX_ENTRIES = 4096


class _BoundedReplayCache:
    """The verified response signatures seen lately, oldest first.

    L9 replay protection (layer 1): a signature's digest seen again within
    ``max_age_s`` of the first time is a replay. Bounded in time and number;
    past ``max_entries`` the oldest goes, and could be replayed for as long as
    its timestamp is still good.

    It is per process. A response replayed to another node is caught only by the
    nonce binding (``require_response_nonce``), and so is one flushed out here.
    """

    def __init__(self, max_age_s: float, max_entries: int = _REPLAY_CACHE_MAX_ENTRIES) -> None:
        self._max_age_s = max_age_s
        self._max_entries = max_entries
        # signature -> first-seen wall-clock timestamp; FIFO for eviction.
        self._seen: OrderedDict[str, float] = OrderedDict()

    def __len__(self) -> int:
        return len(self._seen)

    def __contains__(self, signature: str) -> bool:
        return signature in self._seen

    def _purge_stale(self, now: float) -> None:
        # Entries are inserted in time order, so the oldest live at the front;
        # stop at the first entry still within the window.
        for sig in list(self._seen):
            if now - self._seen[sig] > self._max_age_s:
                del self._seen[sig]
            else:
                break

    def seen_or_record(self, signature: str, *, now: float) -> bool:
        """Return True if ``signature`` is a replay; otherwise record it.

        A signature counts as a replay when it was already recorded and its
        first-seen timestamp is within ``max_age_s`` of ``now``. Stale entries
        are purged first, so a signature whose window has elapsed is treated as
        fresh (and re-recorded).
        """
        self._purge_stale(now)
        if signature in self._seen and now - self._seen[signature] <= self._max_age_s:
            return True
        self._seen[signature] = now
        self._seen.move_to_end(signature)
        # Hard cap: evict oldest entries beyond the bound.
        while len(self._seen) > self._max_entries:
            self._seen.popitem(last=False)
        return False


def _strings(data: dict[str, Any], name: str, absent: list[str]) -> list[str]:
    value = data.get(name, absent)
    if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
        raise ValueError(f"webhook IdP response {name} must be a list of strings")
    return value


def _principal_in(data: dict[str, Any]) -> Principal:
    """Who the answer says it is. What is not as described is refused, not guessed at.

    A list of scopes that went missing would be a grant nobody meant.
    """
    subject = data.get("subject_id")
    if not isinstance(subject, str) or not subject.strip():
        raise ValueError("webhook IdP response subject_id must be a name")
    claims = data.get("claims", {})
    if not isinstance(claims, dict):
        raise ValueError("webhook IdP response claims must be an object")
    display_name = data.get("display_name")
    if not isinstance(display_name, str | None):
        raise ValueError("webhook IdP response display_name must be a string")
    tenant_id = data.get("tenant_id")
    if not isinstance(tenant_id, str | None) or (tenant_id is not None and canonical_tenant_id(tenant_id) != tenant_id):
        raise ValueError("webhook IdP response tenant_id must be the id of a tenant")
    return Principal(
        subject_id=subject,
        tenant_id=tenant_id,
        # Only roles this server knows: another is no grant.
        roles=_filter_known_roles(_strings(data, "roles", [_DEFAULT_ROLE])),
        scopes=frozenset(_strings(data, "scopes", [])),
        claims=claims,
        display_name=display_name,
    )


class WebhookIdentityProvider(IdentityProvider):
    """IdentityProvider that delegates resolution to an external webhook."""

    def __init__(
        self,
        url: str,
        secret: str | None = None,
        timeout_s: float = 2.0,
        require_signed_response: bool = True,
        forward_headers: frozenset[str] | None = None,
        forward_cookies: frozenset[str] | None = None,
        require_response_nonce: bool = False,
        egress_proxy_url: str | None = None,
    ):
        self.url = url
        self._egress_proxy_url = egress_proxy_url
        self.secret = secret
        self.timeout_s = timeout_s
        # 1f: when True, the webhook's RESPONSE must carry a valid HMAC signature
        # (over the raw response bytes) or nobody is resolved.
        self.require_signed_response = require_signed_response
        # 1d: only these request headers/cookies are forwarded to the external
        # IdP — never the full request set. Empty = forward nothing (secure
        # default); the factory passes the curated auth-credential allow-list.
        self.forward_headers = forward_headers if forward_headers is not None else frozenset()
        self.forward_cookies = forward_cookies if forward_cookies is not None else frozenset()
        # L9 layer 3: when True, the IdP RESPONSE must echo the per-request nonce
        # (matching) or nobody is resolved. Defaults False for
        # backward-compat — an IdP that doesn't echo the nonce is still protected
        # by the per-instance replay cache (layer 1). Set True for HA / strict
        # request↔response binding where the per-instance cache isn't shared.
        self.require_response_nonce = require_response_nonce
        # L9 layer 1. A signature is good from one freshness window before its
        # timestamp until one after, so this long after it was first seen, too.
        from provide.uterm.server.webhook_signing import _DEFAULT_MAX_AGE_S

        self._replay_cache = _BoundedReplayCache(max_age_s=2 * _DEFAULT_MAX_AGE_S)

    async def resolve_principal(self, connection: Request | WebSocket) -> Principal | None:
        import json

        from provide.uterm.server import _http
        from provide.uterm.server.webhook_signing import build_webhook_signature, verified_digest

        all_headers = dict(getattr(connection, "headers", {}))
        all_cookies = dict(getattr(connection, "cookies", {}))

        # 1d: forward only the curated allow-list of credentials. Header keys are
        # matched case-insensitively (Starlette/httpx2 lower-case keys, but a
        # mixed-case mapping may reach us in tests/embedders); cookies match by
        # exact name.
        headers = {k: v for k, v in all_headers.items() if k.lower() in self.forward_headers}
        cookies = {k: v for k, v in all_cookies.items() if k in self.forward_cookies}

        # L9 layer 2: a fresh per-request nonce, carried BOTH inside the signed
        # request payload (so the request signature covers it) and as the
        # X-Uterm-Nonce header (so a non-validating IdP can echo it without
        # parsing the body). If the IdP echoes it in its (signed) response, we
        # verify the echo matches — cryptographically binding the response to
        # THIS request, defeating replay even across instances/HA.
        nonce = secrets.token_urlsafe(16)
        payload = {
            "headers": headers,
            "cookies": cookies,
            "action": "resolve_principal",
            "nonce": nonce,
        }

        body = json.dumps(payload, separators=(",", ":")).encode()
        req_headers: dict[str, str] = {"Content-Type": "application/json", "X-Uterm-Nonce": nonce}
        if self.secret:
            ts = str(time.time())
            req_headers["X-Uterm-Timestamp"] = ts
            req_headers["X-Uterm-Signature"] = build_webhook_signature(self.secret, body, ts)
        # Propagate the active W3C trace context onto the IDP resolution call so
        # the auth hop joins the same distributed trace. Via provide.telemetry
        # (OpenTelemetry-optional) — no-op when no span is active.
        inject_trace_context(req_headers)

        try:
            resp = await _http.send_checked(
                "POST",
                self.url,
                timeout=self.timeout_s,
                egress_proxy_url=self._egress_proxy_url,
                content=body,
                headers=req_headers,
            )
            if not resp.ok:
                raise ValueError(f"HTTP {resp.status_code}")

            # 1f: authenticate the RESPONSE itself. Verify the HMAC signature
            # over the RAW response bytes (resp.content) BEFORE trusting any
            # of its fields — a MITM/compromised transport could otherwise
            # forge a principal. A failed check raises into the except below
            # so the refusal is audited. The
            # principal is then built from json.loads(resp.content) so the
            # parsed data and the verified bytes can never diverge.
            if self.require_signed_response:
                now = time.time()
                digest = verified_digest(
                    self.secret,
                    resp.content,
                    resp.headers.get("X-Uterm-Signature"),
                    resp.headers.get("X-Uterm-Timestamp"),
                    now=now,
                )
                if digest is None:
                    raise ValueError("webhook IdP response signature verification failed")
                # L9 layer 1. By the digest, not the header, which whoever
                # replays an answer may spell in another way that verifies.
                if self._replay_cache.seen_or_record(digest, now=now):
                    raise ValueError("webhook IdP response replay detected")

            data = loads(resp.content)
            if not isinstance(data, dict):
                raise ValueError("webhook IdP response is not a JSON object")

            # L9 layer 2/3: bind the response to this request via the nonce.
            # ``echoed`` is what the IdP returned in its signed body.
            #   * require_response_nonce=True → the echo MUST be present and
            #     match (else reject) — strict request↔response binding.
            #   * require_response_nonce=False → a present echo must still
            #     match (a present-but-wrong nonce is an attack → reject); an
            #     absent echo falls through to the replay-cache protection.
            echoed = data.get("nonce")
            if self.require_response_nonce:
                if echoed is None or not hmac.compare_digest(str(echoed), nonce):
                    raise ValueError("webhook IdP response nonce missing or mismatched")
            elif echoed is not None and not hmac.compare_digest(str(echoed), nonce):
                raise ValueError("webhook IdP response nonce mismatched")

            return _principal_in(data)
        except Exception as exc:
            shown, error = display_url(self.url), _http.error_text(exc)
            logger.warning(
                "webhook_auth_failed url=%s error=%s",
                shown,
                error,
            )
            # Surface the outage/attack signal in the structured audit
            # trail. Deliberately exclude the signing secret and raw request
            # headers from the detail so they never reach the audit log.
            audit_event(
                "auth.webhook_idp_failure",
                detail={"url": shown, "error": error},
            )
            # Finding #7: the caller is nobody, and the auth gate refuses it. An IdP
            # that answers "no" ends up here just as one that is down.
            return None
