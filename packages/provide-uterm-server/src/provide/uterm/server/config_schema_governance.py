#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Governance configuration and the shared secure outbound URL rule."""

from __future__ import annotations

from typing import Literal
from urllib.parse import urlparse

from pydantic import Field, model_validator

from provide.uterm.server.config_schema_base import ServerBaseModel

_LOOPBACK_HOSTS = frozenset({"localhost", "127.0.0.1", "::1"})


def _require_secure_url(url: str | None, field_name: str) -> None:
    """Reject a cleartext ``http://`` outbound URL unless its host is loopback.

    ``https://`` is always allowed; ``http://`` is allowed only for loopback
    hosts (local dev). Any other scheme, or ``http://`` to a routable host,
    raises -- these channels carry HMAC secrets, auth headers, and the JWKS
    used to validate admin tokens, so cleartext to a remote host is unsafe.
    """
    if not url:
        return
    try:
        parsed = urlparse(url)
    except ValueError:
        # Not chained: urllib may quote the user info.
        raise ValueError(f"{field_name} is not a valid URL") from None
    if parsed.scheme == "https":
        return
    if parsed.scheme != "http":
        raise ValueError(f"{field_name} must use http(s)")
    host = (parsed.hostname or "").lower()
    if host in _LOOPBACK_HOSTS or host.endswith(".localhost"):
        return
    raise ValueError(f"{field_name} must use https:// (cleartext http:// is only allowed for loopback hosts)")


class GovernanceConfig(ServerBaseModel):
    """Configuration for external policy and telemetry hooks."""

    policy_webhook_url: str | None = None
    policy_webhook_secret: str | None = None
    policy_webhook_timeout_s: float = 2.0
    output_policy: Literal["off", "default", "webhook"] = "off"
    output_policy_webhook_url: str | None = None
    output_policy_webhook_secret: str | None = Field(default=None, repr=False)
    output_policy_webhook_timeout_s: float = 2.0

    discovery_provider: str = "webhook"
    registry_webhook_url: str | None = None
    registry_webhook_secret: str | None = None
    registry_webhook_interval_s: float = 60.0

    authz_webhook_url: str | None = None
    authz_webhook_secret: str | None = None
    authz_webhook_timeout_s: float = 2.0

    behavioral_audit_url: str | None = None
    behavioral_audit_secret: str | None = None
    behavioral_audit_interval_s: float = 30.0
    behavioral_max_cps: float | None = None
    behavioral_min_jitter: float | None = None
    behavioral_fail_open: bool = False

    telemetry_webhook_url: str | None = None
    telemetry_webhook_secret: str | None = None
    telemetry_webhook_timeout_s: float = 2.0

    external_connectors: list[str] = Field(default_factory=list)

    @model_validator(mode="after")
    def _validate_outbound_url_schemes(self) -> GovernanceConfig:
        endpoint = self.output_policy_webhook_url
        secret = self.output_policy_webhook_secret
        if self.output_policy == "webhook":
            if not endpoint or not endpoint.strip():
                raise ValueError("governance.output_policy requires output_policy_webhook_url")
            if secret is not None and not secret.strip():
                raise ValueError("governance.output_policy_webhook_secret must not be blank")
        elif endpoint is not None or secret is not None:
            raise ValueError("governance.output_policy must be webhook to configure its endpoint")
        if not 0 < self.output_policy_webhook_timeout_s <= 60:
            raise ValueError("governance.output_policy_webhook_timeout_s must be in (0, 60]")
        _require_secure_url(endpoint, "governance.output_policy_webhook_url")
        _require_secure_url(self.policy_webhook_url, "governance.policy_webhook_url")
        _require_secure_url(self.registry_webhook_url, "governance.registry_webhook_url")
        _require_secure_url(self.authz_webhook_url, "governance.authz_webhook_url")
        _require_secure_url(self.behavioral_audit_url, "governance.behavioral_audit_url")
        _require_secure_url(self.telemetry_webhook_url, "governance.telemetry_webhook_url")
        return self
