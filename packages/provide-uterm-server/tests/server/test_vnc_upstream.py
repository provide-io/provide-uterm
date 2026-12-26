#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Unit tests for RFB dial config + upstream factory (no live VNC required)."""

from __future__ import annotations

import socket
import ssl
import time
from io import BytesIO
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock

import pytest

from provide.uterm.server import default_server_config
from provide.uterm.server.config_schema import GraphicalTargetConfig
from provide.uterm.server.graphical_routes import _config_to_definition, seed_graphical_targets
from provide.uterm.server.graphical_targets import (
    GraphicalTargetDefinition,
    InMemoryGraphicalTargetRegistry,
)
from provide.uterm.server.vnc_upstream import (
    DEFAULT_CONNECT_TIMEOUT_S,
    RfbDialConfig,
    attach_vnc_upstream_factory,
    dial_config_from_target,
    make_vnc_upstream_factory,
    open_rfb_upstream,
    resolve_rfb_target,
)

# A deadline that is far enough.
IN_TIME = time.monotonic() + 3600


def test_dial_config_plain_from_definition() -> None:
    target = GraphicalTargetDefinition(
        target_id="lab-plain",
        protocol="rfb",
        endpoint="127.0.0.1:5900",
    )
    dial = dial_config_from_target(target)
    assert dial is not None
    assert dial.host == "127.0.0.1"
    assert dial.port == 5900
    assert dial.tls is False
    assert dial.tls_insecure is False
    assert dial.connect_timeout_s == DEFAULT_CONNECT_TIMEOUT_S
    assert dial.endpoint_label() == "rfb://127.0.0.1:5900"


def test_dial_config_tls_from_config_map() -> None:
    target = GraphicalTargetDefinition(
        target_id="lab-tls",
        protocol="rfb",
        endpoint="127.0.0.1:5901",
        config={"tls": True, "tls_insecure": True, "connect_timeout_s": 3},
    )
    dial = dial_config_from_target(target)
    assert dial is not None
    assert dial.tls is True
    assert dial.tls_insecure is True
    assert dial.connect_timeout_s == 3.0
    assert dial.endpoint_label() == "rfbs://127.0.0.1:5901"


def test_dial_config_ssl_aliases() -> None:
    target = GraphicalTargetDefinition(
        target_id="lab-ssl",
        protocol="rfb",
        endpoint="vnc.lab:5901",
        config={"ssl": "yes", "ssl_insecure": "1"},
    )
    dial = dial_config_from_target(target)
    assert dial is not None
    assert dial.tls is True
    assert dial.tls_insecure is True


def test_dial_config_rfbs_scheme_before_normalize() -> None:
    target = GraphicalTargetDefinition(
        target_id="lab-rfbs",
        protocol="rfb",
        endpoint="rfbs://10.0.0.2:5901",
    )
    dial = dial_config_from_target(target)
    assert dial is not None
    assert dial.tls is True
    assert dial.host == "10.0.0.2"
    assert dial.port == 5901


def test_dial_config_rejects_non_rfb() -> None:
    target = GraphicalTargetDefinition(target_id="mem", protocol="memory")
    assert dial_config_from_target(target) is None


def test_seed_rfbs_sets_tls_config() -> None:
    cfg = GraphicalTargetConfig(
        target_id="lab-rfbs",
        tenant_id="lab",
        protocol="rfb",
        target_address="rfbs://127.0.0.1:5901",
        name="Lab TLS",
    )
    d = _config_to_definition(cfg)
    assert d.endpoint == "127.0.0.1:5901"
    assert d.config.get("tls") is True
    dial = dial_config_from_target(d)
    assert dial is not None
    assert dial.tls is True


def test_seed_explicit_tls_config_wins_over_scheme_default() -> None:
    # setdefault: if operator already set tls=false under config, keep it
    cfg = GraphicalTargetConfig(
        target_id="lab-x",
        protocol="rfb",
        target_address="rfbs://127.0.0.1:5901",
        config={"tls": False},
    )
    d = _config_to_definition(cfg)
    assert d.config.get("tls") is False


def test_open_rfb_upstream_plain_uses_create_connection() -> None:
    mock_sock = MagicMock(spec=socket.socket)
    mock_r = BytesIO(b"RFB 003.008\n")
    mock_w = BytesIO()
    mock_sock.makefile.side_effect = [mock_r, mock_w]

    def _connect(addr: tuple[str, int], timeout: float) -> socket.socket:
        assert addr == ("127.0.0.1", 5900)
        assert timeout == 5.0
        return mock_sock

    dial = RfbDialConfig(host="127.0.0.1", port=5900, target_id="t")
    r, w = open_rfb_upstream(dial, IN_TIME, create_connection=_connect)
    assert r is mock_r
    assert w is mock_w
    assert mock_sock.makefile.call_count == 2
    mock_sock.settimeout.assert_called_with(None)


def test_open_rfb_upstream_tls_wraps_socket(monkeypatch: pytest.MonkeyPatch) -> None:
    raw = MagicMock(spec=socket.socket)
    tls_sock = MagicMock(spec=ssl.SSLSocket)
    mock_r = BytesIO(b"RFB 003.008\n")
    mock_w = BytesIO()
    tls_sock.makefile.side_effect = [mock_r, mock_w]

    ctx = MagicMock()
    ctx.wrap_socket.return_value = tls_sock

    def _fake_ssl_context(*, tls_insecure: bool) -> Any:
        assert tls_insecure is True
        return ctx

    monkeypatch.setattr("provide.uterm.server.vnc_upstream._ssl_context", _fake_ssl_context)

    def _connect(_addr: tuple[str, int], _timeout: float) -> socket.socket:
        return raw

    dial = RfbDialConfig(host="127.0.0.1", port=5901, tls=True, tls_insecure=True, target_id="tls")
    r, w = open_rfb_upstream(dial, IN_TIME, create_connection=_connect)
    ctx.wrap_socket.assert_called_once()
    assert r is mock_r
    assert w is mock_w


def test_open_rfb_upstream_tls_verify_on_by_default(monkeypatch: pytest.MonkeyPatch) -> None:
    seen: dict[str, bool] = {}

    def _fake_ssl_context(*, tls_insecure: bool) -> Any:
        seen["insecure"] = tls_insecure
        ctx = MagicMock()
        sock = MagicMock()
        sock.makefile.side_effect = [BytesIO(), BytesIO()]
        ctx.wrap_socket.return_value = sock
        return ctx

    monkeypatch.setattr("provide.uterm.server.vnc_upstream._ssl_context", _fake_ssl_context)
    dial = RfbDialConfig(host="vnc.example", port=5901, tls=True, tls_insecure=False)
    open_rfb_upstream(dial, IN_TIME, create_connection=lambda *_a, **_k: MagicMock())
    assert seen["insecure"] is False


async def test_factory_missing_target_returns_none() -> None:
    reg = InMemoryGraphicalTargetRegistry()
    factory = make_vnc_upstream_factory(reg)
    assert await factory("w1", None, "lab") is None
    assert await factory("w1", "nope", "lab") is None


async def test_factory_non_rfb_returns_none() -> None:
    reg = InMemoryGraphicalTargetRegistry()
    reg.add_static(GraphicalTargetDefinition(target_id="mem", protocol="memory", tenant_id="lab"))
    factory = make_vnc_upstream_factory(reg)
    assert await factory("w1", "mem", "lab") is None


async def test_factory_dial_failure_returns_none() -> None:
    reg = InMemoryGraphicalTargetRegistry()
    reg.add_static(GraphicalTargetDefinition(target_id="lab", protocol="rfb", endpoint="127.0.0.1:1", tenant_id="lab"))

    def _boom(*_a: object, **_k: object) -> socket.socket:
        raise ConnectionRefusedError("refused")

    factory = make_vnc_upstream_factory(reg, create_connection=_boom)
    assert await factory("w1", "lab", "lab") is None


async def test_factory_success_returns_streams() -> None:
    reg = InMemoryGraphicalTargetRegistry()
    reg.add_static(
        GraphicalTargetDefinition(target_id="lab", protocol="rfb", endpoint="127.0.0.1:5900", tenant_id="lab")
    )
    mock_sock = MagicMock(spec=socket.socket)
    mock_sock.makefile.side_effect = [BytesIO(b"x"), BytesIO()]

    factory = make_vnc_upstream_factory(reg, create_connection=lambda *_a, **_k: mock_sock)
    streams = await factory("w1", "lab", "lab")
    assert streams is not None
    assert len(streams) == 2


def test_attach_sets_hub_attribute() -> None:
    hub = SimpleNamespace()
    reg = InMemoryGraphicalTargetRegistry()
    attach_vnc_upstream_factory(hub, reg, block_private=False)
    assert callable(hub.vnc_upstream_factory)


def test_resolve_rfb_target_from_seed() -> None:
    cfg = default_server_config()
    cfg.graphical_targets = [
        GraphicalTargetConfig(
            target_id="lab-vnc",
            tenant_id="lab",
            protocol="rfb",
            target_address="127.0.0.1:5900",
            enabled=True,
            config={"tls": False},
        )
    ]
    reg = seed_graphical_targets(cfg)
    got = resolve_rfb_target(reg, "lab", "lab-vnc")
    assert got is not None
    assert got.endpoint == "127.0.0.1:5900"


def test_ssl_context_insecure_disables_verify() -> None:
    from provide.uterm.server.vnc_upstream import _ssl_context

    ctx = _ssl_context(tls_insecure=True)
    assert ctx.verify_mode == ssl.CERT_NONE
    assert ctx.check_hostname is False


def test_ssl_context_secure_requires_verify() -> None:
    from provide.uterm.server.vnc_upstream import _ssl_context

    ctx = _ssl_context(tls_insecure=False)
    assert ctx.verify_mode == ssl.CERT_REQUIRED
    assert ctx.check_hostname is True


import provide.uterm.server.vnc_upstream as _vnc_upstream_mod


def test_dial_config_bool_int_and_false_string() -> None:
    # int truthy → _as_bool int/float path; "off" → false-string path.
    dial = dial_config_from_target(
        GraphicalTargetDefinition(
            target_id="t", protocol="rfb", endpoint="h:5900", config={"tls": 1, "tls_insecure": "off"}
        )
    )
    assert dial is not None
    assert dial.tls is True
    assert dial.tls_insecure is False


def test_dial_config_timeout_invalid_and_nonpositive() -> None:
    bad = dial_config_from_target(
        GraphicalTargetDefinition(target_id="t", protocol="rfb", endpoint="h:5900", config={"connect_timeout_s": "abc"})
    )
    assert bad is not None
    assert bad.connect_timeout_s == DEFAULT_CONNECT_TIMEOUT_S
    neg = dial_config_from_target(
        GraphicalTargetDefinition(target_id="t", protocol="rfb", endpoint="h:5900", config={"connect_timeout_s": -3})
    )
    assert neg is not None
    assert neg.connect_timeout_s == DEFAULT_CONNECT_TIMEOUT_S


class _BadMakefileSock:
    fileno = MagicMock(side_effect=OSError("no descriptor"))
    do_handshake = MagicMock()

    def __init__(self) -> None:
        self.closed = False

    def settimeout(self, _v: object) -> None:
        pass

    def makefile(self, *_a: object, **_k: object) -> Any:
        raise OSError("makefile boom")

    def close(self) -> None:
        self.closed = True


def _plain_dial() -> RfbDialConfig:
    d = dial_config_from_target(GraphicalTargetDefinition(target_id="t", protocol="rfb", endpoint="h:5900"))
    assert d is not None
    return d


def test_open_rfb_upstream_closes_raw_on_failure() -> None:
    sock = _BadMakefileSock()
    with pytest.raises(OSError, match="makefile boom"):
        open_rfb_upstream(_plain_dial(), IN_TIME, create_connection=lambda *_a: sock)  # type: ignore[arg-type]
    assert sock.closed  # plain path: raw is not None → raw.close()


def test_open_rfb_upstream_closes_wrapped_socket_on_tls_failure(monkeypatch: Any) -> None:
    bad = _BadMakefileSock()
    fake_ctx = SimpleNamespace(wrap_socket=lambda _raw, **_kwargs: bad)
    monkeypatch.setattr(_vnc_upstream_mod, "_ssl_context", lambda *, tls_insecure: fake_ctx)
    dial = dial_config_from_target(
        GraphicalTargetDefinition(target_id="t", protocol="rfb", endpoint="h:5901", config={"tls": True})
    )
    assert dial is not None
    with pytest.raises(OSError, match="makefile boom"):
        open_rfb_upstream(dial, IN_TIME, create_connection=lambda *_a: object())  # type: ignore[arg-type]
    assert bad.closed  # tls path: raw set None → sock.close()


def test_resolve_rfb_target_swallows_lookup_error() -> None:
    reg = MagicMock()
    reg.get.side_effect = RuntimeError("lookup boom")
    assert resolve_rfb_target(reg, "lab", "tid") is None


async def test_factory_returns_none_on_tls_error(monkeypatch: Any) -> None:
    reg = InMemoryGraphicalTargetRegistry()
    reg.add_static(
        GraphicalTargetDefinition(
            target_id="t", protocol="rfb", endpoint="127.0.0.1:5901", tenant_id="lab", config={"tls": True}
        )
    )

    def _boom(_dial: object, _deadline: float, *, create_connection: object = None) -> Any:
        raise ssl.SSLError("tls handshake boom")

    monkeypatch.setattr(_vnc_upstream_mod, "open_rfb_upstream", _boom)
    factory = make_vnc_upstream_factory(reg)
    assert await factory("worker", "t", "lab") is None


def test_dial_config_unrecognized_bool_string_uses_default() -> None:
    # A string in neither the true nor false set falls through to the default.
    dial = dial_config_from_target(
        GraphicalTargetDefinition(target_id="t", protocol="rfb", endpoint="h:5900", config={"tls": "maybe"})
    )
    assert dial is not None
    assert dial.tls is False


async def test_factory_returns_none_on_plain_dial_error(monkeypatch: Any) -> None:
    reg = InMemoryGraphicalTargetRegistry()
    reg.add_static(GraphicalTargetDefinition(target_id="t", protocol="rfb", endpoint="127.0.0.1:5900", tenant_id="lab"))

    def _boom(_dial: object, _deadline: float, *, create_connection: object = None) -> Any:
        raise OSError("connection refused")

    monkeypatch.setattr(_vnc_upstream_mod, "open_rfb_upstream", _boom)
    factory = make_vnc_upstream_factory(reg)
    assert await factory("worker", "t", "lab") is None


def test_dial_config_non_scalar_bool_value_uses_default() -> None:
    # A non-None/bool/number/str value (e.g. a list) falls through to the default.
    dial = dial_config_from_target(
        GraphicalTargetDefinition(target_id="t", protocol="rfb", endpoint="h:5900", config={"tls": ["weird"]})
    )
    assert dial is not None
    assert dial.tls is False


def _two_tenants(endpoint: str = "127.0.0.1:5900") -> InMemoryGraphicalTargetRegistry:
    reg = InMemoryGraphicalTargetRegistry()
    reg.add_static(GraphicalTargetDefinition(target_id="acme-vnc", tenant_id="acme", endpoint=endpoint))
    return reg


@pytest.mark.parametrize("tenant", ["globex", "", None])
async def test_factory_never_dials_another_tenants_target(tenant: str | None) -> None:
    dialled: list[object] = []
    factory = make_vnc_upstream_factory(_two_tenants(), create_connection=lambda *a: dialled.append(a))  # type: ignore[arg-type]
    assert await factory("w1", "acme-vnc", tenant) is None
    assert dialled == []


@pytest.mark.parametrize(
    ("endpoint", "block_private"),
    [("169.254.169.254:80", False), ("127.0.0.1:5900", True)],
    ids=["metadata, always", "internal, when blocked"],
)
async def test_factory_applies_the_egress_guard_before_the_dial(endpoint: str, block_private: bool) -> None:
    dialled: list[object] = []
    factory = make_vnc_upstream_factory(
        _two_tenants(endpoint),
        block_private=block_private,
        create_connection=lambda *a: dialled.append(a),  # type: ignore[arg-type]
    )
    assert await factory("w1", "acme-vnc", "acme") is None
    assert dialled == []


async def test_factory_dials_the_addresses_it_checked(monkeypatch: pytest.MonkeyPatch) -> None:
    """The name is resolved once, so a second answer cannot redirect the dial."""

    async def _resolve(_host: str) -> tuple[str, ...]:
        return ("192.0.2.1", "192.0.2.2")

    monkeypatch.setattr("provide.uterm.server.egress._resolve_host", _resolve)
    dialled: list[object] = []
    sock = MagicMock(spec=socket.socket)
    sock.makefile.side_effect = [BytesIO(b"x"), BytesIO()]

    def _connect(address: object, _timeout: float) -> socket.socket:
        dialled.append(address)
        if len(dialled) == 1:
            raise ConnectionRefusedError("refused")
        return sock

    factory = make_vnc_upstream_factory(_two_tenants("console.acme.example:5900"), create_connection=_connect)
    assert await factory("w1", "acme-vnc", "acme") is not None
    assert dialled == [("192.0.2.1", 5900), ("192.0.2.2", 5900)]
