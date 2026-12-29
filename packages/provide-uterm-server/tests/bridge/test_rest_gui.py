#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Unit tests for the ``/gui/`` REST route handlers (rest_gui).

Each endpoint is invoked directly with a mocked hub + a minimal fake request,
mirroring ``test_rest_lease_ownership``. Session-level authz is applied by the
``hub_authz`` dependency (tested separately); these tests cover the handler
mechanics + branches: attach (capability / target_id / tenant scope / unknown
target / rfb-unreachable / memory success), screenshot (no-session / no-graphical /
PNG), and click/type/key/drag (no-session / no-graphical / injection).
"""

from __future__ import annotations

import base64
import json
import socket
import struct
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest
from fastapi import APIRouter, HTTPException
from fastapi.responses import JSONResponse

from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server.bridge.hub.registry import WorkerRegistry
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.models import WorkerTermState
from provide.uterm.server.bridge.routes import rest_gui
from provide.uterm.server.bridge.routes.rest_gui import register_gui_routes
from provide.uterm.server.graphical_targets import (
    GraphicalTargetDefinition,
    InMemoryGraphicalTargetRegistry,
)
from provide.uterm.server.gui_session import MemoryGraphicalSession
from provide.uterm.server.rfb_session import RfbGraphicalSession

WID = "gui-worker"
HID = "00000000-0000-0000-0000-000000000000"
_ATTACH_CASES = Path(__file__).resolve().parents[4] / "spec/gui_attach.json"
_INVALID_ENDPOINT = json.loads(_ATTACH_CASES.read_text())["invalid_endpoint"]


# ---------------------------------------------------------------------------
# Fakes
# ---------------------------------------------------------------------------


class _FakeRequest:
    """Minimal stand-in for a Starlette Request the handlers touch."""

    def __init__(
        self,
        *,
        principal: Any = None,
        authz: Any = None,
        targets: Any = None,
        body: Any = None,
        bad_json: bool = False,
    ) -> None:
        self.scope: dict[str, Any] = {}
        self.state = SimpleNamespace(uterm_principal=principal)
        self.app = SimpleNamespace(state=SimpleNamespace(uterm_authz=authz, uterm_graphical_targets=targets))
        self.headers = {"content-type": "application/json"}
        self._body = b"{" if bad_json else json.dumps({} if body is None else body).encode()

    async def body(self) -> bytes:
        return self._body


def _hub(*, rest_session: Any = "MISSING", worker_state: WorkerTermState | None = None) -> Any:
    registry = WorkerRegistry()
    if worker_state is not None:
        registry.put(WID, worker_state)
    hub = SimpleNamespace()
    # Real HijackSessions carry acquired_by (None for legacy/unauthenticated
    # leases); _require_graphical_session reads it for principal-bound inject.
    session = (
        SimpleNamespace(lease_expires_at=time.monotonic() + 60, acquired_by=None)
        if rest_session == "MISSING"
        else rest_session
    )
    hub.get_rest_session = AsyncMock(return_value=session)
    hub.registry = registry
    return hub


def _endpoint(hub: Any, path: str) -> Any:
    router = APIRouter()
    register_gui_routes(hub, router)
    for route in router.routes:
        if getattr(route, "path", "") == path:
            return route.endpoint  # type: ignore[attr-defined]
    raise AssertionError(f"route not found: {path}")


def _seeded_targets() -> InMemoryGraphicalTargetRegistry:
    reg = InMemoryGraphicalTargetRegistry()
    reg.add_static(
        GraphicalTargetDefinition(target_id="gt-mem", tenant_id="acme", protocol="memory", width=10, height=8)
    )
    reg.add_static(
        GraphicalTargetDefinition(target_id="gt-rfb", tenant_id="acme", protocol="rfb", endpoint="127.0.0.1:1")
    )
    return reg


def _principal(tenant_id: str | None = "acme") -> SimpleNamespace:
    return SimpleNamespace(tenant_id=tenant_id, subject_id="u1")


def _authz(*, allow: bool = True) -> SimpleNamespace:
    return SimpleNamespace(has_capability=AsyncMock(return_value=allow))


def _status(resp: Any) -> int:
    assert isinstance(resp, JSONResponse)
    return resp.status_code


def _body(resp: JSONResponse) -> Any:
    return json.loads(resp.body)


ATTACH = "/worker/{worker_id}/gui/attach"
SHOT = "/worker/{worker_id}/hijack/{hijack_id}/gui/screenshot"
CLICK = "/worker/{worker_id}/hijack/{hijack_id}/gui/click"
TYPE = "/worker/{worker_id}/hijack/{hijack_id}/gui/type"
KEY = "/worker/{worker_id}/hijack/{hijack_id}/gui/key"
DRAG = "/worker/{worker_id}/hijack/{hijack_id}/gui/drag"


# ---------------------------------------------------------------------------
# attach
# ---------------------------------------------------------------------------


class TestAttach:
    async def test_capability_denied(self) -> None:
        hub = _hub()
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(principal=_principal(), authz=_authz(allow=False), targets=_seeded_targets())
        resp = await ep(req, WID)
        assert _status(resp) == 403
        assert _body(resp)["error"] == "insufficient privileges"

    async def test_missing_target_id(self) -> None:
        hub = _hub()
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={})
        resp = await ep(req, WID)
        assert _status(resp) == 422
        assert "target_id is required" in _body(resp)["error"]

    async def test_tenant_scope_denied(self) -> None:
        hub = _hub()
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(
            principal=_principal(tenant_id=""),
            authz=_authz(),
            targets=_seeded_targets(),
            body={"target_id": "gt-mem"},
        )
        resp = await ep(req, WID)
        assert _status(resp) == 403
        assert _body(resp)["error"] == "graphical target access denied"

    async def test_unknown_target(self) -> None:
        hub = _hub()
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "nope"}
        )
        resp = await ep(req, WID)
        assert _status(resp) == 404
        assert _body(resp)["error"] == "target not found"

    @pytest.mark.parametrize("protocol", _INVALID_ENDPOINT["protocols"])
    @pytest.mark.parametrize("endpoint", _INVALID_ENDPOINT["endpoints"])
    async def test_invalid_stored_endpoint(self, protocol: str, endpoint: str, monkeypatch: pytest.MonkeyPatch) -> None:
        target = GraphicalTargetDefinition(target_id="gt", tenant_id="acme", protocol=protocol, endpoint=endpoint)
        registry = MagicMock(spec=InMemoryGraphicalTargetRegistry)
        registry.get.return_value = target
        resolve = AsyncMock()
        monkeypatch.setattr(rest_gui, "checked_addresses", resolve)
        req = _FakeRequest(principal=_principal(), authz=_authz(), targets=registry, body={"target_id": "gt"})
        resp = await _endpoint(_hub(), ATTACH)(req, WID)
        resolve.assert_not_called()
        assert _status(resp) == _INVALID_ENDPOINT["status"]
        assert _body(resp) == {"error": _INVALID_ENDPOINT["error"]}

    async def test_rfb_console_that_is_not_listening_is_a_bad_gateway(self) -> None:
        """rfb attaches for real now; an unreachable console is 502, not 501.

        This asserted 501 "graphical protocol not supported: rfb" until the RFB
        client landed. 501 now means what it says — a protocol this server has
        no client for — and a registered target whose console is down is a
        gateway failure, matching the C# canonical's "rfb connect failed".
        """
        hub = _hub()
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "gt-rfb"}
        )
        resp = await ep(req, WID)
        assert _status(resp) == 502
        assert _body(resp) == {"error": rest_gui.ATTACH_RFB_FAILED}

    async def test_a_failed_dial_does_not_echo_the_socket_error(self, monkeypatch: pytest.MonkeyPatch) -> None:
        """The socket error names the console's address; the caller named a target id."""
        from provide.uterm.server import rfb_session

        def _refuse(_target: Any, _addresses: tuple[str, ...], _deadline: float) -> Any:
            raise ConnectionRefusedError(61, "Connect call failed ('10.9.8.7', 5900)")

        monkeypatch.setattr(rfb_session.RfbGraphicalSession, "connect", staticmethod(_refuse))
        ep = _endpoint(_hub(), ATTACH)
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "gt-rfb"}
        )
        resp = await ep(req, WID)
        assert _status(resp) == 502
        assert _body(resp) == {"error": "rfb connect failed: the console did not accept a session"}
        assert "10.9.8.7" not in json.dumps(_body(resp))

    @pytest.mark.parametrize(
        ("took", "error", "said"),
        [
            (14.9, "ATTACH_RFB_FAILED", "gui_attach_rfb_failed"),
            (15.0, "ATTACH_HANDSHAKE_FAILED", "gui_attach_timed_out"),
        ],
    )
    async def test_a_console_has_fifteen_seconds_from_the_lookup_of_its_host(
        self, monkeypatch: pytest.MonkeyPatch, took: float, error: str, said: str
    ) -> None:
        clock, logger = MagicMock(return_value=1000.0), MagicMock()
        monkeypatch.setattr(rest_gui.time, "monotonic", clock)
        monkeypatch.setattr(rest_gui, "logger", logger)

        def _fail(_target: Any, _addresses: tuple[str, ...], deadline: float) -> Any:
            assert deadline == 1015.0
            clock.return_value = 1000.0 + took
            raise TimeoutError("the console was not ready in time")

        monkeypatch.setattr(RfbGraphicalSession, "connect", staticmethod(_fail))
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "gt-rfb"}
        )
        resp = await _endpoint(_hub(), ATTACH)(req, WID)
        assert (_status(resp), _body(resp)) == (502, {"error": getattr(rest_gui, error)})
        ((text, *details), _) = logger.info.call_args
        assert (text % tuple(details)).startswith(said)

    async def test_a_console_that_is_not_ready_in_time_is_told_from_one_that_refuses(
        self, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        assert rest_gui.ATTACH_HANDSHAKE_FAILED == "gui handshake failed: the console did not complete the handshake"
        monkeypatch.setattr(TerminalDefaults, "CONSOLE_HANDSHAKE_S", 0.2)
        with socket.create_server(("127.0.0.1", 0)) as silent:
            targets = InMemoryGraphicalTargetRegistry()
            endpoint = f"127.0.0.1:{silent.getsockname()[1]}"
            targets.add_static(
                GraphicalTargetDefinition(target_id="lab", tenant_id="acme", protocol="rfb", endpoint=endpoint)
            )
            req = _FakeRequest(principal=_principal(), authz=_authz(), targets=targets, body={"target_id": "lab"})
            resp = await _endpoint(_hub(), ATTACH)(req, WID)
            assert (_status(resp), _body(resp)) == (502, {"error": rest_gui.ATTACH_HANDSHAKE_FAILED})
            caller, _ = silent.accept()
            with caller:
                caller.settimeout(5)
                assert caller.recv(16) == b""

    async def test_a_cloud_metadata_console_is_refused_before_the_dial(self) -> None:
        """The egress guard runs first, so a target cannot name 169.254.169.254.

        block_private_connector_targets is off by default — reaching an internal
        console is the point — but cloud-metadata is blocked either way, which
        is what stops a tenant turning a graphical target into a credential
        read. Matches EgressGuard in UtermServer.Gui.cs.
        """
        registry = _seeded_targets()
        registry.add_static(
            GraphicalTargetDefinition(
                target_id="gt-meta", tenant_id="acme", protocol="rfb", endpoint="169.254.169.254:5900"
            )
        )
        ep = _endpoint(_hub(), ATTACH)
        req = _FakeRequest(principal=_principal(), authz=_authz(), targets=registry, body={"target_id": "gt-meta"})
        resp = await ep(req, WID)
        assert _status(resp) == 403
        assert _body(resp) == {"error": "invalid endpoint: the target's host is not an allowed destination"}
        assert "169.254" not in json.dumps(_body(resp))

    async def test_an_egress_refusal_does_not_echo_the_guard_reason(self, monkeypatch: pytest.MonkeyPatch) -> None:
        """Whatever the guard raises — its own refusal or anything else — the
        caller gets the fixed text, not the host or the exception."""
        from provide.uterm.server import vnc_upstream

        async def _boom(host: str, *, block_private: bool) -> None:
            raise RuntimeError(f"resolver exploded for {host} at /etc/resolv.conf")

        monkeypatch.setattr(vnc_upstream, "assert_connector_target_allowed", _boom)
        ep = _endpoint(_hub(), ATTACH)
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "gt-rfb"}
        )
        resp = await ep(req, WID)
        assert _status(resp) == 403
        assert _body(resp) == {"error": rest_gui.ATTACH_EGRESS_REFUSED}
        assert "resolv" not in json.dumps(_body(resp))

    async def test_the_console_is_dialled_at_the_checked_address(self, monkeypatch: pytest.MonkeyPatch) -> None:
        """A second DNS answer, given after the check, is never asked for."""
        from provide.uterm.server import egress, vnc_upstream

        registry = _seeded_targets()
        registry.add_static(
            GraphicalTargetDefinition(
                target_id="gt-name", tenant_id="acme", protocol="rfb", endpoint="console.example:5900"
            )
        )
        monkeypatch.setattr(egress, "_resolve_host", AsyncMock(return_value=("10.9.8.7", "10.9.8.8")))
        dialled: list[tuple[str, int]] = []

        def _connect(address: tuple[str, int], _timeout: float) -> Any:
            dialled.append(address)
            raise ConnectionRefusedError("refused")

        monkeypatch.setattr(vnc_upstream.socket, "create_connection", _connect)
        ep = _endpoint(_hub(), ATTACH)
        req = _FakeRequest(principal=_principal(), authz=_authz(), targets=registry, body={"target_id": "gt-name"})
        assert _status(await ep(req, WID)) == 502
        assert dialled == [("10.9.8.7", 5900), ("10.9.8.8", 5900)]

    async def test_memory_success_creates_worker_state(self) -> None:
        hub = _hub()  # no worker state pre-registered
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "gt-mem"}
        )
        resp = await ep(req, WID)
        assert resp == {"ok": True, "target_id": "gt-mem"}
        st = hub.registry.get(WID)
        assert st is not None
        assert isinstance(st.graphical_session, MemoryGraphicalSession)
        assert st.graphical_session.screenshot().width == 10

    async def test_memory_success_reuses_existing_worker_state(self) -> None:
        existing = WorkerTermState(input_mode="open")
        hub = _hub(worker_state=existing)
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "gt-mem"}
        )
        resp = await ep(req, WID)
        assert resp == {"ok": True, "target_id": "gt-mem"}
        # The pre-existing state object is mutated in place (not replaced).
        assert hub.registry.get(WID) is existing
        assert existing.input_mode == "open"
        assert isinstance(existing.graphical_session, MemoryGraphicalSession)

    async def test_a_protocol_with_no_client_is_not_implemented(self) -> None:
        """The registry takes none, so it comes from a store that somebody else wrote."""
        registry = MagicMock()
        registry.get.return_value = GraphicalTargetDefinition(target_id="gt-lv", tenant_id="acme", protocol="spice")
        ep = _endpoint(_hub(), ATTACH)
        req = _FakeRequest(principal=_principal(), authz=_authz(), targets=registry, body={"target_id": "gt-lv"})
        resp = await ep(req, WID)
        assert _status(resp) == 501
        assert _body(resp)["error"] == "graphical protocol not supported: spice"

    async def test_attaching_again_closes_the_session_it_replaces(self) -> None:
        """A replaced session must be closed, or its socket + reader thread leak.

        MemoryGraphicalSession has nothing to release, but an RfbGraphicalSession
        holds a TCP socket and a daemon reader thread; re-attaching a worker
        without closing the old one leaks both for the life of the process.
        """
        closed: list[str] = []
        existing = WorkerTermState()
        existing.graphical_session = SimpleNamespace(close=lambda: closed.append("closed"))  # type: ignore[assignment]
        hub = _hub(worker_state=existing)
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "gt-mem"}
        )
        resp = await ep(req, WID)
        assert resp == {"ok": True, "target_id": "gt-mem"}
        assert closed == ["closed"]
        assert isinstance(existing.graphical_session, MemoryGraphicalSession)

    async def test_the_console_that_was_dialled_is_the_one_of_the_session(
        self, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        state = WorkerTermState()
        hub = _hub(worker_state=state)
        console = MagicMock()
        connect = MagicMock(return_value=console)
        monkeypatch.setattr(RfbGraphicalSession, "connect", connect)
        targets = InMemoryGraphicalTargetRegistry()
        lab = GraphicalTargetDefinition(
            target_id="lab", tenant_id="acme", protocol="rfb", endpoint="93.184.215.14:5900"
        )
        targets.add_static(lab)
        req = _FakeRequest(principal=_principal(), authz=_authz(), targets=targets, body={"target_id": "lab"})
        assert await _endpoint(hub, ATTACH)(req, WID) == {"ok": True, "target_id": "lab"}
        assert state.graphical_session is console
        console.close.assert_not_called()
        ((dial, addresses, _deadline), _) = connect.call_args
        assert dial.target_id == "lab"
        assert list(addresses) == ["93.184.215.14"]

    async def test_a_session_deleted_while_its_console_is_dialled_gets_none(
        self, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        """The next session under the id would have found somebody else's console."""
        hub = _hub(worker_state=WorkerTermState())
        console = MagicMock()

        def connect(*_dial: Any) -> Any:
            hub.registry.end_session(WID)
            return console

        monkeypatch.setattr(RfbGraphicalSession, "connect", connect)
        targets = InMemoryGraphicalTargetRegistry()
        targets.add_static(
            GraphicalTargetDefinition(target_id="lab", tenant_id="acme", protocol="rfb", endpoint="93.184.215.14:5900")
        )
        req = _FakeRequest(principal=_principal(), authz=_authz(), targets=targets, body={"target_id": "lab"})
        resp = await _endpoint(hub, ATTACH)(req, WID)
        assert (resp.status_code, _body(resp)) == (404, {"error": "session not found"})
        console.close.assert_called_once_with()
        assert hub.registry.get(WID).graphical_session is None

    async def test_a_replaced_session_that_cannot_close_still_attaches(self) -> None:
        """Closing the old session is best-effort: the new attach still wins.

        A dead console's close() raises (the socket is already gone). Failing
        the attach on that would leave the worker holding the session that just
        proved itself broken.
        """

        def _boom() -> None:
            raise OSError("socket already gone")

        existing = WorkerTermState()
        existing.graphical_session = SimpleNamespace(close=_boom)  # type: ignore[assignment]
        hub = _hub(worker_state=existing)
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(
            principal=_principal(), authz=_authz(), targets=_seeded_targets(), body={"target_id": "gt-mem"}
        )
        resp = await ep(req, WID)
        assert resp == {"ok": True, "target_id": "gt-mem"}
        assert isinstance(existing.graphical_session, MemoryGraphicalSession)

    async def test_an_unreadable_body_is_not_an_empty_one(self) -> None:
        hub = _hub()
        ep = _endpoint(hub, ATTACH)
        req = _FakeRequest(principal=_principal(), authz=_authz(), targets=_seeded_targets(), bad_json=True)
        with pytest.raises(HTTPException) as refused:
            await ep(req, WID)
        assert (refused.value.status_code, refused.value.detail) == (422, "request body must be a JSON object")


# ---------------------------------------------------------------------------
# screenshot
# ---------------------------------------------------------------------------


class TestScreenshot:
    async def test_no_hijack_session(self) -> None:
        hub = _hub(rest_session=None)
        ep = _endpoint(hub, SHOT)
        resp = await ep(_FakeRequest(), WID, HID)
        assert _status(resp) == 404
        assert _body(resp)["error"] == "Invalid or expired hijack session."

    async def test_no_graphical_session_unattached_worker(self) -> None:
        hub = _hub(worker_state=WorkerTermState())  # worker present, graphical_session None
        ep = _endpoint(hub, SHOT)
        resp = await ep(_FakeRequest(), WID, HID)
        assert _status(resp) == 404
        assert _body(resp)["error"] == "No graphical session attached."

    async def test_no_graphical_session_unknown_worker(self) -> None:
        # Active hijack lease but the worker has no registry state at all
        # (exercises the ``st is None`` branch of ``_graphical_session``).
        hub = _hub(worker_state=None)
        ep = _endpoint(hub, SHOT)
        resp = await ep(_FakeRequest(), WID, HID)
        assert _status(resp) == 404
        assert _body(resp)["error"] == "No graphical session attached."

    async def test_the_lease_is_its_owners(self) -> None:
        """Knowing the hijack id is not enough to read somebody else's console."""
        st = WorkerTermState(graphical_session=MemoryGraphicalSession(4, 3))
        lease = SimpleNamespace(lease_expires_at=time.monotonic() + 60, acquired_by="acme/alice")
        ep = _endpoint(_hub(rest_session=lease, worker_state=st), SHOT)
        for caller in (
            Principal("bob", tenant_id="acme"),
            Principal("alice", tenant_id="globex"),
            Principal("alice"),
            None,
        ):
            resp = await ep(_FakeRequest(principal=caller), WID, HID)
            assert _status(resp) == 403
            assert _body(resp) == {"error": "hijack lease not owned by caller"}
        assert (await ep(_FakeRequest(principal=Principal("alice", tenant_id="acme")), WID, HID))["ok"] is True

    async def test_success_returns_png(self) -> None:
        st = WorkerTermState(graphical_session=MemoryGraphicalSession(4, 3))
        hub = _hub(worker_state=st)
        ep = _endpoint(hub, SHOT)
        resp = await ep(_FakeRequest(), WID, HID)
        assert resp["ok"] is True
        assert resp["worker_id"] == WID
        assert resp["hijack_id"] == HID
        assert resp["lease_expires_at"] > time.time()
        png = base64.b64decode(resp["screenshot"])
        assert png[:8] == b"\x89PNG\r\n\x1a\n"
        w, h = struct.unpack(">II", png[16:24])
        assert (w, h) == (4, 3)


# ---------------------------------------------------------------------------
# click / type / key / drag
# ---------------------------------------------------------------------------


def _attached_hub() -> tuple[Any, MemoryGraphicalSession]:
    sess = MemoryGraphicalSession(20, 20)
    hub = _hub(worker_state=WorkerTermState(graphical_session=sess))
    return hub, sess


class TestInputGuards:
    @pytest.mark.parametrize("path", [CLICK, TYPE, KEY, DRAG])
    async def test_no_hijack_session(self, path: str) -> None:
        hub = _hub(rest_session=None)
        ep = _endpoint(hub, path)
        resp = await ep(_FakeRequest(), WID, HID)
        assert _status(resp) == 404
        assert _body(resp)["error"] == "Invalid or expired hijack session."

    @pytest.mark.parametrize("path", [CLICK, TYPE, KEY, DRAG])
    async def test_no_graphical_session(self, path: str) -> None:
        hub = _hub(worker_state=WorkerTermState())
        ep = _endpoint(hub, path)
        resp = await ep(_FakeRequest(), WID, HID)
        assert _status(resp) == 404
        assert _body(resp)["error"] == "No graphical session attached."

    @pytest.mark.parametrize("path", [CLICK, TYPE, KEY, DRAG])
    async def test_whoever_drives_it_keeps_the_lease(self, path: str, monkeypatch: pytest.MonkeyPatch) -> None:
        carried: list[Any] = []
        monkeypatch.setattr(rest_gui, "carry_over", lambda *args: carried.append(args))
        hub, _ = _attached_hub()
        asks = _FakeRequest()
        assert await _endpoint(hub, path)(asks, WID, HID) == {"ok": True}
        assert carried == [(asks, WID, HID)]

    @pytest.mark.parametrize("path", [SHOT, CLICK])
    async def test_looking_at_it_does_not_and_neither_does_what_is_refused(
        self, path: str, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        monkeypatch.setattr(rest_gui, "carry_over", MagicMock(side_effect=AssertionError))
        hub, _ = _attached_hub()
        await _endpoint(hub, path)(_FakeRequest(body={"button": "wheel"}), WID, HID)


class TestClick:
    async def test_left_click_sets_pixel(self) -> None:
        hub, sess = _attached_hub()
        ep = _endpoint(hub, CLICK)
        resp = await ep(_FakeRequest(body={"x": 3, "y": 2, "button": "left"}), WID, HID)
        assert resp == {"ok": True}
        idx = ((2 * 20) + 3) * 4
        assert sess.screenshot().pixels[idx] == 255

    async def test_unknown_button_rejected(self) -> None:
        # Unknown buttons are rejected (not silently coerced to left).
        hub, _sess = _attached_hub()
        ep = _endpoint(hub, CLICK)
        resp = await ep(_FakeRequest(body={"x": 1, "y": 1, "button": "wheel"}), WID, HID)
        assert _status(resp) == 422
        assert "invalid button" in _body(resp)["error"]

    async def test_middle_button_is_noop_on_framebuffer(self) -> None:
        # Middle (mask 2) has no bit-0 set → MemoryGraphicalSession ignores it.
        hub, sess = _attached_hub()
        ep = _endpoint(hub, CLICK)
        await ep(_FakeRequest(body={"x": 1, "y": 1, "button": "middle"}), WID, HID)
        assert sess.screenshot().pixels == bytearray(20 * 20 * 4)

    async def test_string_and_default_coords(self) -> None:
        hub, sess = _attached_hub()
        ep = _endpoint(hub, CLICK)
        # x as numeric string, y absent (default 0).
        resp = await ep(_FakeRequest(body={"x": "5"}), WID, HID)
        assert resp == {"ok": True}
        idx = ((0 * 20) + 5) * 4
        assert sess.screenshot().pixels[idx] == 255


class TestType:
    async def test_types_each_char(self) -> None:
        hub, sess = _attached_hub()
        ep = _endpoint(hub, TYPE)
        resp = await ep(_FakeRequest(body={"text": "hi"}), WID, HID)
        assert resp == {"ok": True}

    async def test_empty_text(self) -> None:
        hub, _ = _attached_hub()
        ep = _endpoint(hub, TYPE)
        resp = await ep(_FakeRequest(body={}), WID, HID)
        assert resp == {"ok": True}


class TestKey:
    async def test_known_key(self) -> None:
        hub, _ = _attached_hub()
        ep = _endpoint(hub, KEY)
        resp = await ep(_FakeRequest(body={"key_name": "Enter"}), WID, HID)
        assert resp == {"ok": True}

    async def test_unknown_key_defaults_zero(self) -> None:
        hub, _ = _attached_hub()
        ep = _endpoint(hub, KEY)
        resp = await ep(_FakeRequest(body={"key_name": "F13"}), WID, HID)
        assert resp == {"ok": True}


class TestDrag:
    async def test_drag_paints_endpoint(self) -> None:
        hub, sess = _attached_hub()
        ep = _endpoint(hub, DRAG)
        resp = await ep(_FakeRequest(body={"start_x": 0, "start_y": 0, "end_x": 4, "end_y": 5}), WID, HID)
        assert resp == {"ok": True}
        # start (0,0) and end (4,5) both painted during the button-down phase.
        assert sess.screenshot().pixels[0] == 255
        end_idx = ((5 * 20) + 4) * 4
        assert sess.screenshot().pixels[end_idx] == 255


# ---------------------------------------------------------------------------
# body-field helpers
# ---------------------------------------------------------------------------


class TestFieldHelpers:
    def test_int_field_variants(self) -> None:
        assert rest_gui._int_field({"a": 7}, "a") == 7
        assert rest_gui._int_field({"a": "9"}, "a") == 9
        assert rest_gui._int_field({"a": "x"}, "a", 3) == 3
        assert rest_gui._int_field({"a": True}, "a", 3) == 3
        assert rest_gui._int_field({"a": 1.5}, "a", 3) == 3
        assert rest_gui._int_field({}, "a", 3) == 3

    def test_str_field_variants(self) -> None:
        assert rest_gui._str_field({"a": "hi"}, "a") == "hi"
        assert rest_gui._str_field({"a": 5}, "a", "d") == "d"
        assert rest_gui._str_field({}, "a", "d") == "d"
