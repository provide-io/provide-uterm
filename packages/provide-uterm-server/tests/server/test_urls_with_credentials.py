#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A setting that is a URL may hold a password, which no log or error repeats."""

from __future__ import annotations

import asyncio
import logging
import traceback
from pathlib import Path
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, MagicMock

import httpx2
import pytest
import websockets
from fastapi.testclient import TestClient
from websockets.exceptions import InvalidProxy, InvalidURI

from provide.uterm.control.plane.sqlite.connection import SqliteConnectionError
from provide.uterm.server import _http, pam_integration, webhooks
from provide.uterm.server.app import create_server_app
from provide.uterm.server.auth_webhook import WebhookIdentityProvider
from provide.uterm.server.bridge.hub.ext import TelemetryEvent, WebhookTelemetrySink
from provide.uterm.server.config import config_from_mapping, default_server_config
from provide.uterm.server.connector_secrets import display_url
from provide.uterm.server.egress import EgressBlockedError, assert_session_egress_allowed, assert_webhook_target_allowed
from provide.uterm.server.webhooks import WebhookConfig, WebhookManager

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

PASSWORD = "hunter2"  # pragma: allowlist secret
USER = f"user:{PASSWORD}"


@pytest.fixture(autouse=True)
def _every_log_record(caplog: pytest.LogCaptureFixture) -> None:
    caplog.set_level(logging.DEBUG)
    caplog.set_level(logging.DEBUG, logger="httpx2")


def _everything_said_by(exc: BaseException | None) -> str:
    """The traceback, and each error under it even where the chain is hidden."""
    said = "".join(traceback.format_exception(exc))
    while exc is not None:
        said += f"{exc!r} {exc}"
        exc = exc.__cause__ or exc.__context__
    return said


@pytest.mark.parametrize("scheme", ["postgres", "sqlite"])
def test_a_refused_database_url_is_repeated_nowhere(scheme: str, caplog: pytest.LogCaptureFixture) -> None:
    config = default_server_config()
    config.control_plane.backend = "sqlite"
    config.control_plane.database_url = f"{scheme}://{USER}@host/db"
    with pytest.raises(SqliteConnectionError) as refused:
        create_server_app(config, api_only=True)
    assert PASSWORD not in _everything_said_by(refused.value) + caplog.text


def test_startup_names_the_file_the_database_is_in(tmp_path: Path, caplog: pytest.LogCaptureFixture) -> None:
    config = default_server_config()
    config.control_plane.backend = "sqlite"
    config.control_plane.database_url = f"sqlite://{tmp_path}/control%20plane.db?key={PASSWORD}"
    create_server_app(config, api_only=True)
    assert f"persisted to {tmp_path}/control plane.db. " in caplog.text
    assert PASSWORD not in caplog.text


# The address needs no resolver. Every part that may hold a credential does.
HOOK = f"https://{USER}@93.184.216.34/hook?key=hunter2#hunter2"
SHOWN = "https://***@93.184.216.34/hook?***#***"
# Each is legal enough to be configured, and refused by the HTTP client in words
# that quote it: what follows the first colon is read as a port.
PORT = "https://93.184.216.34:hunter2/hook"


def _answering(monkeypatch: pytest.MonkeyPatch, status: int) -> None:
    """Every outbound client gets *status* for an answer."""

    def client(**_options: Any) -> httpx2.AsyncClient:
        return httpx2.AsyncClient(transport=httpx2.MockTransport(lambda _request: httpx2.Response(status, json={})))

    monkeypatch.setattr(_http, "async_client", client)


@pytest.mark.parametrize("url", [f"https://{USER}@[bad/hook", f"https://{PASSWORD}@\u2100/hook"])
def test_a_url_that_cannot_be_read_is_not_shown_at_all(url: str) -> None:
    assert display_url(url) == "***"


async def test_the_http_client_logs_the_request_without_the_credentials(
    monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    _answering(monkeypatch, 200)
    async with _http.async_client() as client:
        await client.post(HOOK)
    (line,) = [record.getMessage() for record in caplog.records if record.name == "httpx2"]
    assert line == f'HTTP Request: POST {SHOWN} "HTTP/1.1 200 OK"'


@pytest.mark.parametrize(("url", "error"), [(HOOK, "HTTP 404"), (PORT, "InvalidURL")])
class TestAWebhookThatFails:
    @pytest.fixture(autouse=True)
    def _refused(self, monkeypatch: pytest.MonkeyPatch) -> None:
        _answering(monkeypatch, 404)

    async def test_the_identity_webhook(
        self, url: str, error: str, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
    ) -> None:
        audited: list[dict[str, Any]] = []
        monkeypatch.setattr(
            "provide.uterm.server.auth_webhook.audit_event", lambda _action, *, detail: audited.append(detail)
        )
        assert (
            await WebhookIdentityProvider(url, "s" * 32).resolve_principal(SimpleNamespace(headers={}, cookies={}))
            is None
        )
        assert audited == [{"url": display_url(url), "on_failure": "deny", "error": error}]
        assert f"webhook_auth_failed url={display_url(url)} error={error} on_failure=deny" in caplog.text
        assert PASSWORD not in caplog.text

    async def test_the_relay(self, url: str, error: str, caplog: pytest.LogCaptureFixture) -> None:
        relay = url.partition("?")[0]
        assert await pam_integration._create_relay_tunnel(relay, "token", "s1", "name") is None
        shown = display_url(f"{relay}/api/tunnels")
        assert f"create_relay_tunnel_failed url={shown} error={error}" in caplog.text
        await pam_integration._forward_to_relay({}, relay, "token")
        assert ("pam_relay_forward_failed" in caplog.text) == (error == "InvalidURL")
        assert PASSWORD not in caplog.text

    async def test_the_telemetry_webhook(
        self, url: str, error: str, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
    ) -> None:
        # Its own logger drops DEBUG lines before caplog sees them.
        monkeypatch.setattr("provide.uterm.server.bridge.hub.ext._sink_logger", logging.getLogger("sink"))
        sink = WebhookTelemetrySink(url, "s" * 32)
        await sink.emit(TelemetryEvent(event_type="t", worker_id="w", timestamp=1.0))
        await sink.drain()
        assert ("telemetry_sink_error url=***: InvalidURL" in caplog.text) == (error == "InvalidURL")
        assert PASSWORD not in caplog.text

    async def test_a_session_webhook(
        self, url: str, error: str, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
    ) -> None:
        monkeypatch.setattr(webhooks, "_RETRY_DELAYS", ())
        manager = WebhookManager()
        await manager._deliver(WebhookConfig("w1", "s1", url, None, None, None), {"type": "snapshot"})
        said = "status=404" if error == "HTTP 404" else f"error={error}"
        assert f"webhook_id=w1 url={display_url(url)} {said} attempt=1" in caplog.text
        assert f"webhook_delivery_giving_up webhook_id=w1 url={display_url(url)}" in caplog.text
        assert PASSWORD not in caplog.text


async def test_a_session_webhook_that_is_blocked(caplog: pytest.LogCaptureFixture) -> None:
    metadata = HOOK.replace("93.184.216.34", "169.254.169.254")
    manager = WebhookManager()
    for _ in range(webhooks._MAX_BLOCKED_DELIVERIES):
        await manager._deliver(WebhookConfig("w1", "s1", metadata, None, None, None), {"type": "snapshot"})
    assert "webhook_auto_unregistered" in caplog.text
    assert PASSWORD not in caplog.text


def test_a_session_webhook_is_listed_without_its_credentials(caplog: pytest.LogCaptureFixture) -> None:
    config = config_from_mapping({"sessions": [{"session_id": "s1", "connector_type": "shell", "auto_start": False}]})
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "x" * 40
    admin = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}
    app = create_server_app(config, api_only=True)
    with TestClient(app) as client:
        created = client.post("/api/sessions/s1/webhooks", json={"url": HOOK}, headers=admin)
        assert created.status_code == 200, created.text
        listed = client.get("/api/sessions/s1/webhooks", headers=admin).json()["webhooks"]
        (kept,) = app.state.uterm_webhooks.list_webhooks("s1")
    assert (created.json()["url"], [hook["url"] for hook in listed]) == (SHOWN, [SHOWN])
    assert kept.url == HOOK  # what is called is what was asked for
    assert PASSWORD not in caplog.text


@pytest.mark.parametrize("host", ["169.254.169.254", ""])
async def test_a_refused_webhook_target_is_named_without_its_credentials(host: str) -> None:
    with pytest.raises(EgressBlockedError) as refused:
        await assert_webhook_target_allowed(HOOK.replace("93.184.216.34", host))
    assert f"'https://***@{host}/hook?***#***'" in str(refused.value)
    assert PASSWORD not in _everything_said_by(refused.value)


async def test_a_webhook_target_that_does_not_resolve_is_named_without_its_credentials(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    resolve = AsyncMock(side_effect=OSError)
    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", resolve)
    for _ in range(2):
        with pytest.raises(EgressBlockedError, match=r"'https://\*\*\*@h\.example/' could not be resolved"):
            await assert_webhook_target_allowed(f"https://{USER}@h.example/")
        resolve.side_effect = None
        resolve.return_value = ()


# urllib quotes the user info of a host it refuses.
UNREADABLE = f"//{USER}@\u2100/"


def test_a_configured_url_that_cannot_be_read_is_not_quoted() -> None:
    with pytest.raises(ValueError, match=r"auth\.webhook_idp_url is not a valid URL") as refused:
        config_from_mapping({"auth": {"webhook_idp_url": f"https:{UNREADABLE}"}})
    assert PASSWORD not in "".join(traceback.format_exception(refused.value))


@pytest.mark.parametrize("url", [f"wss:{UNREADABLE}", "wss://[::1"])
async def test_a_connector_url_that_cannot_be_read_is_refused_and_not_quoted(url: str) -> None:
    with pytest.raises(EgressBlockedError, match=r"^websocket connector_config\.url is not a valid URL$") as refused:
        await assert_session_egress_allowed("websocket", {"url": url}, block_private=False)
    assert PASSWORD not in "".join(traceback.format_exception(refused.value))


@pytest.mark.parametrize("error", [InvalidURI, InvalidProxy])
async def test_the_worker_link_does_not_quote_its_url(
    error: Any, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    from provide.uterm.server.bridge.worker_link import TermBridge

    monkeypatch.setattr(websockets, "connect", lambda url, **_options: (_ for _ in ()).throw(error(url, "bad")))
    monkeypatch.setattr(TermBridge, "_RECONNECT_BACKOFF", (0,))
    link = TermBridge(object(), "w1", f"http://{USER}@h.example")
    link._running = True

    async def once(_delay: float) -> None:
        link._running = False

    monkeypatch.setattr("asyncio.sleep", once)
    await link._run()
    assert "term_bridge_connecting worker_id=w1 url=ws://***@h.example/ws/worker/w1/term" in caplog.text
    shown = "ws://h.example/ws/worker/w1/term"
    assert f"term_bridge_disconnected worker_id=w1 error={shown} isn't a valid" in caplog.text
    assert PASSWORD not in caplog.text


async def _worker_link(url: str) -> None:
    from provide.uterm.server.bridge.worker_link import TermBridge

    link = TermBridge(object(), "w1", url.replace("ws://", "http://"))
    link._running = True
    await link._run()
    assert not link._running, "a URL that is wrong is not tried again"


async def _hosted_session(url: str) -> None:
    from provide.uterm.server.runtime import HostedSessionRuntime

    runtime = MagicMock(_stop=asyncio.Event(), _worker_bearer_token=None, _error_redactor=str)
    runtime._ws_url.return_value = url
    for name in ("_start_connector", "_start_recording", "_discard_connector", "_log_event"):
        setattr(runtime, name, AsyncMock())
    seen: list[str] = []
    runtime._error_redactor = lambda text: seen.append(text) or runtime._stop.set() or text
    await HostedSessionRuntime._run(runtime)
    raise ValueError(seen[0])


async def _connector(url: str) -> None:
    from provide.uterm.server.connectors.websocket import WebSocketSessionConnector

    await WebSocketSessionConnector("s1", "name", {"url": url}).start()


async def _telnet_gateway(url: str) -> None:
    from provide.uterm.gateway import _gateway

    await _gateway._pipe_ws(MagicMock(), MagicMock(), url, token_holder=[None])


async def _ssh_gateway(url: str) -> None:
    from provide.uterm.gateway import _ssh_handler

    await _ssh_handler._ssh_pump(
        MagicMock(),
        url,
        ws_ssl=None,
        token_holder=[None],
        color_mode="passthrough",
        token_file=None,
        resolved_identity=None,
        upstream_proxy_secret=None,
        redirect_holder=None,
    )


async def _share(url: str) -> None:
    from provide.uterm.cli.share import _run_share

    await _run_share(MagicMock(), url, "token")


async def _tunnel(url: str) -> None:
    from provide.uterm.cli.tunnel import _run_tunnel

    await _run_tunnel(url, "token", 1)


async def _inspect(url: str) -> None:
    from provide.uterm.cli.inspect import _run_inspect

    await _run_inspect(url, "token", 1, 2)


async def _tunnel_client(url: str) -> None:
    from provide.uterm.tunnel.client import TunnelClient

    await TunnelClient(url, "token").connect()


@pytest.mark.parametrize(
    "opened",
    [
        _connector,
        _hosted_session,
        _inspect,
        _share,
        _ssh_gateway,
        _telnet_gateway,
        _tunnel,
        _tunnel_client,
        _worker_link,
    ],
)
# The first is a port to Python, the second a URL that websockets refuses.
@pytest.mark.parametrize(
    "url", [f"ws://user:{PASSWORD}/1@h.example/", f"ws://{USER}@h.example/?key={PASSWORD}#{PASSWORD}"]
)
async def test_no_websocket_that_is_opened_quotes_its_url(
    opened: Callable[[str], Awaitable[None]],
    url: str,
    caplog: pytest.LogCaptureFixture,
    capsys: pytest.CaptureFixture[str],
) -> None:
    said = ""
    try:
        await asyncio.wait_for(opened(url), timeout=5)
    except Exception as refused:
        said = _everything_said_by(refused)
    printed = capsys.readouterr()
    assert "isn't a valid URI" in said + caplog.text
    assert PASSWORD not in said + caplog.text + printed.out + printed.err


async def test_the_gateway_prints_where_it_leads_without_the_credentials(capsys: pytest.CaptureFixture[str]) -> None:
    from provide.uterm.cli import _run_listen

    listener = SimpleNamespace(serve_forever=AsyncMock(), close=lambda: None)
    gateway = MagicMock(return_value=SimpleNamespace(start=AsyncMock(return_value=listener)))
    await _run_listen(HOOK, "127.0.0.1", 1, 2, None, "passthrough", gateway, gateway)
    assert [call.args for call in gateway.call_args_list] == [(HOOK,), (HOOK,)]
    assert [line.partition("->")[2].strip() for line in capsys.readouterr().out.splitlines()] == [SHOWN, SHOWN]
