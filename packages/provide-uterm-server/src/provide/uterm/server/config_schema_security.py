#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The ``[security]`` section of the server configuration."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any, Literal

from pydantic import field_serializer, field_validator

from provide.uterm.bridge.contracts import Visibility  # noqa: TC001 — Pydantic needs it at runtime
from provide.uterm.server.config_schema_base import ServerBaseModel
from provide.uterm.server.egress_proxy import mask_egress_proxy_url, validate_egress_proxy_url

if TYPE_CHECKING:
    from collections.abc import Iterable


class SecurityConfig(ServerBaseModel):
    """Response headers, and what outbound requests may reach and how."""

    mode: Literal["strict", "dev"] = "strict"
    # Escape hatch for intentionally serving the relaxed (dev) header set on a
    # non-loopback host. Mirrors AuthConfig.header_mode_acknowledged: the
    # startup validator rejects security.mode='dev' on a routable bind unless
    # this flag is set, so a dev config can't silently ship to prod.
    dev_mode_acknowledged: bool = False
    csp: str | None = None
    hsts: str | None = None
    x_frame_options: str | None = None
    x_content_type_options: str | None = None
    referrer_policy: str | None = None
    permissions_policy: str | None = None
    # When True, connector targets that resolve to private / loopback /
    # link-local / multicast / unspecified / reserved addresses are blocked.
    # Default False preserves the intended use-case: SSHing into internal
    # servers is the tool's purpose.  Enable in multi-tenant / hosted
    # deployments where tenants must not reach the operator's internal network.
    # Cloud-metadata IPs (169.254.169.254, 100.100.100.200, fd00:ec2::254) are
    # ALWAYS blocked regardless of this flag.
    block_private_connector_targets: bool = False
    # When True, ``fetch``, ``render`` and ``cast`` of a ``ushell`` session reach
    # the internet only: loopback, private, link-local and cloud-metadata
    # addresses are refused, a redirect's too, as they are for a webhook, and
    # the requests leave through ``egress_proxy_url`` if there is one. Default
    # False: only admins use ``ushell``, and they reach whatever the server
    # does. Switch it on in a cloud, where the metadata address hands out the
    # server's own credentials.
    ushell_block_private_addresses: bool = False
    # When True, /metrics and /metrics/prometheus require an authenticated
    # (non-anonymous) principal. Default False keeps them open for the usual
    # Prometheus scraping convention (protect at the network/proxy layer);
    # enable it to require auth when the endpoints are reachable from untrusted
    # networks.
    metrics_require_auth: bool = False
    # Visibility applied to a session created WITHOUT an explicit ``visibility``.
    # ``public`` (default, back-compat) means any authenticated viewer can list,
    # read, and subscribe to it; ``operator`` restricts it to the operator role
    # and ``private`` to the owner/admins. Set ``private`` for a "private unless
    # shared" posture so a low-trust viewer cannot enumerate every default
    # session. An explicit per-session ``visibility`` always overrides this.
    default_session_visibility: Visibility = "public"
    # A proxy every webhook request leaves through: session webhooks and the
    # authorization, identity, policy, recording, discovery and PAM ones. The
    # keys at ``auth.jwt_jwks_url`` are fetched through it as well. Unset
    # (default), each is resolved, checked, and sent straight to the checked
    # addresses. HTTP_PROXY and the other environment variables are never read.
    # ``http://`` or ``https://``, a host and a port, optionally with
    # credentials before the host, as in any URL.
    #
    # With a proxy, literal IP targets are still checked here, and a loopback
    # target, where one is permitted, is still dialled directly. Other host
    # NAMES are not resolved locally, since a proxy-only network often cannot;
    # the name goes to the proxy, which becomes responsible for refusing
    # internal addresses. There is no fallback to a direct connection.
    # Connectors (SSH, telnet, WebSocket, VNC) do not use it.
    egress_proxy_url: str | None = None

    def __repr_args__(self) -> Iterable[tuple[str | None, Any]]:
        """Print the proxy without the credentials it holds."""
        for name, value in super().__repr_args__():
            yield name, mask_egress_proxy_url(value) if name == "egress_proxy_url" else value

    @field_validator("egress_proxy_url")
    @classmethod
    def _validate_egress_proxy_url(cls, value: str | None) -> str | None:
        return None if value is None else validate_egress_proxy_url(value)

    @field_serializer("egress_proxy_url")
    def _dump_egress_proxy_url(self, value: str | None) -> str | None:
        return mask_egress_proxy_url(value)
