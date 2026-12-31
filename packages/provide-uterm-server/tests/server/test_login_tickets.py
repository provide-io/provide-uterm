#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for one-time loopback login tickets (/app/?ticket=... and /auth/ticket)."""

from __future__ import annotations

import contextlib
import io
from typing import TYPE_CHECKING
from unittest.mock import patch

import pytest
from starlette.testclient import TestClient

from provide.uterm.server import default_server_config
from provide.uterm.server.app import create_server_app
from provide.uterm.server.dev_idp import read_dev_token
from provide.uterm.server.login_tickets import (
    LoginTicketStore,
    is_loopback_peer,
)

if TYPE_CHECKING:
    from pathlib import Path

pytestmark = pytest.mark.timeout(10)


class TestLoginTicketStore:
    def test_issue_and_consume_single_use(self) -> None:
        now = [100.0]
        store = LoginTicketStore(ttl_s=120.0, clock=lambda: now[0])
        ticket = store.issue("jwt-token-abc")
        assert len(ticket) >= 32
        assert len(store) == 1

        # First consume succeeds and returns the bound token
        assert store.consume(ticket) == "jwt-token-abc"
        assert len(store) == 0

        # Second consume (reuse) fails
        assert store.consume(ticket) is None

    def test_expired_ticket_is_rejected(self) -> None:
        now = [100.0]
        store = LoginTicketStore(ttl_s=10.0, clock=lambda: now[0])
        ticket = store.issue("jwt-token-exp")

        now[0] = 110.0
        assert store.consume(ticket) is None
        assert len(store) == 0

    def test_empty_or_unknown_ticket_returns_none(self) -> None:
        store = LoginTicketStore()
        store.issue("jwt-token")
        assert store.consume("") is None
        assert store.consume("   ") is None
        assert store.consume("not-a-real-ticket") is None

    def test_bounded_size_evicts_oldest(self) -> None:
        store = LoginTicketStore(max_entries=2)
        t1 = store.issue("tok-1")
        t2 = store.issue("tok-2")
        t3 = store.issue("tok-3")
        assert len(store) == 2
        assert store.consume(t1) is None
        assert store.consume(t2) == "tok-2"
        assert store.consume(t3) == "tok-3"

    def test_validation_errors(self) -> None:
        with pytest.raises(ValueError, match="ttl_s"):
            LoginTicketStore(ttl_s=0)
        with pytest.raises(ValueError, match="max_entries"):
            LoginTicketStore(max_entries=0)
        store = LoginTicketStore()
        with pytest.raises(ValueError, match="non-empty"):
            store.issue("   ")


class TestLoopbackPeer:
    @pytest.mark.parametrize(
        "host",
        ["127.0.0.1", "127.0.0.2", "::1", "localhost", "LOCALHOST", "::ffff:127.0.0.1"],
    )
    def test_loopback_hosts_accepted(self, host: str) -> None:
        assert is_loopback_peer(host) is True

    @pytest.mark.parametrize(
        "host",
        [None, "", "testclient", "10.0.0.1", "192.168.1.5", "2001:db8::1", "::ffff:10.0.0.1"],
    )
    def test_non_loopback_hosts_rejected(self, host: str | None) -> None:
        assert is_loopback_peer(host) is False


class TestLoopbackTicketHttpFlow:
    def _make_app(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
        token_path = tmp_path / "dev_token"
        monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(token_path))
        cfg = default_server_config()
        cfg.sessions = []
        app = create_server_app(cfg, api_only=True)
        token = read_dev_token(token_path)
        assert token is not None
        return app, token

    def test_app_ticket_exchange_sets_httponly_strict_cookie_and_redirects(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        app, token = self._make_app(tmp_path, monkeypatch)
        ticket = app.state.uterm_login_tickets.issue(token)

        client = TestClient(app, client=("127.0.0.1", 50000))
        resp = client.get(f"/app/?ticket={ticket}", follow_redirects=False)
        assert resp.status_code == 303
        assert resp.headers["location"] == "/app/"

        set_cookie = resp.headers["set-cookie"]
        assert "uterm_token=" in set_cookie
        assert "HttpOnly" in set_cookie
        assert "SameSite=strict" in set_cookie.lower().replace("samesite=strict", "SameSite=strict")
        assert "Path=/" in set_cookie

        # Following the redirect with ONLY the cookie (no Authorization header) authenticates /app/
        app_resp = client.get("/app/", headers={"Authorization": ""}, follow_redirects=False)
        assert app_resp.status_code == 200

        # Reusing the same ticket fails with 401
        reuse_resp = client.get(f"/app/?ticket={ticket}", follow_redirects=False)
        assert reuse_resp.status_code == 401

        # A query parameter merely containing 'ticket=' as a suffix passes through to /app/
        passthrough = client.get("/app/?not_ticket=1", headers={"Authorization": ""}, follow_redirects=False)
        assert passthrough.status_code == 200

    def test_auth_ticket_get_endpoint_exchanges_and_redirects(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        app, token = self._make_app(tmp_path, monkeypatch)
        ticket = app.state.uterm_login_tickets.issue(token)

        client = TestClient(app, client=("127.0.0.1", 50000))
        resp = client.get(f"/auth/ticket?ticket={ticket}", follow_redirects=False)
        assert resp.status_code == 303
        assert resp.headers["location"] == "/app/"
        assert "uterm_token=" in resp.headers["set-cookie"]

    def test_expired_and_invalid_tickets_return_401(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        app, token = self._make_app(tmp_path, monkeypatch)
        now = [100.0]
        app.state.uterm_login_tickets._clock = lambda: now[0]
        ticket = app.state.uterm_login_tickets.issue(token)

        client = TestClient(app, client=("127.0.0.1", 50000))
        now[0] = 500.0
        assert client.get(f"/app/?ticket={ticket}", follow_redirects=False).status_code == 401
        assert client.get("/app/?ticket=bogus", follow_redirects=False).status_code == 401
        assert client.get("/auth/ticket?ticket=bogus", follow_redirects=False).status_code == 401

    def test_non_loopback_and_forwarded_requests_refused_without_consuming(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        app, token = self._make_app(tmp_path, monkeypatch)
        ticket = app.state.uterm_login_tickets.issue(token)

        remote_client = TestClient(app, client=("10.0.0.5", 50000))
        assert remote_client.get(f"/app/?ticket={ticket}", follow_redirects=False).status_code == 403
        assert remote_client.get(f"/auth/ticket?ticket={ticket}", follow_redirects=False).status_code == 403

        loopback_client = TestClient(app, client=("127.0.0.1", 50000))
        assert (
            loopback_client.get(
                f"/app/?ticket={ticket}",
                headers={"X-Forwarded-For": "203.0.113.9"},
                follow_redirects=False,
            ).status_code
            == 403
        )
        assert (
            loopback_client.get(
                f"/app/?ticket={ticket}",
                headers={"Forwarded": "for=203.0.113.9"},
                follow_redirects=False,
            ).status_code
            == 403
        )

        # Ticket was NOT consumed by the refused attempts
        ok_resp = loopback_client.get(f"/app/?ticket={ticket}", follow_redirects=False)
        assert ok_resp.status_code == 303

    def test_post_auth_ticket_mints_ticket_for_loopback_bearer(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        app, token = self._make_app(tmp_path, monkeypatch)
        client = TestClient(app, client=("127.0.0.1", 50000))

        # Unauthenticated POST rejected (explicitly clear any conftest auto-injected Bearer header)
        assert client.post("/auth/ticket", headers={"Authorization": ""}).status_code == 401
        assert client.post("/auth/ticket", headers={"Authorization": "Bearer invalid.jwt.here"}).status_code == 401

        # Non-loopback POST rejected
        remote = TestClient(app, client=("10.0.0.5", 50000))
        assert remote.post("/auth/ticket", headers={"Authorization": f"Bearer {token}"}).status_code == 403

        # Valid loopback Bearer mints a working ticket
        mint = client.post("/auth/ticket", headers={"Authorization": f"Bearer {token}"})
        assert mint.status_code == 200
        data = mint.json()
        assert data["url"] == f"/app/?ticket={data['ticket']}"
        assert data["expires_in"] == 120

        exch = client.get(data["url"], follow_redirects=False)
        assert exch.status_code == 303
        assert exch.headers["location"] == "/app/"

    def test_root_app_path_ticket_redirect(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        token_path = tmp_path / "dev_token"
        monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(token_path))
        cfg = default_server_config()
        cfg.ui.app_path = "/"
        cfg.sessions = []
        app = create_server_app(cfg, api_only=True)
        token = read_dev_token(token_path)
        assert token is not None

        client = TestClient(app, client=("127.0.0.1", 50000))
        mint = client.post("/auth/ticket", headers={"Authorization": f"Bearer {token}"})
        assert mint.status_code == 200
        assert mint.json()["url"].startswith("/?ticket=")

        exch = client.get(mint.json()["url"], follow_redirects=False)
        assert exch.status_code == 303
        assert exch.headers["location"] == "/"

    def test_server_cli_prints_dev_login_url(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        from provide.uterm.server.cli import _print_dev_login_url, main

        token_path = tmp_path / "dev_token"
        monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(token_path))
        out = io.StringIO()
        with (
            contextlib.redirect_stdout(out),
            patch.object(out, "isatty", return_value=True),
            patch("uvicorn.run"),
            patch(
                "provide.uterm.server.cli.create_server_app",
                side_effect=lambda config: create_server_app(config, api_only=True),
            ),
        ):
            main([])
        output = out.getvalue()
        assert "browser login (one-time" in output
        assert "http://127.0.0.1:8780/app/?ticket=" in output

        # If token file disappears before printing, helper returns quietly
        token_path.unlink()
        cfg = default_server_config()
        app = create_server_app(cfg, api_only=True)
        token_path.unlink()
        out2 = io.StringIO()
        with contextlib.redirect_stdout(out2), patch.object(out2, "isatty", return_value=True):
            _print_dev_login_url(app, cfg)
        assert out2.getvalue() == ""


def test_no_login_link_in_redirected_output(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from provide.uterm.server.cli import _print_dev_login_url

    monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(tmp_path / "dev_token"))
    cfg = default_server_config()
    app = create_server_app(cfg, api_only=True)
    with contextlib.redirect_stdout(io.StringIO()) as output:
        _print_dev_login_url(app, cfg)
    assert not output.getvalue()


def test_no_interactive_link_without_a_ticket_store() -> None:
    from provide.uterm.server.cli import _print_dev_login_url

    with contextlib.redirect_stdout(io.StringIO()) as output, patch.object(output, "isatty", return_value=True):
        _print_dev_login_url(object(), default_server_config())
    assert not output.getvalue()
