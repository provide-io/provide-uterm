#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Human VNC WebSocket route authz + upstream-unavailable path."""

from __future__ import annotations

import asyncio
import io
import socket
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest
from fastapi import APIRouter, FastAPI
from fastapi.testclient import TestClient
from starlette.websockets import WebSocketDisconnect

from provide.uterm.server.bridge.frames import make_hello_frame
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.registry import WorkerRegistry
from provide.uterm.server.bridge.routes import ws_gui_vnc
from provide.uterm.server.bridge.routes.ws_gui_vnc import (
    VncRelayAuth,
    _close_quietly,
    _run_ws_relay,
    check_vnc_relay_authz,
    principal_role_name,
    register_gui_vnc_ws_routes,
)

WID = "vnc-worker"
HID = "00000000-0000-0000-0000-0000000000ab"
PATH = f"/worker/{WID}/hijack/{HID}/gui/vnc"


def _vnc_threads() -> list[str]:
    """What still works for a console. The thread that ends a hanging test is named after this file."""
    names = (thread.name for thread in threading.enumerate())
    return [name for name in names if "vnc" in name and not name.startswith("pytest_timeout")]


class _FakeUpstreamR(io.RawIOBase):
    """Fake VNC upstream read stream: emits *data* once, then EOFs.

    ``block_on_eof=True`` (default) makes the post-data read block on an event
    until :meth:`close` — mimics a live VNC server holding the TCP session open.
    ``block_on_eof=False`` returns ``b""`` immediately — mimics an upstream
    hangup so tests can exercise the upstream-EOF relay-teardown path.
    """

    def __init__(self, data: bytes = b"RFB 003.008\n", *, block_on_eof: bool = True) -> None:
        self._data = data
        self._pos = 0
        self._ev = threading.Event()
        self._block_on_eof = block_on_eof

    def read(self, size: int = -1) -> bytes:  # type: ignore[override]
        if self._ev.is_set():
            return b""
        if self._pos >= len(self._data):
            if self._block_on_eof:
                self._ev.wait(timeout=2.0)
            return b""
        end = len(self._data) if size < 0 else min(len(self._data), self._pos + size)
        chunk = self._data[self._pos : end]
        self._pos = end
        return chunk

    def close(self) -> None:
        self._ev.set()
        super().close()

    def readable(self) -> bool:
        return True


class _FakeUpstreamW(io.RawIOBase):
    """Fake VNC upstream write stream: accumulates forwarded bytes in ``.buf``."""

    def __init__(self) -> None:
        self.buf = bytearray()

    def write(self, b: bytes) -> int:  # type: ignore[override]
        self.buf.extend(b)
        return len(b)

    def writable(self) -> bool:
        return True

    def flush(self) -> None:
        return None


def _principal(*, subject: str = "alice", roles: frozenset[str] | None = None) -> SimpleNamespace:
    return SimpleNamespace(
        subject_id=subject, roles=roles if roles is not None else frozenset({"operator"}), tenant_id="lab"
    )


def test_principal_role_name_picks_highest() -> None:
    p = _principal(roles=frozenset({"viewer", "admin"}))
    assert principal_role_name(p) == "admin"


def test_principal_role_name_ignores_non_improving_role() -> None:
    # Ordered roles (a list, not a hash-ordered set) so a lower-rank role
    # deterministically follows a higher one — exercises the "rank not greater"
    # loop branch regardless of PYTHONHASHSEED.
    p = SimpleNamespace(subject_id="x", roles=["admin", "viewer", "operator"])
    assert principal_role_name(p) == "admin"


def test_authz_requires_principal() -> None:
    assert (
        check_vnc_relay_authz(principal=None, hijack_session=object(), hijack_id=HID, may_attach=True)
        == "authentication required"
    )


def test_authz_requires_operator() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by="lab/alice")
    err = check_vnc_relay_authz(
        principal=_principal(roles=frozenset({"viewer"})), hijack_session=hs, hijack_id=HID, may_attach=True
    )
    assert err == "insufficient privileges"


def test_authz_requires_session() -> None:
    err = check_vnc_relay_authz(principal=_principal(), hijack_session=None, hijack_id=HID, may_attach=True)
    assert err == "invalid or expired hijack session"


def test_authz_principal_bind() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by="lab/alice")
    err = check_vnc_relay_authz(principal=_principal(subject="bob"), hijack_session=hs, hijack_id=HID, may_attach=True)
    assert err == "hijack lease not owned by caller"


def test_authz_requires_the_right_to_attach() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by="lab/alice")
    err = check_vnc_relay_authz(principal=_principal(), hijack_session=hs, hijack_id=HID, may_attach=False)
    assert err == "insufficient privileges"


def test_authz_ok_owner() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by="lab/alice")
    got = check_vnc_relay_authz(
        principal=_principal(subject="alice"), hijack_session=hs, hijack_id=HID, may_attach=True
    )
    assert not isinstance(got, str)
    assert got.principal_id == "alice"
    assert got.principal_role == "operator"
    assert got.lease_id == HID


def test_authz_legacy_unbound_lease() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by=None)
    got = check_vnc_relay_authz(
        principal=_principal(subject="anyone"), hijack_session=hs, hijack_id=HID, may_attach=True
    )
    assert not isinstance(got, str)


def test_hello_vnc_supported_default() -> None:
    assert make_hello_frame()["vnc_supported"] is True


class _PrincipalASGI:
    """Inject ``scope['state']['uterm_principal']`` for HTTP and WebSocket."""

    def __init__(self, app: Any, principal: Any | None) -> None:
        self.app = app
        self.principal = principal

    async def __call__(self, scope: dict[str, Any], receive: Any, send: Any) -> None:
        if scope["type"] in {"http", "websocket"}:
            state = scope.setdefault("state", {})
            # Starlette may already have installed a State object.
            if hasattr(state, "__setattr__") and not isinstance(state, dict):
                state.uterm_principal = self.principal
            else:
                state["uterm_principal"] = self.principal
        await self.app(scope, receive, send)


def _app() -> FastAPI:
    """An application that lets everybody through to a console (``test_vnc_door.py`` has the others)."""
    app = FastAPI()
    yes = AsyncMock(return_value=True)
    app.state.uterm_authz = SimpleNamespace(has_capability=yes, can_drive_session=yes)
    app.state.uterm_registry = SimpleNamespace(get_definition=AsyncMock())
    return app


def _client(*, rest_session: Any, principal: Any | None) -> TestClient:
    hub = SimpleNamespace(registry=WorkerRegistry())
    hub.get_rest_session = AsyncMock(return_value=rest_session)
    hub.vnc_upstream_factory = None

    app = _app()
    router = APIRouter()
    register_gui_vnc_ws_routes(hub, router)
    app.include_router(router)
    return TestClient(_PrincipalASGI(app, principal))


def _connect_close_code(client: TestClient, path: str = PATH) -> int | None:
    """Return WebSocket close code when the server rejects/ends immediately."""
    try:
        with client.websocket_connect(path) as ws:
            try:
                msg = ws.receive()
                if isinstance(msg, dict) and msg.get("type") == "websocket.close":
                    code = msg.get("code")
                    return int(code) if code is not None else None
            except WebSocketDisconnect as exc:
                return int(exc.code) if exc.code is not None else None
    except WebSocketDisconnect as exc:
        return int(exc.code) if exc.code is not None else None
    except Exception as exc:
        code = getattr(exc, "code", None)
        if code is not None:
            return int(code)
        # httpx2/starlette sometimes wraps: "WebSocket is not connected. Need to call "accept" first"?
        # Fall through — none means test fails with a clear assertion.
    return None


def test_ws_closes_upstream_unavailable_after_authz() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by="lab/alice")
    client = _client(rest_session=hs, principal=_principal(subject="alice"))
    code = _connect_close_code(client)
    assert code == 1013


def test_ws_policy_reject_viewer() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by="lab/alice")
    client = _client(rest_session=hs, principal=_principal(subject="alice", roles=frozenset({"viewer"})))
    code = _connect_close_code(client)
    assert code == 1008


def test_ws_policy_reject_non_owner() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by="lab/alice")
    client = _client(rest_session=hs, principal=_principal(subject="bob"))
    code = _connect_close_code(client)
    assert code == 1008


def test_ws_policy_reject_missing_session() -> None:
    client = _client(rest_session=None, principal=_principal(subject="alice"))
    code = _connect_close_code(client)
    assert code == 1008


def test_ws_policy_reject_unauthenticated() -> None:
    hs = SimpleNamespace(hijack_id=HID, acquired_by="lab/alice")
    client = _client(rest_session=hs, principal=None)
    code = _connect_close_code(client)
    assert code == 1008


def test_ws_upstream_factory_relays_bytes() -> None:
    """When factory returns streams, binary WS path relays RFB-like bytes."""
    up_r = _FakeUpstreamR()
    up_w = _FakeUpstreamW()

    async def factory(_wid: str, target_id: str | None, tenant_id: str | None) -> tuple[Any, Any] | None:
        assert (target_id, tenant_id) == ("lab-vnc", "lab")
        return (up_r, up_w)  # type: ignore[return-value]

    hub = SimpleNamespace(registry=WorkerRegistry())
    hub.get_rest_session = AsyncMock(return_value=SimpleNamespace(hijack_id=HID, acquired_by="lab/alice"))
    hub.vnc_upstream_factory = factory

    app = _app()
    router = APIRouter()
    register_gui_vnc_ws_routes(hub, router)
    app.include_router(router)
    client = TestClient(_PrincipalASGI(app, _principal(subject="alice")))

    with client.websocket_connect(PATH + "?target_id=lab-vnc") as ws:
        # First server→client chunk should be the RFB version banner.
        msg = ws.receive_bytes()
        assert msg.startswith(b"RFB ")
        ws.send_bytes(b"RFB 003.008\n")
        # Give relay a moment to pump browser→upstream.
        time.sleep(0.15)
    assert b"RFB 003.008\n" in bytes(up_w.buf)


def _relay_hub(factory: Any) -> Any:
    hub = SimpleNamespace(registry=WorkerRegistry())
    hub.get_rest_session = AsyncMock(return_value=SimpleNamespace(hijack_id=HID, acquired_by="lab/alice"))
    hub.vnc_upstream_factory = factory
    return hub


def _relay_client(hub: Any) -> TestClient:
    app = _app()
    router = APIRouter()
    register_gui_vnc_ws_routes(hub, router)
    app.include_router(router)
    return TestClient(_PrincipalASGI(app, _principal(subject="alice")))


def test_ws_relay_handles_text_empty_and_inject_messages() -> None:
    """Latin-1-safe text frames are encoded, empty frames skipped, inject frames gated."""
    up_r, up_w = _FakeUpstreamR(), _FakeUpstreamW()
    client = _relay_client(_relay_hub(AsyncMock(return_value=(up_r, up_w))))  # type: ignore[arg-type]
    with client.websocket_connect(PATH + "?target_id=lab-vnc") as ws:
        assert ws.receive_bytes().startswith(b"RFB ")
        ws.send_text("RFB 003.008\n")  # text frame (ProtocolVersion) → latin-1 encoded losslessly
        ws.send_bytes(b"")  # empty frame → skipped
        ws.send_bytes(bytes([1]))  # security type None
        ws.send_bytes(bytes([1]))  # ClientInit
        ws.send_bytes(bytes([4]) + bytes(7))  # KeyEvent → routed through inject gate
        # The relay pumps frames to the upstream writer on another thread, so
        # this waits for the write rather than sleeping a fixed 0.2s past it.
        deadline = time.monotonic() + 10.0
        while b"RFB 003.008\n" not in bytes(up_w.buf) and time.monotonic() < deadline:
            time.sleep(0.01)
    assert b"RFB 003.008\n" in bytes(up_w.buf)


def _until(done: Any) -> None:
    deadline = time.monotonic() + 10.0
    while not done():
        assert time.monotonic() < deadline
        time.sleep(0.005)


_CTRL = bytes([4, 1, 0, 0, 0, 0, 0xFF, 0xE3])
_CLICK = bytes([5, 1, 0, 9, 0, 9])
_PASTE = bytes([6, 0, 0, 0, 0, 0, 0, 1]) + b"x"
_ASK = bytes([3, 1]) + bytes(8)
_HELLO = b"RFB 003.008\n" + bytes([1, 1])


def _page(*sent: dict[str, Any]) -> MagicMock:
    """The socket of a page that sends this and is closed."""
    received = [*sent, {"type": "websocket.disconnect"}]
    return MagicMock(receive=AsyncMock(side_effect=received), close=AsyncMock(), send_bytes=AsyncMock())


_CTRL_UP = bytes([4, 0]) + _CTRL[2:]
_CLICK_END = bytes([5, 0]) + _CLICK[2:]
_ENDINGS = ["released", "expired", "taken over", "gone with the worker"]


@contextmanager
def _leased_console(*, start: bytes = b"") -> Iterator[tuple[Any, _FakeUpstreamW, Callable[[str], None]]]:
    """A console on a real hub: its socket, what the VNC server gets, and how the lease ends."""
    hub = TermHub()
    up_w = _FakeUpstreamW()
    # An idle console stays connected until teardown, including while the
    # client is still answering the banner on a busy runner.
    source, console = socket.socketpair()
    with source, console, source.makefile("rb", buffering=0) as up_r, _relay_client(hub) as client:
        console.sendall(b"RFB 003.008\n")
        hub.vnc_upstream_factory = AsyncMock(return_value=(up_r, up_w))  # type: ignore[attr-defined]
        call = client.portal.call  # type: ignore[union-attr]
        call(hub.register_worker, WID, AsyncMock())

        def acquire(hijack_id: str) -> None:
            async def acquired() -> bool:
                return (
                    await hub.try_acquire_rest_hijack(
                        WID, owner="a", lease_s=60, hijack_id=hijack_id, now=time.monotonic(), acquired_by="lab/alice"
                    )
                )[0]

            assert call(acquired)

        def end(how: str) -> None:
            if how == "expired":
                hub.registry.get(WID).hijack_session.lease_expires_at = time.monotonic()  # type: ignore[union-attr]
            elif how == "session deleted":
                client.portal.call(hub.registry.end_session, WID)  # type: ignore[union-attr]
            elif how == "gone with the worker":
                hub.registry._workers.clear()
            else:
                call(hub.release_rest_hijack, WID, HID)
                if how == "taken over":
                    acquire("bb" * 16)

        acquire(HID)
        with client.websocket_connect(PATH + "?target_id=lab-vnc") as ws:
            assert ws.receive_bytes().startswith(b"RFB ")
            ws.send_bytes(b"RFB 003.008\n" + bytes([1, 1]) + start)
            _until(lambda: start in bytes(up_w.buf))
            yield ws, up_w, end


@pytest.mark.parametrize("how", _ENDINGS)
@pytest.mark.parametrize("typed", [_CTRL + _CTRL_UP, _CLICK + _CLICK_END, _PASTE])
def test_input_ends_with_the_lease(how: str, typed: bytes) -> None:
    """The role and the lease were looked at when the socket was opened, and never again."""
    with _leased_console(start=typed) as (ws, up_w, end):
        end(how)
        ws.send_bytes(typed)
        ws.send_bytes(_ASK)
        _until(lambda: _ASK in bytes(up_w.buf))
        assert bytes(up_w.buf).count(typed) == 1


@pytest.mark.parametrize("how", _ENDINGS)
def test_what_is_held_down_when_the_lease_ends_is_let_go(how: str) -> None:
    """The next one who drives would drive with it. The holder's own release comes too late, and is dropped."""
    shift = bytes([4, 1, 0, 0, 0, 0, 0xFF, 0xE1])
    moved = bytes([5, 1, 0, 20, 0, 30])
    typed = _CTRL + shift + _CTRL + _CLICK + moved
    with _leased_console(start=typed) as (ws, up_w, end):
        end(how)
        released = bytes([4, 0]) + shift[2:] + _CTRL_UP + bytes([5, 0]) + moved[2:]
        _until(lambda: released in bytes(up_w.buf))
        ws.send_bytes(_CTRL_UP + _CLICK_END + _ASK)
        _until(lambda: _ASK in bytes(up_w.buf))
        assert bytes(up_w.buf).count(_CTRL_UP) == 1
        assert _CLICK_END not in bytes(up_w.buf)


def test_what_is_held_down_when_the_socket_closes_is_let_go() -> None:
    with _leased_console(start=_CTRL + _CLICK) as (ws, up_w, _end):
        ws.close()
        _until(lambda: bytes(up_w.buf).endswith(_CTRL_UP + _CLICK_END))


def test_the_console_closes_when_its_session_is_deleted() -> None:
    """Whoever watched went on seeing the console of a session that was no more."""
    with _leased_console(start=_CTRL) as (ws, up_w, end):
        end("session deleted")
        message = ws.receive()
        assert (message["type"], message["code"], message["reason"]) == ("websocket.close", 1000, "session ended")
        _until(lambda: bytes(up_w.buf).endswith(_CTRL_UP))


def test_a_session_deleted_while_its_console_is_dialled_gets_none() -> None:
    hub = _relay_hub(None)
    up_w = _FakeUpstreamW()

    async def dial(*_target: Any) -> Any:
        hub.registry.end_session(WID)
        return _FakeUpstreamR(), up_w

    hub.vnc_upstream_factory = dial
    with _relay_client(hub).websocket_connect(PATH + "?target_id=lab-vnc") as ws:
        while (message := ws.receive())["type"] == "websocket.send":
            pass
        assert (message["code"], message["reason"]) == (1000, "session ended")


def test_what_was_let_go_is_not_let_go_again() -> None:
    with _leased_console(start=_CTRL + _CLICK + _CTRL_UP + _CLICK_END) as (_ws, up_w, end):
        end("released")
        time.sleep(0.3)
    assert bytes(up_w.buf).endswith(_CTRL + _CLICK + _CTRL_UP + _CLICK_END)


def test_a_console_that_is_gone_needs_no_release() -> None:
    with _leased_console(start=_CTRL) as (_ws, up_w, end):
        up_w.write = MagicMock(side_effect=BrokenPipeError)  # type: ignore[method-assign]
        end("released")
        _until(lambda: up_w.write.called)  # type: ignore[attr-defined]
    assert up_w.write.call_count == 1  # type: ignore[attr-defined]


def test_ws_factory_error_closes_connection() -> None:
    """A factory that raises is treated as upstream-unavailable (clean close)."""

    async def _boom(_w: str, _t: str | None, _tenant: str | None) -> Any:
        raise RuntimeError("dial exploded")

    client = _relay_client(_relay_hub(_boom))
    code = _connect_close_code(client, PATH + "?target_id=lab-vnc")
    assert code is not None


def test_ws_no_factory_configured_closes() -> None:
    """No upstream factory on the hub → upstream unavailable → clean close."""
    hub = SimpleNamespace(registry=WorkerRegistry())
    hub.get_rest_session = AsyncMock(return_value=SimpleNamespace(hijack_id=HID, acquired_by="lab/alice"))
    # deliberately no vnc_upstream_factory attribute
    client = _relay_client(hub)
    code = _connect_close_code(client, PATH + "?target_id=lab-vnc")
    assert code is not None


def test_ws_relay_with_explicit_upstream_factory() -> None:
    """upstream_factory passed to the route (not via hub) is used directly."""
    hub = SimpleNamespace(registry=WorkerRegistry())
    hub.get_rest_session = AsyncMock(return_value=SimpleNamespace(hijack_id=HID, acquired_by="lab/alice"))
    hub.vnc_upstream_factory = None
    app = _app()
    router = APIRouter()
    register_gui_vnc_ws_routes(
        hub,
        router,
        upstream_factory=AsyncMock(return_value=(_FakeUpstreamR(block_on_eof=False), _FakeUpstreamW())),  # type: ignore[arg-type,return-value]
    )
    app.include_router(router)
    client = TestClient(_PrincipalASGI(app, _principal(subject="alice")))
    with client.websocket_connect(PATH + "?target_id=lab-vnc") as ws:
        assert ws.receive_bytes().startswith(b"RFB ")


def test_ws_relay_closes_when_upstream_eofs_while_browser_idle() -> None:
    """Upstream EOF must tear the relay down even if the browser never sends.

    Regression for the uncancelled-gather hang: previously _relay_to_ws broke on
    upstream EOF while _ws_to_relay stayed blocked in websocket.receive(), so the
    server never closed the socket. Now the first pump to finish cancels the peer
    and the server closes with 1000. Pre-fix this test blocks in ws.receive().
    """
    up_r, up_w = _FakeUpstreamR(block_on_eof=False), _FakeUpstreamW()
    client = _relay_client(_relay_hub(AsyncMock(return_value=(up_r, up_w))))
    with client.websocket_connect(PATH + "?target_id=lab-vnc") as ws:
        assert ws.receive_bytes().startswith(b"RFB ")
        # Browser stays idle. The server must close on upstream EOF, not hang.
        msg = ws.receive()
        assert isinstance(msg, dict)
        assert msg.get("type") == "websocket.close"
        assert msg.get("code") == 1000


def test_ws_relay_drops_undecodable_text_frame() -> None:
    """A text frame with a code point > 255 is dropped, not lossy ('?') forwarded."""
    up_r, up_w = _FakeUpstreamR(), _FakeUpstreamW()
    client = _relay_client(_relay_hub(AsyncMock(return_value=(up_r, up_w))))
    with client.websocket_connect(PATH + "?target_id=lab-vnc") as ws:
        assert ws.receive_bytes().startswith(b"RFB ")
        ws.send_text("Ā")  # LATIN CAPITAL A WITH MACRON (>255) → undecodable, dropped
        ws.send_bytes(b"RFB 003.008\n")  # valid ProtocolVersion still relays
        time.sleep(0.2)
    forwarded = bytes(up_w.buf)
    assert b"RFB 003.008\n" in forwarded
    assert b"?" not in forwarded  # the dropped char was NOT re-encoded to b"?"


def test_close_quietly_tolerates_none() -> None:
    """relay_r/relay_w stay None if setup fails before makefile; close path no-ops.

    Exercises the non-callable branch of _close_quietly (getattr(None, 'close')
    is None), which the old '# pragma: no branch' wrongly asserted unreachable.
    """
    _close_quietly(None)  # must not raise


async def test_ws_relay_logs_error_on_bad_security_type(monkeypatch: pytest.MonkeyPatch) -> None:
    """A relay-thread failure (unsupported RFB security type) is logged, not swallowed."""
    log = MagicMock()
    monkeypatch.setattr(ws_gui_vnc, "logger", log)
    # A ProtocolVersion, and security type 2 (not None=1): the filter raises ValueError.
    websocket = _page({"type": "websocket.receive", "bytes": b"RFB 003.008\n\x02"})
    await _run_ws_relay(
        websocket,
        upstream_r=_FakeUpstreamR(),  # type: ignore[arg-type]
        upstream_w=_FakeUpstreamW(),  # type: ignore[arg-type]
        auth=VncRelayAuth("s", "l", "alice", "operator"),
        worker_id=WID,
        may_inject=lambda: True,
        ended=asyncio.Event(),
    )
    websocket.close.assert_awaited_once()
    ((_message, worker_id, error), _) = log.warning.call_args
    assert (worker_id, error) == (WID, "ValueError")


def test_ws_relay_thread_finishes_without_error(monkeypatch: pytest.MonkeyPatch) -> None:
    """The relay thread completing with NO exception leaves ``relay_error`` empty,
    so the endpoint's ``if relay_error:`` guard takes its False branch (341->344).

    Patching ``run_human_relay_streams`` with a forward-the-banner-then-return
    stub makes this DETERMINISTIC: the stub provably never raises, so
    ``relay_error`` stays empty no matter how the relay thread is scheduled. The
    real RFB filter's clean-boundary EOF exit is timing-dependent and only
    flakily hits this branch on Python 3.13/3.14 — the stub removes that race
    without weakening the source or the assertion.
    """
    from provide.uterm.server.bridge.routes import ws_gui_vnc as mod

    def _clean_relay(br: Any, bw: Any, ur: Any, uw: Any, **_kw: Any) -> None:
        # Forward the upstream RFB banner to the browser side, then return with no
        # exception. No ``raise`` -> _run_relay's ``except`` is never entered ->
        # relay_error stays empty when the endpoint reaches ``if relay_error:``.
        data = ur.read(4096)
        if data:
            bw.write(data)
            bw.flush()

    monkeypatch.setattr(mod, "run_human_relay_streams", _clean_relay)

    up_r, up_w = _FakeUpstreamR(block_on_eof=False), _FakeUpstreamW()
    client = _relay_client(_relay_hub(AsyncMock(return_value=(up_r, up_w))))  # type: ignore[arg-type]
    with client.websocket_connect(PATH + "?target_id=lab-vnc") as ws:
        # The banner still crosses the relay, proving the clean pump ran; the
        # thread then exits with no error and the server closes normally.
        assert ws.receive_bytes().startswith(b"RFB ")


async def test_a_closed_page_leaves_nothing_behind_at_a_console_that_says_nothing() -> None:
    """Closing a stream does not wake who is reading from it: the server stood still for seven seconds."""
    console, upstream = socket.socketpair()
    websocket = _page({"type": "websocket.receive", "bytes": b"RFB 003.008\n\x01\x01" + _CTRL})
    reader, writer = upstream.makefile("rb", buffering=0), upstream.makefile("wb", buffering=0)
    upstream.close()
    relay = asyncio.create_task(
        _run_ws_relay(
            websocket,
            upstream_r=reader,  # type: ignore[arg-type]
            upstream_w=writer,  # type: ignore[arg-type]
            auth=VncRelayAuth("s", "l", "alice", "operator"),
            worker_id=WID,
            may_inject=lambda: True,
            ended=asyncio.Event(),
        )
    )
    longest = 0.0
    while not relay.done():
        before = time.monotonic()
        await asyncio.sleep(0.01)
        longest = max(longest, time.monotonic() - before)
    await relay
    assert longest < 2
    with console:
        got = b""
        while piece := console.recv(100):
            got += piece
    assert got == b"RFB 003.008\n\x01\x01" + _CTRL + _CTRL_UP
    assert not _vnc_threads()


class _DrawingConsole:
    """A VNC server that never stops sending, and reads what it was sent only after a while.

    It closes once it has read the end of its client, unless it is *stubborn*.
    """

    def __init__(self, *, stubborn: bool = False) -> None:
        self.got = b""
        self.ended: BaseException | None = None
        self.drawing, self.page_closed = threading.Event(), threading.Event()
        self._stubborn = stubborn
        listener = socket.create_server(("127.0.0.1", 0))
        self.client = socket.create_connection(listener.getsockname())
        self._socket, _ = listener.accept()
        listener.close()
        self._socket.settimeout(20)
        self._threads = [threading.Thread(target=target, daemon=True) for target in (self._draw, self._read)]
        for thread in self._threads:
            thread.start()

    def _draw(self) -> None:
        with suppress(OSError):
            while True:
                self._socket.sendall(bytes(65_536))
                self.drawing.set()

    def _read(self) -> None:
        self.page_closed.wait(20)
        time.sleep(0.2)
        try:
            while piece := self._socket.recv(100):
                self.got += piece
        except OSError as exc:
            self.ended = exc
        if not self._stubborn:
            with suppress(OSError):
                self._socket.shutdown(socket.SHUT_WR)

    def join(self) -> None:
        for thread in self._threads:
            thread.join(20)
            assert not thread.is_alive()
        self._socket.close()


async def _watch_and_close(console: _DrawingConsole) -> float:
    """A page that sees something, holds a key and is closed; how long the relay takes to end after that."""
    sent = [{"type": "websocket.receive", "bytes": _HELLO + _CTRL}]
    closed_at = 0.0

    async def receive() -> dict[str, Any]:
        nonlocal closed_at
        if sent:
            return sent.pop()
        await asyncio.to_thread(console.drawing.wait, 20)
        await asyncio.sleep(0.2)
        console.page_closed.set()
        closed_at = time.monotonic()
        return {"type": "websocket.disconnect"}

    reader, writer = console.client.makefile("rb", buffering=0), console.client.makefile("wb", buffering=0)
    console.client.close()
    await _run_ws_relay(
        MagicMock(receive=receive, close=AsyncMock(), send_bytes=AsyncMock()),
        upstream_r=reader,  # type: ignore[arg-type]
        upstream_w=writer,  # type: ignore[arg-type]
        auth=VncRelayAuth("s", "l", "alice", "operator"),
        worker_id=WID,
        may_inject=lambda: True,
        ended=asyncio.Event(),
    )
    return time.monotonic() - closed_at


async def test_a_console_that_is_still_drawing_is_not_reset() -> None:
    """A reset takes with it what was written last and not yet read: the key would stay down."""
    console = _DrawingConsole()
    took = await _watch_and_close(console)
    await asyncio.to_thread(console.join)
    assert console.ended is None
    # Not cut off after a second, that is.
    assert took < 0.9
    assert console.got == _HELLO + _CTRL + _CTRL_UP


async def test_a_console_that_does_not_end_is_cut_off() -> None:
    console = _DrawingConsole(stubborn=True)
    took = await _watch_and_close(console)
    assert 0.9 < took < 5
    await asyncio.to_thread(console.join)
    assert console.got == _HELLO + _CTRL + _CTRL_UP
    assert not _vnc_threads()
