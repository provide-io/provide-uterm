#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Dial of a console, for the human VNC WebSocket relay and for ``gui/attach``.

Resolves a seeded/runtime :class:`GraphicalTargetDefinition` (protocol ``rfb`` or
``litevirt``) to a duplex binary stream pair of RFB.

For ``rfb`` TLS is opt-in via target ``config`` keys (or ``rfbs://`` endpoint form before
normalization):

* ``tls`` / ``ssl`` (bool) — wrap the TCP socket with TLS (default False).
* ``tls_insecure`` / ``ssl_insecure`` (bool) — skip cert verify + hostname
  check (lab self-signed only). Default **False** (fail-closed verify-on).

For ``litevirt``, where the console comes over gRPC
(:mod:`provide.uterm.litevirt`, an extra of ``provide-uterm-platform``):

* ``vm_name`` — the machine whose console it is.
* ``insecure_no_tls`` (``true``, no other spelling) — without TLS, which is only
  for a host that is this machine. There is no TLS without verification.

A target is looked up in the caller's own tenant, and its host is checked by the
connector egress guard before the dial, which then connects to the address that
was checked. Dial failures, refused hosts and targets that are missing or no console return ``None`` so the WS route
closes with 1013 ``upstream unavailable``.
"""

from __future__ import annotations

import asyncio
import contextlib
import ipaddress
import socket
import ssl
import threading
import time
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, BinaryIO, cast

from provide.telemetry import get_logger
from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server.egress import EgressBlockedError, assert_connector_target_allowed
from provide.uterm.server.graphical_targets import (
    PROTOCOL_LITEVIRT,
    PROTOCOL_RFB,
    GraphicalTargetDefinition,
    InMemoryGraphicalTargetRegistry,
    parse_litevirt_endpoint,
    parse_rfb_endpoint,
    scope_for_tenant,
)
from provide.uterm.vnc import shut_down

if TYPE_CHECKING:
    from collections.abc import Callable, Generator

    from provide.uterm.server.bridge.routes.ws_gui_vnc import UpstreamDuplexFactory
    from provide.uterm.vnc.human_relay import SupportsFileno

logger = get_logger(__name__)

# Default TCP connect timeout (seconds). Lab and production RFB peers should
# answer quickly; keep this short so a dead target fails closed promptly.
DEFAULT_CONNECT_TIMEOUT_S = 5.0

NOT_IN_TIME = "the console was not ready in time"

_TRUE_STRINGS = frozenset({"1", "true", "yes", "on"})
_FALSE_STRINGS = frozenset({"0", "false", "no", "off"})


@dataclass(frozen=True, slots=True)
class RfbDialConfig:
    """Resolved plain/TLS dial parameters for one RFB target."""

    host: str
    port: int
    tls: bool = False
    tls_insecure: bool = False
    connect_timeout_s: float = DEFAULT_CONNECT_TIMEOUT_S
    target_id: str = ""

    def endpoint_label(self) -> str:
        scheme = "rfbs" if self.tls else "rfb"
        return f"{scheme}://{self.host}:{self.port}"


@dataclass(frozen=True, slots=True)
class LitevirtDialConfig:
    """How the console of a machine on a litevirt host is reached."""

    host: str
    port: int
    vm_name: str = ""
    plain: bool = False
    target_id: str = ""

    def endpoint_label(self) -> str:
        return f"litevirt://{self.host}:{self.port}"


class ConsoleUnsupportedError(Exception):
    """This server is installed without what it takes to speak to the console."""


def _as_bool(value: object, *, default: bool = False) -> bool:
    if value is None:
        return default
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return bool(value)
    if isinstance(value, str):
        lowered = value.strip().lower()
        if lowered in _TRUE_STRINGS:
            return True
        if lowered in _FALSE_STRINGS:
            return False
    return default


def _config_map(target: GraphicalTargetDefinition) -> dict[str, object]:
    raw = target.config if isinstance(target.config, dict) else {}
    return {str(k): v for k, v in raw.items()}


def _litevirt_dial(target: GraphicalTargetDefinition) -> LitevirtDialConfig:
    cfg = _config_map(target)
    host, port = parse_litevirt_endpoint(target.endpoint)
    vm_name = cfg.get("vm_name")
    return LitevirtDialConfig(
        host=host,
        port=port,
        vm_name=vm_name if isinstance(vm_name, str) else "",
        # No other spelling of it: this is what keeps a console off the network.
        plain=cfg.get("insecure_no_tls") is True,
        target_id=target.target_id,
    )


def dial_config_from_target(target: GraphicalTargetDefinition) -> RfbDialConfig | LitevirtDialConfig | None:
    """How the console of *target* is dialled, or ``None`` when it has none on the network.

    An RFB endpoint may still be the pre-validate form ``rfbs://host:port``; after
    :meth:`GraphicalTargetDefinition.validate` it is normalized to ``host:port``
    and TLS flags live only in ``config``.
    """
    protocol = (target.protocol or "").strip().lower()
    if protocol == PROTOCOL_LITEVIRT:
        return _litevirt_dial(target)
    if protocol != PROTOCOL_RFB:
        return None

    cfg = _config_map(target)
    endpoint_raw = (target.endpoint or "").strip()
    tls_from_scheme = endpoint_raw.lower().startswith("rfbs://")
    # parse_rfb_endpoint only accepts rfb:// or host:port — normalize rfbs first.
    parse_endpoint = endpoint_raw
    if tls_from_scheme:
        parse_endpoint = "rfb://" + endpoint_raw[len("rfbs://") :]
    host, port = parse_rfb_endpoint(parse_endpoint if parse_endpoint else None)

    tls = tls_from_scheme or _as_bool(cfg.get("tls"), default=False) or _as_bool(cfg.get("ssl"), default=False)
    tls_insecure = _as_bool(cfg.get("tls_insecure"), default=False) or _as_bool(cfg.get("ssl_insecure"), default=False)
    timeout_raw = cfg.get("connect_timeout_s", DEFAULT_CONNECT_TIMEOUT_S)
    try:
        # Untyped config value: float() rejects bad types/values and the except below falls back.
        timeout_s = float(timeout_raw)  # type: ignore[arg-type]  # ty:ignore[invalid-argument-type]
    except (TypeError, ValueError):
        timeout_s = DEFAULT_CONNECT_TIMEOUT_S
    if timeout_s <= 0:
        timeout_s = DEFAULT_CONNECT_TIMEOUT_S

    return RfbDialConfig(
        host=host,
        port=port,
        tls=tls,
        tls_insecure=tls_insecure,
        connect_timeout_s=timeout_s,
        target_id=target.target_id,
    )


def _ssl_context(*, tls_insecure: bool) -> ssl.SSLContext:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    if tls_insecure:
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
    else:
        ctx.check_hostname = True
        ctx.verify_mode = ssl.CERT_REQUIRED
        ctx.load_default_certs()
    return ctx


@contextlib.contextmanager
def hung_up_at(connection: SupportsFileno, deadline: float) -> Generator[None, None, None]:
    """End *connection* when the block is not through by *deadline*, on the monotonic clock.

    What reads from it then finds the end of it. A time limit of the socket's own
    would be one for each read, and a console that sends a byte now and then would
    never reach it.
    """
    timer = threading.Timer(deadline - time.monotonic(), shut_down, (connection, socket.SHUT_RD, socket.SHUT_WR))
    timer.daemon = True
    timer.start()
    try:
        yield
    finally:
        timer.cancel()
    # Read after the timer is cancelled: if it is not too late now, it never fired.
    if time.monotonic() >= deadline:
        raise TimeoutError(NOT_IN_TIME)


def open_rfb_upstream(
    dial: RfbDialConfig,
    deadline: float,
    *,
    create_connection: Callable[..., socket.socket] | None = None,
) -> tuple[BinaryIO, BinaryIO]:
    """TCP(+TLS) dial *dial* and return ``(makefile_rb, makefile_wb)``.

    A TLS handshake is given up at *deadline*, on the monotonic clock.

    *create_connection* is injectable for unit tests (signature of
    :func:`socket.create_connection`). The returned streams share the same
    underlying socket; closing either is enough (caller should close both).
    """
    connect = create_connection or socket.create_connection
    raw = connect((dial.host, dial.port), dial.connect_timeout_s)
    sock: socket.socket | ssl.SSLSocket = raw
    # On error, close whatever still owns the fd: the raw socket until TLS wrap
    # transfers ownership to the SSL socket, then None (closing sock suffices).
    owned: socket.socket | None = raw
    try:
        if dial.tls:
            ctx = _ssl_context(tls_insecure=dial.tls_insecure)
            # server_hostname required for SNI / verify when hostname is a name;
            # for IP + insecure lab mode, pass host anyway (check_hostname off).
            sock = ctx.wrap_socket(raw, server_hostname=dial.host, do_handshake_on_connect=False)
            owned = None  # ownership transferred to sock
            with hung_up_at(sock, deadline):
                sock.do_handshake()
        sock.settimeout(None)
        # Unbuffered binary makefiles: RFB peers send ProtocolVersion then wait
        # (no EOF). Default buffered makefile("rb") can block a large read until
        # the buffer fills, stalling the human relay until the peer closes.
        # makefile has no closefd=; close both stream ends in the relay finally.
        # SocketIO satisfies the binary-stream protocol; cast to the declared type.
        upstream_r = cast("BinaryIO", sock.makefile("rb", buffering=0))
        upstream_w = cast("BinaryIO", sock.makefile("wb", buffering=0))
        # makefile() keeps a ref on the socket object.
        return upstream_r, upstream_w
    except Exception:
        if owned is not None:
            owned.close()
        else:
            sock.close()
        raise


def resolve_rfb_target(
    registry: InMemoryGraphicalTargetRegistry,
    tenant_id: str | None,
    target_id: str | None,
) -> GraphicalTargetDefinition | None:
    """Look up *target_id* within *tenant_id*; another tenant's target is absent."""
    if not target_id or not str(target_id).strip():
        return None
    scope, _ = scope_for_tenant(tenant_id or "")
    if scope is None:
        return None
    tid = str(target_id).strip()
    try:
        return registry.get(scope, tid)
    except Exception as exc:
        logger.debug("vnc_target_lookup_error target_id=%s error=%s", tid, exc)
        return None


def dial_checked(
    dial: RfbDialConfig,
    addresses: tuple[str, ...],
    deadline: float,
    create_connection: Callable[..., socket.socket] | None = None,
) -> tuple[BinaryIO, BinaryIO]:
    """Dial *dial*, connecting only to the already-checked *addresses*, until *deadline*."""

    def connect(target: tuple[str, int], timeout: float) -> socket.socket:
        refused: OSError = OSError("no address to dial")
        for address in addresses:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError(NOT_IN_TIME)
            try:
                return (create_connection or socket.create_connection)((address, target[1]), min(timeout, left))
            except OSError as exc:
                refused = exc
        raise refused

    return open_rfb_upstream(dial, deadline, create_connection=connect)


async def checked_addresses(dial: RfbDialConfig | LitevirtDialConfig, *, block_private: bool) -> tuple[str, ...]:
    """The addresses of the console's host, or :class:`EgressBlockedError` when one is out of bounds."""
    addresses = await assert_connector_target_allowed(dial.host, block_private=block_private)
    if isinstance(dial, LitevirtDialConfig) and dial.plain:
        for address in addresses:
            parsed = ipaddress.ip_address(address)
            if not (getattr(parsed, "ipv4_mapped", None) or parsed).is_loopback:
                raise EgressBlockedError("insecure_no_tls is only for a host that is this machine")
    return addresses


def open_console(
    dial: RfbDialConfig | LitevirtDialConfig,
    addresses: tuple[str, ...],
    deadline: float,
    create_connection: Callable[..., socket.socket] | None = None,
) -> tuple[BinaryIO, BinaryIO]:
    """Open the console's stream of RFB at the already-checked *addresses*, until *deadline*."""
    if isinstance(dial, RfbDialConfig):
        return dial_checked(dial, addresses, deadline, create_connection)
    try:
        # An extra of another package, and with a library of its own.
        from provide.uterm import litevirt
    except ImportError as exc:
        raise ConsoleUnsupportedError(
            "litevirt consoles need the extra provide-uterm-platform[litevirt] on the server"
        ) from exc
    return litevirt.open_console(dial.host, dial.port, addresses, dial.vm_name, plain=dial.plain, deadline=deadline)


def make_vnc_upstream_factory(
    registry: InMemoryGraphicalTargetRegistry,
    *,
    block_private: bool = False,
    create_connection: Callable[..., socket.socket] | None = None,
) -> UpstreamDuplexFactory:
    """Return a ``hub.vnc_upstream_factory`` that dials the consoles of *registry*.

    *block_private* is the deployment's ``block_private_connector_targets``;
    cloud-metadata addresses are refused either way.
    """

    async def factory(
        _worker_id: str, target_id: str | None, tenant_id: str | None
    ) -> tuple[BinaryIO, BinaryIO] | None:
        target = resolve_rfb_target(registry, tenant_id, target_id)
        if target is None:
            logger.info("vnc_upstream_missing_target target_id=%s", target_id)
            return None
        dial = dial_config_from_target(target)
        if dial is None:
            logger.info(
                "vnc_upstream_no_console target_id=%s protocol=%s",
                target.target_id,
                target.protocol,
            )
            return None
        deadline = time.monotonic() + TerminalDefaults.CONSOLE_HANDSHAKE_S
        try:
            addresses = await checked_addresses(dial, block_private=block_private)
        except EgressBlockedError as exc:
            logger.warning("vnc_upstream_egress_blocked target_id=%s error=%s", dial.target_id, exc)
            return None
        try:
            # The dial blocks for up to connect_timeout_s per address.
            streams = await asyncio.to_thread(open_console, dial, addresses, deadline, create_connection)
        except ConsoleUnsupportedError as exc:
            logger.warning("vnc_upstream_unsupported target_id=%s error=%s", dial.target_id, exc)
            return None
        except ssl.SSLError as exc:
            # ssl.SSLError subclasses OSError, so this must precede the OSError
            # handler or TLS failures would be misreported as generic dial errors.
            logger.warning(
                "vnc_upstream_tls_failed target_id=%s endpoint=%s error=%s",
                dial.target_id,
                dial.endpoint_label(),
                exc,
            )
            return None
        except OSError as exc:
            logger.warning(
                "vnc_upstream_dial_failed target_id=%s endpoint=%s error=%s",
                dial.target_id,
                dial.endpoint_label(),
                exc,
            )
            return None
        logger.info(
            "vnc_upstream_dial_ok target_id=%s endpoint=%s dial=%s",
            dial.target_id,
            dial.endpoint_label(),
            dial,
        )
        return streams

    return factory


def attach_vnc_upstream_factory(hub: Any, registry: InMemoryGraphicalTargetRegistry, *, block_private: bool) -> None:
    """Set ``hub.vnc_upstream_factory`` from *registry* (idempotent overwrite)."""
    hub.vnc_upstream_factory = make_vnc_upstream_factory(registry, block_private=block_private)
