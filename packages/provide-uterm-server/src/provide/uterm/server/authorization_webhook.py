#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Authorization decided by a policy engine that is asked over HTTP.

Whoever asks whether something may be done gets a yes or a no, and no answer is
a no: nothing is opened on the strength of one. What has been opened already is
another matter. Its guard has to know a no from an engine that is down, and
listens for the second with :func:`unanswered`.
"""

from __future__ import annotations

import json
import time
from contextlib import contextmanager
from contextvars import ContextVar
from typing import TYPE_CHECKING, Any, TypeVar

from provide.uterm.server import _http
from provide.uterm.server._net import EgressRoute
from provide.uterm.server.webhook_signing import build_webhook_signature, response_signature_ok

if TYPE_CHECKING:
    from collections.abc import Callable, Generator

    from provide.uterm.server.auth import Principal
    from provide.uterm.server.authorization import Capability
    from provide.uterm.server.models import SessionDefinition
    from provide.uterm.server.profiles import ConnectionProfile


_T = TypeVar("_T")

# What was asked and not answered, for whoever listens in this context.
_UNANSWERED: ContextVar[list[str] | None] = ContextVar("uterm_authz_unanswered", default=None)


@contextmanager
def unanswered() -> Generator[list[str]]:
    """Collect the questions that the engine gives no answer to while this is open."""
    questions: list[str] = []
    token = _UNANSWERED.set(questions)
    try:
        yield questions
    finally:
        _UNANSWERED.reset(token)


class WebhookAuthorizationProvider:
    """Authorization provider that delegates decisions to an external webhook."""

    def __init__(
        self,
        url: str,
        secret: str | None = None,
        timeout_s: float = 2.0,
        *,
        require_signed_response: bool = True,
        egress_proxy_url: str | None = None,
    ):
        self.url = url
        self._egress_proxy_url = egress_proxy_url
        self.secret = secret
        self.timeout = timeout_s
        # Parity with webhook IdP: when a shared secret is configured, require a
        # signed response by default so a MITM cannot mint {"allow": true}.
        # When no secret is configured, signed-response verification is skipped
        # (callers should set a secret in production).
        self.require_signed_response = require_signed_response and bool((secret or "").strip())
        # Reuse one client across calls so HTTP keep-alive / connection pooling
        # survives between authorization checks. Constructing it here opens no
        # sockets — the async client connects lazily on the first request.
        self._client = _http.async_client(timeout=timeout_s, route=EgressRoute())

    async def aclose(self) -> None:
        """Release the shared client's connection pool (lifecycle cleanup)."""
        await self._client.aclose()

    def _signed_headers(self, body: bytes) -> dict[str, str]:
        headers: dict[str, str] = {"Content-Type": "application/json"}
        if self.secret:
            ts = str(time.time())
            headers["X-Uterm-Timestamp"] = ts
            headers["X-Uterm-Signature"] = build_webhook_signature(self.secret, body, ts)
        return headers

    async def _post(self, body: bytes) -> _http.Answer:
        """POST *body*, signed, to the addresses the egress guard passes."""
        return await _http.send_checked(
            "POST",
            self.url,
            timeout=self.timeout,
            egress_proxy_url=self._egress_proxy_url,
            client=self._client,
            content=body,
            headers=self._signed_headers(body),
        )

    def _response_signature_ok(self, resp: _http.Answer) -> bool:
        return not self.require_signed_response or response_signature_ok(self.secret, resp)

    async def _ask(self, payload: dict[str, Any], read: Callable[[dict[str, Any]], _T], otherwise: _T) -> _T:
        """What *read* makes of the engine's answer to *payload*; *otherwise* if it gives none.

        A refused address, an engine that is away or fails, a signature that is
        not its own and a body that says nothing are all no answer.
        """
        body = json.dumps(payload, separators=(",", ":")).encode()
        try:
            resp = await self._post(body)
            if resp.status_code != 200:
                why = f"status {resp.status_code}"
            elif not self._response_signature_ok(resp):
                why = "signature"
            else:
                return read(resp.json())
        except Exception as exc:
            why = type(exc).__name__
        questions = _UNANSWERED.get()
        if questions is not None:
            questions.append(f"{payload['action']}: {why}")
        return otherwise

    async def _check(self, principal: Principal, action: str, **context: Any) -> bool:
        payload = {
            "principal": {
                "subject_id": principal.subject_id,
                "tenant_id": principal.tenant_id,
                "roles": list(principal.roles),
                "scopes": list(principal.scopes),
                "claims": principal.claims,
            },
            "action": action,
            "context": context,
        }
        return await self._ask(payload, lambda said: said.get("allow") is True, False)

    async def capabilities_for(self, principal: Principal) -> frozenset[Capability]:
        # Webhooks usually return specific booleans, but for full cap sets we might need a separate endpoint.
        # No answer grants no capabilities.
        payload = {
            "subject_id": principal.subject_id,
            "tenant_id": principal.tenant_id,
            "action": "capabilities",
        }
        return await self._ask(payload, lambda said: frozenset(said.get("capabilities", [])), frozenset())

    async def has_capability(self, principal: Principal, capability: Capability) -> bool:
        return await self._check(principal, capability)

    async def is_admin(self, principal: Principal) -> bool:
        """Ask the policy: the role in a token says nothing about one that it has taken away."""
        return await self._check(principal, "admin")

    async def is_owner(self, principal: Principal, session: SessionDefinition) -> bool:
        return await self._check(principal, "session.owner", session_id=session.session_id)

    async def can_read_session(self, principal: Principal, session: SessionDefinition) -> bool:
        return await self._check(principal, "session.read", session_id=session.session_id)

    async def can_read_recording(self, principal: Principal, session: SessionDefinition) -> bool:
        return await self._check(principal, "session.recording.read", session_id=session.session_id)

    async def can_create_session(self, principal: Principal) -> bool:
        return await self._check(principal, "session.control.create")

    async def can_mutate_session(self, principal: Principal, session: SessionDefinition, action: Capability) -> bool:
        return await self._check(principal, action, session_id=session.session_id)

    async def can_read_profile(self, principal: Principal, profile: ConnectionProfile) -> bool:
        return await self._check(principal, "profile.read", profile_id=profile.profile_id)

    async def can_mutate_profile(self, principal: Principal, profile: ConnectionProfile) -> bool:
        return await self._check(principal, "profile.mutate", profile_id=profile.profile_id)

    async def resolve_browser_role(self, principal: Principal, session: SessionDefinition) -> str:
        # Complex resolution might be handled by the External Management Tier directly
        payload = {
            "principal": {
                "subject_id": principal.subject_id,
                "tenant_id": principal.tenant_id,
                "roles": list(principal.roles),
            },
            "session_id": session.session_id,
            "action": "resolve_role",
        }

        # Filter the webhook-returned role to the canonical allow-list
        # at the boundary (case-folded), mirroring the IDP role path —
        # a compromised/misconfigured policy engine must not be able to
        # mint a privileged or bogus role string. ``_filter_known_roles``
        # yields a non-empty frozenset (falling back to viewer), so
        # ``next(iter(...))`` is always safe.
        from provide.uterm.server.auth_roles import _filter_known_roles

        # No answer resolves to the least privileged role.
        return await self._ask(
            payload, lambda said: next(iter(_filter_known_roles([said.get("role", "viewer")]))), "viewer"
        )
