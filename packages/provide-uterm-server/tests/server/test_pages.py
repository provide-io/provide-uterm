#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for HTML page routes (session, operator, replay, connect, dashboard)."""

from __future__ import annotations

import time
from typing import Any

import jwt
import pytest
from fastapi.testclient import TestClient

from provide.uterm.server import create_server_app, default_server_config
from provide.uterm.server.models import AuthConfig, SessionDefinition

_TEST_KEY = "uterm-test-secret-32-byte-minimum-key"


def _make_token(sub: str = "user1", roles: list[str] | None = None) -> str:
    now = int(time.time())
    return jwt.encode(
        {
            "sub": sub,
            "roles": roles or ["viewer"],
            "iss": "provide-uterm",
            "aud": "provide-uterm-server",
            "iat": now,
            "nbf": now,
            "exp": now + 600,
        },
        key=_TEST_KEY,
        algorithm="HS256",
    )


def _jwt_app_with_operator_session(session_id: str):  # type: ignore[return]
    cfg = default_server_config()
    cfg.auth = AuthConfig(
        mode="jwt",
        jwt_public_key_pem=_TEST_KEY,
        jwt_algorithms=["HS256"],
        jwt_issuer="provide-uterm",
        jwt_audience="provide-uterm-server",
        worker_bearer_token=_make_token(sub="worker", roles=["admin"]),
    )
    cfg.sessions = [
        SessionDefinition(
            session_id=session_id,
            display_name="Operator Only",
            connector_type="shell",
            visibility="operator",
        )
    ]
    return create_server_app(cfg)


def _make_app_with_session(visibility: str = "public"):  # type: ignore[return]
    cfg = default_server_config()
    cfg.auth.mode = "header"
    cfg.auth.header_mode_acknowledged = True
    cfg.auth.worker_bearer_token = "test-bearer-token-32-chars-long-x"
    cfg.sessions = [
        SessionDefinition(
            session_id="test-sess",
            display_name="Test Session",
            connector_type="shell",
            visibility=visibility,  # type: ignore[arg-type]
        )
    ]
    return create_server_app(cfg)


@pytest.fixture()
def client() -> TestClient:
    with TestClient(_make_app_with_session()) as c:
        yield c  # type: ignore[misc]


# ── dashboard ────────────────────────────────────────────────────────────────


def test_dashboard_html_includes_fitaddon_cdn(client: TestClient) -> None:
    r = client.get("/app/")
    assert r.status_code == 200
    assert "addon-fit.js" in r.text
    assert "xterm.js" in r.text
    assert "xterm.css" in r.text


# ── session_view ─────────────────────────────────────────────────────────────


def test_session_view_404_unknown(client: TestClient) -> None:
    r = client.get("/app/session/no-such-session")
    assert r.status_code == 404


def test_session_view_403_insufficient_privileges() -> None:
    app = _jwt_app_with_operator_session("priv-sess")
    headers = {"Authorization": f"Bearer {_make_token(sub='viewer', roles=['viewer'])}"}
    with TestClient(app, headers=headers) as c:
        r = c.get("/app/session/priv-sess")
    assert r.status_code == 403


def test_session_view_200_sets_cookies_and_fitaddon(client: TestClient) -> None:
    r = client.get("/app/session/test-sess")
    assert r.status_code == 200
    assert "addon-fit.js" in r.text
    assert "xterm.js" in r.text
    assert '"page_kind": "session"' in r.text
    cookies = ",".join(r.headers.get_list("set-cookie"))
    assert "uterm_surface=user" in cookies


# ── operator_session ─────────────────────────────────────────────────────────


def test_operator_session_404_unknown(client: TestClient) -> None:
    r = client.get("/app/operator/no-such-session")
    assert r.status_code == 404


def test_operator_session_403_insufficient_privileges() -> None:
    app = _jwt_app_with_operator_session("priv-op")
    headers = {"Authorization": f"Bearer {_make_token(sub='viewer', roles=['viewer'])}"}
    with TestClient(app, headers=headers) as c:
        r = c.get("/app/operator/priv-op")
    assert r.status_code == 403


def test_operator_session_200_sets_cookies_and_fitaddon(client: TestClient) -> None:
    r = client.get("/app/operator/test-sess")
    assert r.status_code == 200
    assert "addon-fit.js" in r.text
    assert "xterm.js" in r.text
    assert '"page_kind": "operator"' in r.text
    cookies = ",".join(r.headers.get_list("set-cookie"))
    assert "uterm_surface=operator" in cookies


def _seed_tunnel_tokens(
    app: Any,
    session_id: str,
    *,
    share_token: str,
    control_token: str,
    share_page: str | None = None,
) -> None:
    from provide.uterm.tunnel.token_hash import hash_token

    token_state = {
        "share_token_hash": hash_token(share_token),
        "control_token_hash": hash_token(control_token),
        "worker_token_hash": hash_token("worker-token-123"),
    }
    if share_page is not None:
        token_state["share_page"] = share_page
    app.state.uterm_tunnel_tokens = {session_id: token_state}


def test_tunnel_share_cookie_allows_session_page_without_jwt() -> None:
    """A valid tunnel cookie grants access without embedding the token in HTML."""

    token = "share-token-123"
    app = _jwt_app_public_session("tok-sess-share")
    _seed_tunnel_tokens(app, "tok-sess-share", share_token=token, control_token="control-token-123")
    with TestClient(app) as c:
        c.cookies.set("uterm_tunnel_tok-sess-share", token)
        r = c.get("/app/session/tok-sess-share")
    assert r.status_code == 200
    assert '"share_role": "viewer"' in r.text
    # The capability token must NOT appear in the page body.
    assert token not in r.text
    assert '"share_token"' not in r.text


def test_tunnel_control_cookie_allows_operator_page_without_jwt() -> None:
    """A valid control cookie grants operator role without embedding the token."""

    token = "control-token-123"
    app = _jwt_app_public_session("tok-sess-control")
    _seed_tunnel_tokens(app, "tok-sess-control", share_token="share-token-123", control_token=token)
    with TestClient(app) as c:
        c.cookies.set("uterm_tunnel_tok-sess-control", token)
        r = c.get("/app/operator/tok-sess-control")
    assert r.status_code == 200
    assert '"share_role": "operator"' in r.text
    assert token not in r.text
    assert '"share_token"' not in r.text


@pytest.mark.parametrize("app_path", ["/", "/console", "/tools/a.b"])
@pytest.mark.parametrize("kind", ["session", "replay", "inspect"])
def test_a_share_cookie_is_good_for_the_pages_wherever_they_are(app_path: str, kind: str) -> None:
    app = _jwt_app_public_session("shared", app_path=app_path)
    _seed_tunnel_tokens(app, "shared", share_token="share-token-123", control_token="control-token-123")
    with TestClient(app) as c:
        assert c.get(f"{app_path.rstrip('/')}/{kind}/shared").status_code == 401
        c.cookies.set("uterm_tunnel_shared", "share-token-123")
        assert c.get(f"{app_path.rstrip('/')}/{kind}/shared").status_code == 200


def test_tunnel_share_cookie_allows_inspect_page_without_jwt() -> None:
    """HTTP-tunnel inspect page must accept share cookies.

    Regression guard: /app/inspect/{id} was missing from the
    share paths, so inspect pages would 401 on a valid
    tunnel cookie.
    """

    token = "inspect-share-token"
    app = _jwt_app_public_session("tok-sess-inspect")
    _seed_tunnel_tokens(app, "tok-sess-inspect", share_token=token, control_token="ct", share_page="inspect")
    with TestClient(app) as c:
        c.cookies.set("uterm_tunnel_tok-sess-inspect", token)
        r = c.get("/app/inspect/tok-sess-inspect")
    assert r.status_code == 200
    assert '"page_kind": "inspect"' in r.text


def test_tunnel_invite_sets_httponly_cookie() -> None:
    """The one-time invite bootstrap persists an HttpOnly tunnel cookie."""
    from provide.uterm.server.tunnel_invites import issue_tunnel_invites

    token = "share-token-cookie-xyz"
    app = _jwt_app_public_session("cookie-sess")
    _seed_tunnel_tokens(app, "cookie-sess", share_token=token, control_token="ct")
    share_invite, _control_invite = issue_tunnel_invites(
        app.state.uterm_tunnel_invites,
        session_id="cookie-sess",
        share_token=token,
        control_token="ct",
        tunnel_expires_at=time.time() + 300,
        issued_ip=None,
        now=time.time(),
    )
    with TestClient(app) as c:
        r = c.get(f"/s/cookie-sess?invite={share_invite}", follow_redirects=False)
    assert r.status_code == 302
    location = r.headers.get("location", "")
    assert location.endswith("/app/session/cookie-sess")
    assert "invite=" not in location
    assert "token=" not in location
    cookies = r.headers.get_list("set-cookie")
    matches = [c for c in cookies if c.startswith("uterm_tunnel_cookie-sess=")]
    assert matches, f"expected uterm_tunnel_cookie-sess cookie, got: {cookies}"
    assert "HttpOnly" in matches[0]
    assert token in matches[0]


def _issue_share_invite(app: object, session_id: str, *, token: str = "share-token-xyz") -> str:  # noqa: S107 — test fixture token
    from provide.uterm.server.tunnel_invites import issue_tunnel_invites

    _seed_tunnel_tokens(app, session_id, share_token=token, control_token="ct")
    share_invite, _control = issue_tunnel_invites(
        app.state.uterm_tunnel_invites,  # type: ignore[attr-defined]
        session_id=session_id,
        share_token=token,
        control_token="ct",
        tunnel_expires_at=time.time() + 300,
        issued_ip=None,
        now=time.time(),
    )
    return share_invite


def test_share_cookie_not_secure_ignores_spoofed_forwarded_proto() -> None:
    """A spoofed X-Forwarded-Proto: https must NOT make the share cookie Secure.

    When tunnel.cookie_secure is False the cookie's Secure flag must come from
    config alone — an untrusted peer setting X-Forwarded-Proto cannot flip it.
    """
    app = _jwt_app_public_session("spoof-sess")
    app.state.uterm_config.tunnel.cookie_secure = False  # type: ignore[attr-defined]
    invite = _issue_share_invite(app, "spoof-sess")
    with TestClient(app) as c:
        r = c.get(
            f"/s/spoof-sess?invite={invite}",
            headers={"X-Forwarded-Proto": "https"},
            follow_redirects=False,
        )
    assert r.status_code == 302
    matches = [h for h in r.headers.get_list("set-cookie") if h.startswith("uterm_tunnel_spoof-sess=")]
    assert matches, f"expected tunnel cookie, got: {r.headers.get_list('set-cookie')}"
    assert "Secure" not in matches[0], f"cookie must not be Secure when cookie_secure=False: {matches[0]}"


def test_share_cookie_secure_from_config_flag() -> None:
    """With tunnel.cookie_secure True the cookie is Secure regardless of the request scheme."""
    app = _jwt_app_public_session("secure-sess")
    app.state.uterm_config.tunnel.cookie_secure = True  # type: ignore[attr-defined]
    invite = _issue_share_invite(app, "secure-sess")
    with TestClient(app) as c:
        # No X-Forwarded-Proto header at all; secure must still be set from config.
        r = c.get(f"/s/secure-sess?invite={invite}", follow_redirects=False)
    assert r.status_code == 302
    matches = [h for h in r.headers.get_list("set-cookie") if h.startswith("uterm_tunnel_secure-sess=")]
    assert matches, f"expected tunnel cookie, got: {r.headers.get_list('set-cookie')}"
    assert "Secure" in matches[0], f"cookie must be Secure when cookie_secure=True: {matches[0]}"


def test_cdn_sri_emitted_when_configured() -> None:
    """When xterm_cdn_integrity is set, the <script> tag must include integrity=."""
    from provide.uterm.server import create_server_app, default_server_config

    config = default_server_config()
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "test-bearer-token-32-chars-long-x"
    config.ui.xterm_cdn_integrity = "sha384-xtermhash"
    config.ui.fitaddon_cdn_integrity = "sha384-fitaddonhash"
    app = create_server_app(config)
    with TestClient(app) as c:
        r = c.get("/app/")
    assert r.status_code == 200
    assert "integrity='sha384-xtermhash'" in r.text
    assert "integrity='sha384-fitaddonhash'" in r.text
    assert "crossorigin='anonymous'" in r.text


def test_cdn_sri_omitted_by_default() -> None:
    """Without configured integrity, the CDN <script> tags have no integrity= attr."""
    from provide.uterm.server import create_server_app, default_server_config

    config = default_server_config()
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "test-bearer-token-32-chars-long-x"
    app = create_server_app(config)
    with TestClient(app) as c:
        r = c.get("/app/")
    assert r.status_code == 200
    assert "integrity=" not in r.text


# ── replay_view ──────────────────────────────────────────────────────────────


def test_replay_view_404_unknown(client: TestClient) -> None:
    r = client.get("/app/replay/no-such-session")
    assert r.status_code == 404


def test_replay_view_403_insufficient_privileges() -> None:
    app = _jwt_app_with_operator_session("priv-rep")
    headers = {"Authorization": f"Bearer {_make_token(sub='viewer', roles=['viewer'])}"}
    with TestClient(app, headers=headers) as c:
        r = c.get("/app/replay/priv-rep")
    assert r.status_code == 403


def test_replay_view_200_sets_cookies_and_fitaddon(client: TestClient) -> None:
    r = client.get("/app/replay/test-sess")
    assert r.status_code == 200
    assert "addon-fit.js" in r.text
    assert "xterm.js" in r.text
    assert '"page_kind": "replay"' in r.text
    cookies = ",".join(r.headers.get_list("set-cookie"))
    assert "uterm_surface=operator" in cookies


# ── connect_view ─────────────────────────────────────────────────────────────


def test_connect_view_200_includes_fitaddon(client: TestClient) -> None:
    r = client.get("/app/connect")
    assert r.status_code == 200
    assert "addon-fit.js" in r.text
    assert '"page_kind": "connect"' in r.text


# ── token_cookie on page requests ────────────────────────────────────────────


def _jwt_app_public_session(session_id: str, app_path: str = "/app"):  # type: ignore[return]
    cfg = default_server_config()
    cfg.ui.app_path = app_path
    cfg.auth = AuthConfig(
        mode="jwt",
        jwt_public_key_pem=_TEST_KEY,
        jwt_algorithms=["HS256"],
        jwt_issuer="provide-uterm",
        jwt_audience="provide-uterm-server",
        worker_bearer_token=_make_token(sub="worker", roles=["admin"]),
    )
    cfg.sessions = [
        SessionDefinition(
            session_id=session_id,
            display_name="Public Session",
            connector_type="shell",
            visibility="public",
        )
    ]
    return create_server_app(cfg)


def test_jwt_page_sets_token_cookie_when_bearer_present() -> None:
    """JWT mode + Bearer header on page request → response has token_cookie set."""
    token = _make_token(sub="user1", roles=["admin"])
    app = _jwt_app_public_session("tok-sess")
    with TestClient(app, headers={"Authorization": f"Bearer {token}"}) as c:
        r = c.get("/app/session/tok-sess")
    assert r.status_code == 200
    set_cookies = ",".join(r.headers.get_list("set-cookie"))
    assert "uterm_token=" in set_cookies


def test_dev_mode_page_does_not_set_token_cookie() -> None:
    """Dev mode + Bearer header on page request → token_cookie NOT set."""
    token = _make_token(sub="user1", roles=["admin"])
    app = _make_app_with_session("public")
    with TestClient(app, headers={"Authorization": f"Bearer {token}"}) as c:
        r = c.get("/app/session/test-sess")
    assert r.status_code == 200
    set_cookies = ",".join(r.headers.get_list("set-cookie"))
    assert "uterm_token=" not in set_cookies


def test_jwt_page_no_bearer_does_not_set_token_cookie() -> None:
    """JWT mode + no Bearer header on page request → token_cookie NOT set."""
    token = _make_token(sub="user1", roles=["admin"])
    app = _jwt_app_public_session("tok-sess2")
    # Seed the token_cookie directly so the page auth succeeds without Bearer
    with TestClient(app) as c:
        c.headers.pop("Authorization", None)
        c.cookies.set("uterm_token", token)
        r = c.get("/app/session/tok-sess2")
    assert r.status_code == 200
    set_cookies = ",".join(r.headers.get_list("set-cookie"))
    assert "uterm_token=" not in set_cookies


def test_jwt_page_sets_principal_cookie_value() -> None:
    """principal_cookie must carry the actual subject, not None."""
    token = _make_token(sub="alice", roles=["admin"])
    app = _jwt_app_public_session("pcv-sess")
    with TestClient(app, headers={"Authorization": f"Bearer {token}"}) as c:
        r = c.get("/app/")
    assert r.status_code == 200
    set_cookies = ",".join(r.headers.get_list("set-cookie"))
    assert "uterm_principal=alice" in set_cookies


def test_page_cookies_have_secure_flag_over_https() -> None:
    """Cookies must carry the Secure attribute when X-Forwarded-Proto: https."""
    token = _make_token(sub="user1", roles=["admin"])
    app = _jwt_app_public_session("https-sess")
    with TestClient(app) as c:
        # X-Forwarded-Proto: https triggers _is_secure_request → secure=True
        r = c.get(
            "/app/",
            headers={"Authorization": f"Bearer {token}", "X-Forwarded-Proto": "https"},
        )
    assert r.status_code == 200
    # Every Set-Cookie header must have the Secure attribute
    for cookie_header in r.headers.get_list("set-cookie"):
        assert "Secure" in cookie_header, f"missing Secure on: {cookie_header}"


def test_token_cookie_has_secure_flag_over_https() -> None:
    """token_cookie must also carry Secure when the request is over HTTPS."""
    token = _make_token(sub="user1", roles=["admin"])
    app = _jwt_app_public_session("https-tok-sess")
    with TestClient(app) as c:
        r = c.get(
            "/app/session/https-tok-sess",
            headers={"Authorization": f"Bearer {token}", "X-Forwarded-Proto": "https"},
        )
    assert r.status_code == 200
    token_cookie_headers = [h for h in r.headers.get_list("set-cookie") if "uterm_token=" in h]
    assert token_cookie_headers, "uterm_token cookie not set"
    assert "Secure" in token_cookie_headers[0]


def test_set_page_cookies_skips_token_for_anonymous() -> None:
    """_set_page_cookies must not write token_cookie when principal is anonymous."""
    from fastapi.responses import HTMLResponse
    from starlette.requests import Request

    from provide.uterm.server.routes.pages import _set_page_cookies

    cfg = default_server_config()
    cfg.auth = AuthConfig(
        mode="jwt",
        jwt_public_key_pem=_TEST_KEY,
        jwt_algorithms=["HS256"],
        jwt_issuer="provide-uterm",
        jwt_audience="provide-uterm-server",
        worker_bearer_token=_make_token(sub="worker", roles=["admin"]),
    )
    scope = {
        "type": "http",
        "method": "GET",
        "path": "/",
        "headers": [
            (b"authorization", f"Bearer {_make_token(sub='x')}".encode()),
        ],
        "query_string": b"",
    }
    req = Request(scope)
    resp = HTMLResponse("ok")
    # Call with principal_name="anonymous" — must NOT set token_cookie
    _set_page_cookies(resp, req, cfg, "anonymous", "operator", secure=False)
    set_cookies = b",".join(v for k, v in resp.raw_headers if k == b"set-cookie")
    assert b"uterm_token=" not in set_cookies.lower()
    assert b"uterm_principal=anonymous" in set_cookies


def test_jwt_token_cookie_enables_subsequent_api_call() -> None:
    """Full browser flow: page request → token_cookie → API call without Bearer → 200."""
    token = _make_token(sub="user1", roles=["admin"])
    app = _jwt_app_public_session("flow-sess")
    with TestClient(app) as c:
        c.headers.pop("Authorization", None)
        # Step 1: page request with Bearer header
        r1 = c.get("/app/", headers={"Authorization": f"Bearer {token}"})
        assert r1.status_code == 200
        # token_cookie must be set
        set_cookies = ",".join(r1.headers.get_list("set-cookie"))
        assert "uterm_token=" in set_cookies
        # TestClient automatically stores cookies from Set-Cookie headers
        # Step 2: API call without Authorization header
        r2 = c.get("/api/sessions")
        assert r2.status_code == 200
