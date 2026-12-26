#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The console of a litevirt host: when it is dialled, how, and what is said when it is not.

The gRPC side is ``provide.uterm.litevirt`` of ``provide-uterm-platform``, which has
the tests against a host. Here something else stands in for it.
"""

from __future__ import annotations

import socket
import struct
import sys
import time
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, MagicMock, call

import pytest
from fastapi import APIRouter

import provide.uterm
from provide.uterm.server import vnc_upstream
from provide.uterm.server.bridge.hub.registry import WorkerRegistry
from provide.uterm.server.bridge.routes import rest_gui
from provide.uterm.server.graphical_targets import GraphicalTargetDefinition, InMemoryGraphicalTargetRegistry
from provide.uterm.server.vnc_upstream import (
    ConsoleUnsupportedError,
    LitevirtDialConfig,
    dial_config_from_target,
    make_vnc_upstream_factory,
    open_console,
)

if TYPE_CHECKING:
    from collections.abc import Iterator

MISSING = "litevirt consoles need the extra provide-uterm-platform[litevirt] on the server"
READY = b"RFB 003.008\n" + bytes([1, 1]) + struct.pack(">I", 0) + struct.pack(">HH", 8, 4) + bytes(20)
PLAIN = {"vm_name": "vm1", "insecure_no_tls": True}


def _target(endpoint: str = "127.0.0.1:9443", **config: Any) -> GraphicalTargetDefinition:
    return GraphicalTargetDefinition(
        target_id="t", tenant_id="acme", protocol="litevirt", endpoint=endpoint, config=config
    )


@pytest.fixture
def grpc_side(monkeypatch: pytest.MonkeyPatch) -> MagicMock:
    """Stands in for ``provide.uterm.litevirt``."""
    module = MagicMock()
    monkeypatch.setitem(sys.modules, "provide.uterm.litevirt", module)
    monkeypatch.setattr(provide.uterm, "litevirt", module, raising=False)
    return module


@pytest.fixture
def console(grpc_side: MagicMock) -> Iterator[socket.socket]:
    """The console's end of the connection that is opened."""
    ours, theirs = socket.socketpair()
    grpc_side.open_console.return_value = (ours.makefile("rb", buffering=0), ours.makefile("wb", buffering=0))
    ours.close()
    with theirs:
        yield theirs


@pytest.fixture
def without_grpc(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delattr(provide.uterm, "litevirt", raising=False)
    monkeypatch.setitem(sys.modules, "provide.uterm.litevirt", None)


def test_a_target_says_which_machine_and_where() -> None:
    dial = dial_config_from_target(_target("dns:///virt.example:9443", vm_name="web01"))
    assert dial == LitevirtDialConfig("virt.example", 9443, vm_name="web01", plain=False, target_id="t")
    assert dial.endpoint_label() == "litevirt://virt.example:9443"


@pytest.mark.parametrize("config", [{}, {"vm_name": 7}])
def test_a_machine_without_a_name_has_none(config: dict[str, Any]) -> None:
    dial = dial_config_from_target(_target(**config))
    assert isinstance(dial, LitevirtDialConfig)
    assert dial.vm_name == ""


@pytest.mark.parametrize("word", [True, "true", 1, "yes", False, None])
def test_only_one_word_is_without_tls(word: object) -> None:
    dial = dial_config_from_target(_target(insecure_no_tls=word))
    assert isinstance(dial, LitevirtDialConfig)
    assert dial.plain is (word is True)


@pytest.mark.parametrize(
    ("resolved", "is_allowed"),
    [
        (("127.0.0.1",), True),
        (("::1", "127.8.9.1"), True),
        (("::ffff:127.0.0.1",), True),
        (("127.0.0.1", "192.0.2.1"), False),
        (("2001:db8::1",), False),
        (("::ffff:192.0.2.1",), False),
        (("10.0.0.1",), False),
    ],
)
async def test_without_tls_it_is_only_for_this_machine(
    monkeypatch: pytest.MonkeyPatch, resolved: tuple[str, ...], is_allowed: bool
) -> None:
    check = AsyncMock(return_value=resolved)
    monkeypatch.setattr(vnc_upstream, "assert_connector_target_allowed", check)
    plain = LitevirtDialConfig("virt.example", 9443, plain=True)
    if is_allowed:
        assert await vnc_upstream.checked_addresses(plain, block_private=True) == resolved
    else:
        with pytest.raises(vnc_upstream.EgressBlockedError, match="^insecure_no_tls is only for a host that is this"):
            await vnc_upstream.checked_addresses(plain, block_private=True)
    assert check.await_args == call("virt.example", block_private=True)
    over_tls = LitevirtDialConfig("virt.example", 9443)
    assert await vnc_upstream.checked_addresses(over_tls, block_private=False) == resolved


def test_the_console_is_asked_for_at_the_checked_addresses(grpc_side: MagicMock) -> None:
    dial = LitevirtDialConfig("virt.example", 9443, vm_name="vm1", plain=True)
    assert open_console(dial, ("192.0.2.1",), 12.5) is grpc_side.open_console.return_value
    assert grpc_side.open_console.call_args_list == [
        call("virt.example", 9443, ("192.0.2.1",), "vm1", plain=True, deadline=12.5)
    ]


@pytest.mark.usefixtures("without_grpc")
def test_without_the_extra_it_says_what_to_install() -> None:
    with pytest.raises(ConsoleUnsupportedError) as refused:
        open_console(LitevirtDialConfig("virt.example", 9443), ("192.0.2.1",), 12.5)
    assert str(refused.value) == MISSING


async def _attach(target: GraphicalTargetDefinition) -> tuple[Any, Any]:
    hub = SimpleNamespace(registry=WorkerRegistry())
    router = APIRouter()
    rest_gui.register_gui_routes(hub, router)  # type: ignore[arg-type]
    (attach,) = [r.endpoint for r in router.routes if r.path.endswith("/gui/attach")]  # type: ignore[attr-defined]
    targets = InMemoryGraphicalTargetRegistry()
    targets.add_static(target)
    state = SimpleNamespace(
        uterm_authz=SimpleNamespace(has_capability=AsyncMock(return_value=True)), uterm_graphical_targets=targets
    )
    request = SimpleNamespace(
        app=SimpleNamespace(state=state),
        state=SimpleNamespace(uterm_principal=SimpleNamespace(subject_id="alice", tenant_id="acme")),
        headers={"content-type": "application/json"},
        body=AsyncMock(return_value=b'{"target_id": "t"}'),
        json=AsyncMock(return_value={"target_id": "t"}),
    )
    answer = await attach(request, "w1")
    state_of = hub.registry.get("w1")
    return answer, state_of.graphical_session if state_of else None


def _refusal(answer: Any) -> tuple[int, bytes]:
    return answer.status_code, answer.body


async def test_attaching_shows_the_screen_of_the_machine(console: socket.socket, grpc_side: MagicMock) -> None:
    console.sendall(READY)
    answer, session = await _attach(_target(**PLAIN))
    assert answer == {"ok": True, "target_id": "t"}
    assert (session.width, session.height) == (8, 4)
    session.close()
    ((_host, _port, addresses, vm_name), options) = grpc_side.open_console.call_args
    assert (addresses, vm_name, options["plain"]) == (("127.0.0.1",), "vm1", True)
    assert 0 < options["deadline"] - time.monotonic() <= 15


async def test_a_host_that_is_not_reached_is_told_from_a_console_that_does_not_go_on(
    console: socket.socket, grpc_side: MagicMock
) -> None:
    console.sendall(b"HTTP/1.1 200 OK")
    answer, session = await _attach(_target(**PLAIN))
    assert _refusal(answer) == (
        502,
        b'{"error":"gui handshake failed: the console did not complete the handshake"}',
    )
    grpc_side.open_console.side_effect = ConnectionError("litevirt ended the call with status NOT_FOUND: no such vm")
    answer, _ = await _attach(_target(**PLAIN))
    assert _refusal(answer) == (500, b'{"error":"litevirt connect failed: the console did not accept a session"}')
    assert session is None


async def test_a_host_elsewhere_is_not_called_without_tls(grpc_side: MagicMock) -> None:
    answer, _ = await _attach(_target("192.0.2.1:9443", **PLAIN))
    assert _refusal(answer) == (
        403,
        b'{"error":"invalid endpoint: the target\'s host is not an allowed destination"}',
    )
    grpc_side.open_console.assert_not_called()


@pytest.mark.usefixtures("without_grpc")
async def test_attaching_without_the_extra_says_what_to_install(monkeypatch: pytest.MonkeyPatch) -> None:
    logger = MagicMock()
    monkeypatch.setattr(rest_gui, "logger", logger)
    answer, _ = await _attach(_target(**PLAIN))
    assert _refusal(answer) == (501, f'{{"error":"graphical protocol not supported: {MISSING}"}}'.encode())
    ((text, *details), _) = logger.warning.call_args
    assert text % tuple(details) == f"gui_attach_unsupported target=t error={MISSING}"


async def test_a_person_gets_the_console_too(grpc_side: MagicMock) -> None:
    targets = InMemoryGraphicalTargetRegistry()
    targets.add_static(_target(**PLAIN))
    streams = await make_vnc_upstream_factory(targets)("w1", "t", "acme")
    assert streams is grpc_side.open_console.return_value


@pytest.mark.usefixtures("without_grpc")
async def test_a_person_gets_none_without_the_extra(monkeypatch: pytest.MonkeyPatch) -> None:
    logger = MagicMock()
    monkeypatch.setattr(vnc_upstream, "logger", logger)
    targets = InMemoryGraphicalTargetRegistry()
    targets.add_static(_target(**PLAIN))
    assert await make_vnc_upstream_factory(targets)("w1", "t", "acme") is None
    ((text, *details), _) = logger.warning.call_args
    assert text % tuple(details) == f"vnc_upstream_unsupported target_id=t error={MISSING}"
