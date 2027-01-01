#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import asyncio
import hashlib
import json
import re
import time
from collections import deque
from dataclasses import dataclass
from typing import Any, Protocol, runtime_checkable

from pydantic import BaseModel, Field

from provide.telemetry import event, get_logger
from provide.uterm.server import _http
from provide.uterm.server._net import EgressRoute
from provide.uterm.server.tracing import inject_trace_context
from provide.uterm.server.webhook_signing import build_webhook_signature, response_signature_ok

_sink_logger = get_logger(__name__)

# Most telemetry events waiting to be delivered; further ones are lost.
_MAX_QUEUED_EVENTS = 1024


@dataclass(frozen=True)
class PolicyContext:
    """Context for policy decisions in TermHub.

    ``client_id`` is a name within ``tenant_id``: the same one in another tenant
    is somebody else. ``session_tenant_id`` is the tenant of the session.
    """

    worker_id: str
    client_id: str | None = None
    tenant_id: str | None = None
    session_tenant_id: str | None = None
    role: str | None = None
    action: str | None = None
    metadata: dict[str, Any] | None = None


class PolicyDecision(BaseModel):
    """Decision returned by a PolicyGate."""

    action: str = Field(..., pattern="^(allow|deny|hold)$")
    request_id: str | None = None
    timeout_s: int = 60
    reason: str | None = None


@runtime_checkable
class PolicyGate(Protocol):
    """Protocol for external policy enforcement."""

    async def intercept_input(self, data: str, context: PolicyContext) -> PolicyDecision:
        """Return a PolicyDecision for the input."""
        ...


class NoOpPolicyGate:
    """Default policy gate that allows everything."""

    async def intercept_input(self, _data: str, _context: PolicyContext) -> PolicyDecision:
        return PolicyDecision(action="allow")


class _GovernanceWebhook:
    """One operator-configured governance endpoint: guarded, signed, and pooled."""

    def __init__(
        self, url: str, secret: str | None = None, timeout_s: float = 2.0, *, egress_proxy_url: str | None = None
    ) -> None:
        self.url = url
        self._egress_proxy_url = egress_proxy_url
        self.secret = secret
        self.timeout = timeout_s
        # Reuse one client across calls so HTTP keep-alive / connection pooling
        # avoids a fresh TLS handshake per keystroke (intercept_input is hot).
        self._client = _http.async_client(timeout=timeout_s, route=EgressRoute())

    async def aclose(self) -> None:
        """Release the pooled client's connection pool (lifecycle cleanup)."""
        await self._client.aclose()

    async def _post(self, payload: dict[str, Any]) -> _http.Answer:
        """POST *payload*, signed. Raises when the target is refused or unreachable."""
        return await self._send(*self._signed(payload))

    def _signed(self, payload: dict[str, Any]) -> tuple[bytes, dict[str, str]]:
        body = _encode_webhook_payload(payload)
        return body, _build_webhook_headers(self.secret, body)

    async def _send(self, body: bytes, headers: dict[str, str]) -> _http.Answer:
        return await _http.send_checked(
            "POST",
            self.url,
            timeout=self.timeout,
            egress_proxy_url=self._egress_proxy_url,
            client=self._client,
            content=body,
            headers=headers,
        )

    def _answered(self, resp: _http.Answer) -> bool:
        """Whether *resp* is an answer to act on: a 200 the webhook signed."""
        return resp.status_code == 200 and response_signature_ok(self.secret, resp)


class WebhookPolicyGate(_GovernanceWebhook):
    """Policy gate that delegates decisions to an external webhook."""

    async def intercept_input(self, data: str, context: PolicyContext) -> PolicyDecision:
        # Redact secrets out of the keystroke stream before it leaves the
        # process — the governance webhook is an external endpoint and must
        # never receive passwords/keys verbatim.
        payload = {
            "worker_id": context.worker_id,
            "client_id": context.client_id,
            "tenant_id": context.tenant_id,
            "session_tenant_id": context.session_tenant_id,
            "role": context.role,
            "action": context.action,
            "data": _governance_redactor().redact(data),
            "metadata": context.metadata,
        }
        try:
            resp = await self._post(payload)
            if self._answered(resp):
                body = resp.json()
                if "action" in body:
                    return PolicyDecision(**body)
                allow = body.get("allow") is True
                return PolicyDecision(action="allow" if allow else "deny")
            return PolicyDecision(action="deny")
        except Exception:
            return PolicyDecision(action="deny")


@runtime_checkable
class FanOutPolicyGate(Protocol):
    """Protocol for fan-out approval gating."""

    async def intercept_fanout(
        self,
        command: str,
        context: PolicyContext,
        group_id: str | None = None,
    ) -> PolicyDecision:
        """Evaluate if a fan-out command can proceed and return a gating decision."""
        ...


class WebhookFanOutPolicyGate(_GovernanceWebhook):
    """Fan-out policy gate that delegates to an external webhook."""

    async def intercept_fanout(
        self,
        command: str,
        context: PolicyContext,
        group_id: str | None = None,
    ) -> PolicyDecision:
        # Redact secrets out of the forwarded command for the same reason as
        # intercept_input — the fan-out webhook is an external endpoint.
        payload = {
            "worker_id": context.worker_id,
            "client_id": context.client_id,
            "tenant_id": context.tenant_id,
            "session_tenant_id": context.session_tenant_id,
            "role": context.role,
            "command": _governance_redactor().redact(command),
            "group_id": group_id,
            "metadata": context.metadata,
        }
        try:
            resp = await self._post(payload)
            if self._answered(resp):
                return PolicyDecision(**resp.json())
            return PolicyDecision(action="deny")
        except Exception:
            return PolicyDecision(action="deny")


class RedactionRule(BaseModel):
    """A regex-based redaction rule."""

    pattern: str
    replacement: str = "[REDACTED]"


@runtime_checkable
class OutputPolicyGate(Protocol):
    """Protocol for real-time terminal output inspection and redaction rules."""

    async def get_redaction_rules(self, context: PolicyContext) -> list[RedactionRule]:
        """Return the active redaction rules for this context."""
        ...


class ConnectionHeuristics(BaseModel):
    """Behavioral metrics for a single connection."""

    cps: float
    jitter: float
    timestamp: float


class BehavioralThresholds(BaseModel):
    """Thresholds for behavioral anomaly detection."""

    max_cps: float | None = None
    min_jitter: float | None = None


@runtime_checkable
class BehavioralAuditGate(Protocol):
    """Protocol for behavioral anomaly detection and gating."""

    async def audit_connection(
        self,
        heuristics: ConnectionHeuristics,
        context: PolicyContext,
        thresholds: BehavioralThresholds,
    ) -> PolicyDecision:
        """Evaluate behavioral metrics and return a gating decision."""
        ...


class NoOpBehavioralAuditGate:
    """Default behavioral gate that allows everything."""

    async def audit_connection(
        self,
        _heuristics: ConnectionHeuristics,
        _context: PolicyContext,
        _thresholds: BehavioralThresholds,
    ) -> PolicyDecision:
        return PolicyDecision(action="allow")


class WebhookBehavioralAuditGate(_GovernanceWebhook):
    """Behavioral gate that delegates to an external webhook."""

    def __init__(
        self,
        url: str,
        secret: str | None = None,
        timeout_s: float = 2.0,
        *,
        fail_open: bool = False,
        egress_proxy_url: str | None = None,
    ):
        # fail_open: when the webhook errors, allow (True) instead of the
        # secure default deny (False). Programmatic opt-out; surfacing it as a
        # GovernanceConfig field is a planned follow-up.
        super().__init__(url, secret, timeout_s, egress_proxy_url=egress_proxy_url)
        self.fail_open = fail_open

    async def audit_connection(
        self,
        heuristics: ConnectionHeuristics,
        context: PolicyContext,
        thresholds: BehavioralThresholds,
    ) -> PolicyDecision:
        payload = {
            "worker_id": context.worker_id,
            "client_id": context.client_id,
            "tenant_id": context.tenant_id,
            "session_tenant_id": context.session_tenant_id,
            "heuristics": heuristics.model_dump(),
            "thresholds": thresholds.model_dump(),
            "metadata": context.metadata,
        }
        try:
            resp = await self._post(payload)
            if self._answered(resp):
                return PolicyDecision(**resp.json())
            # Failing open is for a gate that could not answer. A 200 nobody
            # signed is an answer somebody else gave.
            return PolicyDecision(action="allow" if self.fail_open and resp.status_code != 200 else "deny")
        except Exception:
            return PolicyDecision(action="allow" if self.fail_open else "deny")


class TelemetryEvent(BaseModel):
    """Lifecycle telemetry event emitted by the AGPL node to a Fleet Manager sink."""

    event_type: str
    worker_id: str
    principal: str | None = None
    role: str | None = None
    metadata: dict[str, Any] = Field(default_factory=dict)
    # Caller supplies the timestamp via time.time() — models stay pure (no
    # side-effectful defaults) so they can be constructed deterministically
    # in tests without patching time.
    timestamp: float


@runtime_checkable
class TelemetrySink(Protocol):
    """Protocol for the upward Node→Fleet-Manager telemetry channel."""

    async def emit(self, event: TelemetryEvent) -> None:
        """Emit a lifecycle event to the sink. Must never raise, nor wait: a request does."""
        ...


class NoOpTelemetrySink:
    """Default telemetry sink that discards all events."""

    async def emit(self, event: TelemetryEvent) -> None:
        _ = event  # no-op sink; event intentionally discarded
        return


class WebhookTelemetrySink(_GovernanceWebhook):
    """Telemetry sink that POSTs signed events to an external webhook.

    ``emit`` only queues the event; a task delivers one after the other, in the
    order they happened. Telemetry is always **fail-open**: any transport or
    egress error is swallowed and logged at DEBUG level, and past
    :data:`_MAX_QUEUED_EVENTS` waiting events the new ones are lost, so a
    misbehaving or unreachable Fleet Manager endpoint can never hold up a
    request or a terminal.
    """

    def __init__(
        self, url: str, secret: str | None = None, timeout_s: float = 2.0, *, egress_proxy_url: str | None = None
    ) -> None:
        super().__init__(url, secret, timeout_s, egress_proxy_url=egress_proxy_url)
        self._queue: deque[tuple[bytes, dict[str, str]]] = deque()
        self._delivery: asyncio.Task[None] | None = None
        self._is_behind = False

    async def emit(self, event: TelemetryEvent) -> None:
        if len(self._queue) >= _MAX_QUEUED_EVENTS:
            # Said once each time it falls behind, not for every event.
            if not self._is_behind:
                _sink_logger.warning("telemetry_events_dropped reason=webhook_is_behind")
            self._is_behind = True
            return
        self._is_behind = False
        # Signed here: the trace is that of whatever caused the event.
        self._queue.append(self._signed(event.model_dump()))
        if self._delivery is None or self._delivery.done():
            self._delivery = asyncio.create_task(self._deliver())

    async def _deliver(self) -> None:
        while self._queue:
            try:
                await self._send(*self._queue.popleft())
            except Exception:
                _sink_logger.debug("telemetry_sink_error")

    async def drain(self) -> None:
        """Wait, for at most the webhook's timeout, until what was reported is delivered or lost."""
        if self._delivery is None:
            return
        await asyncio.wait({self._delivery}, timeout=self.timeout)
        if self._delivery.cancel():
            _sink_logger.warning("telemetry_webhook_drain_timed_out")

    async def aclose(self) -> None:
        await self.drain()
        await super().aclose()


# Standardized DAS Events for Terminal Sessions
EVENT_SESSION_REGISTERED = event("terminal", "session", "registered")
EVENT_SESSION_DISCONNECTED = event("terminal", "session", "disconnected")
EVENT_HIJACK_ACQUIRED = event("terminal", "hijack", "acquired")
EVENT_HIJACK_RELEASED = event("terminal", "hijack", "released")
EVENT_HIJACK_EXPIRED = event("terminal", "hijack", "expired")
EVENT_RATE_LIMIT_TRIGGERED = event("terminal", "ratelimit", "triggered")
EVENT_RESUME_FAILED = event("terminal", "resume", "failed")


class NoOpOutputPolicyGate:
    """Default output policy gate that performs no redaction."""

    async def get_redaction_rules(self, _context: PolicyContext) -> list[RedactionRule]:
        return []


class DefaultRulesOutputPolicyGate:
    """Apply the same built-in rules to each reader, with no outbound call."""

    async def get_redaction_rules(self, context: PolicyContext) -> list[RedactionRule]:
        from provide.uterm.server.bridge.hub.redaction_defaults import default_rules

        return default_rules()

    async def aclose(self) -> None:
        """No HTTP client to release."""


def output_rules(items: object) -> list[RedactionRule]:
    """Accept only bounded portable rules from the operator service."""
    if not isinstance(items, list) or len(items) > 32:
        raise ValueError("invalid output rules")
    rules = []
    for item in items:
        rule = RedactionRule.model_validate(item)
        if len(rule.pattern) > 256 or not re.fullmatch(
            r"(?:[a-zA-Z0-9 _:@/=-]|\\[dws.]|\[0-9\]|\[A-Za-z0-9\])+\+?", rule.pattern
        ):
            raise ValueError("invalid output pattern")
        if not re.fullmatch(r"[ -~]{1,64}", rule.replacement):
            raise ValueError("invalid output replacement")
        rules.append(rule)
    return rules


class WebhookOutputPolicyGate(_GovernanceWebhook):
    """Output policy gate that fetches redaction patterns from an external webhook."""

    def __init__(
        self, url: str, secret: str | None = None, timeout_s: float = 2.0, *, egress_proxy_url: str | None = None
    ) -> None:
        super().__init__(url, secret, timeout_s, egress_proxy_url=egress_proxy_url)
        self._answers: dict[bytes, asyncio.Task[tuple[float, list[RedactionRule]]]] = {}

    async def aclose(self) -> None:
        pending = [task for task in self._answers.values() if not task.done()]
        self._answers.clear()
        for task in pending:
            task.cancel()
        if pending:
            await asyncio.gather(*pending, return_exceptions=True)
        await super().aclose()

    async def _fetch(self, body: bytes) -> tuple[float, list[RedactionRule]]:
        from provide.uterm.server.bridge.hub.redaction_defaults import default_rules

        try:
            resp = await self._post(json.loads(body))
            rules = output_rules(resp.json()["rules"]) if self._answered(resp) else default_rules()
        except Exception:
            rules = default_rules()
        return time.monotonic() + 1.0, rules

    async def get_redaction_rules(self, context: PolicyContext) -> list[RedactionRule]:
        # Imported lazily: redaction_defaults imports RedactionRule from this
        # module, so a top-level import here would be circular.
        from provide.uterm.server.bridge.hub.redaction_defaults import default_rules

        payload = {
            "worker_id": context.worker_id,
            "client_id": context.client_id,
            "tenant_id": context.tenant_id,
            "session_tenant_id": context.session_tenant_id,
            "role": context.role,
            "action": "get_redaction_rules",
            "metadata": context.metadata,
        }
        try:
            body = _encode_webhook_payload(payload)
        except (TypeError, ValueError, RecursionError):
            return default_rules()
        key = hashlib.sha256(body).digest()
        # No await between lookup and insertion. A cancelled reader leaves
        # its bounded, timed request available to the other waiters.
        task = self._answers.get(key)
        if task is None or task.cancelled() or (task.done() and task.result()[0] <= time.monotonic()):
            if task is None and len(self._answers) >= 256:
                victim = next((k for k, t in self._answers.items() if t.done()), None)
                if victim is None:
                    return default_rules()
                del self._answers[victim]
            task = self._answers[key] = asyncio.create_task(self._fetch(body))
        _, rules = await asyncio.shield(task)
        return [rule.model_copy() for rule in rules]


# Lazily-built singleton redactor for outbound governance webhook payloads.
# Built lazily because redaction_defaults imports RedactionRule from this
# module, so importing it at module load time would be circular. The redactor
# is stateless after construction, so a single shared instance is safe.
_GOVERNANCE_REDACTOR: Any = None


def _governance_redactor() -> Any:
    """Return the shared StreamRedactor seeded with the built-in default rules."""
    global _GOVERNANCE_REDACTOR
    if _GOVERNANCE_REDACTOR is None:
        from provide.uterm.server.bridge.hub.redaction import StreamRedactor
        from provide.uterm.server.bridge.hub.redaction_defaults import default_rules

        _GOVERNANCE_REDACTOR = StreamRedactor(default_rules())
    return _GOVERNANCE_REDACTOR


def without_secrets(text: str) -> str:
    """*text* as somebody may read it who is not to know the secrets in it.

    To be asked for the whole text, before any cut: a cut could leave part of a
    secret that no rule knows.
    """
    return str(_governance_redactor().redact(text))


def _encode_webhook_payload(payload: dict[str, Any]) -> bytes:
    return json.dumps(payload, separators=(",", ":")).encode("utf-8")


def _build_webhook_headers(secret: str | None, body: bytes) -> dict[str, str]:
    headers: dict[str, str] = {"Content-Type": "application/json"}
    if secret:
        ts = str(time.time())
        headers["X-Uterm-Timestamp"] = ts
        headers["X-Uterm-Signature"] = build_webhook_signature(secret, body, ts)
    # Propagate the active W3C trace context (traceparent) onto the outbound
    # governance webhook so distributed traces survive the hop. Via
    # provide.telemetry (OpenTelemetry-optional) — no-op when no span is active.
    # Covers every governance webhook, which share this builder.
    inject_trace_context(headers)
    return headers
