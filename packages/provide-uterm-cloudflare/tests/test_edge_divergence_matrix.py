#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Edge-only regression tests for ``docs/cloudflare-divergence-matrix.md``.

Every test in this module pins exactly one row of that table.  If a shared
protocol change alters edge-runtime behavior, one of these tests goes red and
the matrix row must be updated in the same commit.

Nothing here needs ``REAL_CF=1``, a live Worker, or ``pywrangler``: the Durable
Object runtime is driven directly with in-memory SQLite and WebSocket stubs.
"""

from __future__ import annotations

import json
import sqlite3
from pathlib import Path
from types import SimpleNamespace

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Fleet, Registry, bearer, request, signed_in
from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.api.http_routes._dispatch import route_http
from provide.uterm.cloudflare.config import CloudflareConfig
from provide.uterm.cloudflare.do._outbound import leads_inside
from provide.uterm.cloudflare.do.session_runtime import SessionRuntime
from provide.uterm.cloudflare.entry import Default
from provide.uterm.cloudflare.entry.registry import _extract_worker_id

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder

# 32 random-looking characters because the Worker's entropy floor is one of the
# divergences under test here: a shorter or placeholder-shaped literal is
# rejected by config, which is exactly what row 2 asserts.
_VALID_BEARER = "0PqL7nJ2vXsD4hB6yTgWmA9cRfKzE1uY"  # pragma: allowlist secret

_PACKAGE_ROOT = Path(__file__).resolve().parents[1]
_REPO_ROOT = _PACKAGE_ROOT.parents[1]
_LIFECYCLE_CONTRACT = _REPO_ROOT / "spec" / "session_lifecycle_security_scenarios.json"


# ---------------------------------------------------------------------------
# Shared fixtures/stubs (mirrors test_session_runtime_unit_2.py)
# ---------------------------------------------------------------------------


def _make_ctx(worker_id: str = "divergence-worker") -> SimpleNamespace:
    conn = sqlite3.connect(":memory:")
    return SimpleNamespace(
        storage=SimpleNamespace(
            sql=SimpleNamespace(exec=conn.execute),
            setAlarm=lambda ms: None,
        ),
        id=SimpleNamespace(name=worker_id),
        getWebSockets=list,
    )


def _make_env(**extra: object) -> SimpleNamespace:
    env = SimpleNamespace(AUTH_MODE="jwt", **extra)
    env.JWT_JWKS_URL = JWKS_URL
    if not hasattr(env, "WORKER_BEARER_TOKEN"):
        env.WORKER_BEARER_TOKEN = "test-worker-token-padded-to-32xyz"
    return env


def _make_runtime(worker_id: str = "divergence-worker", mode: str = "dev") -> SessionRuntime:
    runtime = SessionRuntime(_make_ctx(worker_id), _make_env())
    runtime.config.jwt.mode = mode
    return runtime


class _AsyncWs:
    """Async-send WebSocket stub with a Cloudflare-style attachment."""

    def __init__(self, attachment: object = None) -> None:
        self._attachment = attachment
        self.sent: list[str] = []

    def deserializeAttachment(self) -> object:  # noqa: N802 - Cloudflare WebSocket API
        return self._attachment

    def serializeAttachment(self, attachment: object) -> None:  # noqa: N802 - Cloudflare WebSocket API
        self._attachment = attachment

    async def send(self, data: str) -> None:
        self.sent.append(data)


class _Req:
    def __init__(self, path: str, *, method: str = "GET") -> None:
        self.url = f"https://example.invalid{path}"
        self.method = method
        self.headers = SimpleNamespace(get=lambda _key, default=None: default)


def _bearer_env(token: str, *, environment: str = "development") -> dict[str, str]:
    return {
        "AUTH_MODE": "jwt",
        "ENVIRONMENT": environment,
        "JWT_JWKS_URL": JWKS_URL,
        "WORKER_BEARER_TOKEN": token,
    }


def _decode_control_frames(messages: list[str]) -> list[dict]:
    decoded: list[dict] = []
    for raw in messages:
        decoder = ControlFrameDecoder()
        events = decoder.feed(raw)
        events.extend(decoder.finish())
        decoded.extend(event.control for event in events if isinstance(event, ControlChunk))
    return decoded


def _body(response: object) -> dict:
    return json.loads(getattr(response, "body", "{}") or "{}")


async def _browser_hello(runtime: SessionRuntime) -> dict:
    ws = _AsyncWs(attachment=f"browser:admin:{runtime.worker_id}")
    await runtime.join(ws, "browser", "admin")  # type: ignore[arg-type]
    hellos = [frame for frame in _decode_control_frames(ws.sent) if frame.get("type") == "hello"]
    assert len(hellos) == 1, ws.sent
    return hellos[0]


def _cf_source_files() -> list[Path]:
    import provide.uterm.cloudflare as cf_pkg

    root = Path(next(iter(cf_pkg.__path__)))
    return sorted(root.rglob("*.py"))


# ---------------------------------------------------------------------------
# Row: Auth modes — the edge accepts ``jwt`` and nothing else
# ---------------------------------------------------------------------------

# Every mode the FastAPI backend still accepts, plus the two it removed. The
# edge must refuse all of them: a Worker has no loopback bind, so the
# proxy-trust and stub-IdP modes have no safe deployment shape there.
_NON_JWT_AUTH_MODES = ("dev_token", "header", "api_key", "webhook", "dev", "none")


@pytest.mark.parametrize("mode", _NON_JWT_AUTH_MODES)
def test_edge_rejects_every_auth_mode_except_jwt(mode: str) -> None:
    """Matrix row "Auth modes": AUTH_MODE != jwt is a hard config failure."""
    with pytest.raises(ValueError, match="AUTH_MODE must be 'jwt'"):
        CloudflareConfig.from_env({**_bearer_env(_VALID_BEARER), "AUTH_MODE": mode})


def test_edge_accepts_jwt_auth_mode_case_insensitively() -> None:
    """The single accepted mode is normalized, so `` JWT `` still loads."""
    config = CloudflareConfig.from_env({**_bearer_env(_VALID_BEARER), "AUTH_MODE": "  JWT "})
    assert config.jwt.mode == "jwt"


def test_edge_defaults_to_jwt_when_auth_mode_is_unset() -> None:
    """An absent AUTH_MODE must not fall back to an open-access mode."""
    env = _bearer_env(_VALID_BEARER)
    del env["AUTH_MODE"]
    assert CloudflareConfig.from_env(env).jwt.mode == "jwt"


# ---------------------------------------------------------------------------
# Row: Worker bearer-token entropy floor is unconditional at the edge
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("environment", ["development", "staging", "production"])
def test_edge_bearer_token_floor_applies_in_every_environment(environment: str) -> None:
    """Matrix row "Bearer floor": no ENVIRONMENT relaxes the 32-char floor.

    The FastAPI backend gates the same floor on a *production-like* deployment
    (``require_jwt_in_production`` or a non-loopback bind). A Worker is always
    internet-facing, so the edge applies it unconditionally.
    """
    with pytest.raises(ValueError, match="at least 32 characters"):
        CloudflareConfig.from_env(_bearer_env("short-token", environment=environment))


@pytest.mark.parametrize("environment", ["development", "production"])
def test_edge_bearer_token_placeholder_rejected_in_every_environment(environment: str) -> None:
    """A long-but-placeholder token is refused regardless of ENVIRONMENT."""
    with pytest.raises(ValueError, match="placeholder"):
        CloudflareConfig.from_env(_bearer_env("replace-me-with-a-real-token-value", environment=environment))


# ---------------------------------------------------------------------------
# Row: hello.hijack_control is "ws" (parity — docs/protocol-matrix.md is stale)
# ---------------------------------------------------------------------------


async def test_edge_hello_advertises_ws_hijack_control() -> None:
    """Matrix row "Hijack control": the edge advertises WS hijack, not REST.

    ``docs/protocol-matrix.md`` claims ``hijack_control=rest`` plus a
    ``use_rest_hijack_api`` refusal. Neither exists in the Worker: all three
    hello emitters send ``ws`` and the WS hijack frames are served. This test
    pins the real behavior so the stale doc row cannot be "fixed" by
    regressing the code to match it.
    """
    hello = await _browser_hello(_make_runtime())

    assert hello["hijack_control"] == "ws"
    assert hello["hijack_step_supported"] is True


def test_edge_never_emits_a_rest_hijack_refusal_code() -> None:
    """No Worker source path produces the documented ``use_rest_hijack_api``."""
    offenders = [path for path in _cf_source_files() if "use_rest_hijack_api" in path.read_text(encoding="utf-8")]
    assert offenders == []


# ---------------------------------------------------------------------------
# Row: hello omits mcp_supported / vnc_supported
# ---------------------------------------------------------------------------


async def test_edge_hello_omits_mcp_and_vnc_capability_flags() -> None:
    """Matrix row "hello capability flags": both keys are absent at the edge.

    The FastAPI backend defaults both to ``True``. The Worker hosts neither an
    MCP server nor an RFB relay, so it omits the keys entirely rather than
    advertising ``false`` — clients must treat "absent" as "unsupported".
    """
    from provide.uterm.server.bridge.frames import make_hello_frame

    hello = await _browser_hello(_make_runtime())

    assert "mcp_supported" not in hello
    assert "vnc_supported" not in hello
    # The FastAPI side of the same row, asserted from the shared builder.
    fastapi_hello = make_hello_frame()
    assert fastapi_hello["mcp_supported"] is True
    assert fastapi_hello["vnc_supported"] is True


# ---------------------------------------------------------------------------
# Row: no VNC / RFB browser relay at the edge
# ---------------------------------------------------------------------------


async def test_edge_has_no_vnc_rfb_relay_route() -> None:
    """Matrix row "VNC relay": the FastAPI ``/gui/vnc`` path has no edge peer."""
    runtime = _make_runtime(worker_id="vnc-worker")

    response = await route_http(
        runtime,
        _Req("/worker/vnc-worker/hijack/lease-1/gui/vnc"),
    )

    assert response.status == 404
    assert _body(response)["error"] == "not_found"


def test_edge_ships_no_rfb_implementation() -> None:
    """No Worker module references the RFB/VNC relay surface at all."""
    offenders = [
        path.name
        for path in _cf_source_files()
        if any(marker in path.read_text(encoding="utf-8") for marker in ("gui/vnc", "RFB", "rfb_"))
    ]
    assert offenders == []


# ---------------------------------------------------------------------------
# Row: /api/health payload is minimal at the edge
# ---------------------------------------------------------------------------

# Keys the FastAPI backend adds and the Worker cannot compute: a Durable Object
# has no process uptime, no cross-session registry, and no control-plane backend
# choice. Nor does it serve the viewer-revoke route, so it advertises no
# ``features`` (in particular not ``viewers.revoke.subject``).
_FASTAPI_ONLY_HEALTH_KEYS = (
    "version",
    "uptime_s",
    "active_sessions",
    "control_plane_backend",
    "ready",
    "status",
    "features",
)


async def test_edge_worker_health_payload_is_minimal() -> None:
    """Matrix row "/api/health": the Worker entrypoint returns 3 keys."""
    from provide.uterm.cloudflare.entry.handlers import _route_request

    config = CloudflareConfig()
    config.jwt.mode = "dev"
    response = await _route_request(_Req("/api/health"), SimpleNamespace(), config)

    payload = _body(response)
    assert response.status == 200
    assert set(payload) == {"ok", "service", "environment"}
    for key in _FASTAPI_ONLY_HEALTH_KEYS:
        assert key not in payload


async def test_edge_durable_object_health_payload_is_minimal() -> None:
    """The Durable Object's own /api/health is smaller still — no environment."""
    response = await route_http(_make_runtime(), _Req("/api/health"))

    payload = _body(response)
    assert response.status == 200
    assert set(payload) == {"ok", "service"}
    for key in _FASTAPI_ONLY_HEALTH_KEYS:
        assert key not in payload


# ---------------------------------------------------------------------------
# Row: the control channel of a tunnel is read in part
# ---------------------------------------------------------------------------


async def test_edge_tunnel_control_channel_sets_no_mode_and_no_screen() -> None:
    """Matrix row "Tunnel transport": the hosted server takes both from the agent."""
    assert _extract_worker_id("/tunnel/tunnel-worker") == "tunnel-worker"

    edge = Edge()
    agent = await edge.join("/tunnel/s1", bearer(WORKER_BEARER))
    before = edge.runtime.input_mode
    other = "open" if before == "hijack" else "hijack"
    for control in ({"type": "open", "input_mode": other}, {"type": "snapshot", "screen": "here"}):
        await edge.runtime.webSocketMessage(agent, b"\0\0" + json.dumps(control).encode())
    assert (edge.runtime.input_mode, edge.runtime.last_snapshot) == (before, None)


def test_edge_tunnel_fragmentation_is_declared_unserved_in_the_shared_contract() -> None:
    """The shared lifecycle contract records the same refusal this row states."""
    contract = json.loads(_LIFECYCLE_CONTRACT.read_text(encoding="utf-8"))
    scenarios = {item["id"]: item for item in contract["scenarios"]}

    tunnel = scenarios["fragmented_tunnel_websocket_message"]["backends"]["cloudflare"]
    assert tunnel == {"status": "unserved", "expected": {"error": "no_tunnel_websocket_route"}}
    # The browser/worker transports are *not* divergent — only the tunnel one.
    for served in ("fragmented_browser_websocket_message", "fragmented_worker_websocket_message"):
        assert scenarios[served]["backends"]["cloudflare"]["status"] == "served"


# ---------------------------------------------------------------------------
# Row: lifecycle capability refusals (browser quota + governance)
# ---------------------------------------------------------------------------


def test_edge_lifecycle_refusals_match_the_shared_contract() -> None:
    """The 501 routes and the contract's ``unsupported`` cells agree.

    ``test_worker_route_defs.py`` asserts the HTTP behavior; this pins the
    contract side so the two cannot drift apart silently.
    """
    contract = json.loads(_LIFECYCLE_CONTRACT.read_text(encoding="utf-8"))
    refusals = {
        item["input"]["operation"]: item["backends"]["cloudflare"]
        for item in contract["scenarios"]
        if item["input"]["operation"] in {"browser_quota", "governed_input"}
    }

    assert set(refusals) == {"browser_quota", "governed_input"}
    for operation, cell in refusals.items():
        assert cell["status"] == "unsupported", operation
        assert cell["expected"]["status_code"] == 501, operation
    assert refusals["browser_quota"]["expected"]["error"] == "per_principal_browser_quota_unsupported"
    assert refusals["governed_input"]["expected"]["error"] == "unsupported_governance"


# ---------------------------------------------------------------------------
# Row: a name that leads inside
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("url", "refused"),
    [
        ("http://inside.example/", False),
        ("http://10.0.0.5/", True),
        ("http://intranet/", True),
        ("http://metadata.google.internal/", True),
    ],
)
def test_edge_does_not_know_where_a_name_leads(url: str, refused: bool) -> None:
    """Matrix row "A name that leads inside": a Worker cannot resolve one."""
    assert leads_inside(url) is refused


# ---------------------------------------------------------------------------
# Row: a session is not created here
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("role", ["admin", "viewer"])
async def test_edge_refuses_to_create_a_session(role: str) -> None:
    """It answered 200 with the list of sessions, which a client took for the new one."""
    registry = Registry()
    env = SimpleNamespace(
        AUTH_MODE="jwt", JWT_JWKS_URL=JWKS_URL, WORKER_BEARER_TOKEN=_VALID_BEARER, SESSION_REGISTRY=registry
    )
    body = {"session_id": "s1", "connector_type": "ssh"}
    response = await Default(None, env).fetch(
        request("/api/sessions", method="POST", body=body, headers=signed_in(role))
    )
    assert (response.status, json.loads(response.body)) == (
        501,
        {"error": "session_create_unsupported", "supported": False},
    )
    assert registry.data == {}


# ---------------------------------------------------------------------------
# Rows: a shell, the pages and the terminal of a session, by tenant
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(("tenant", "status"), [(None, 200), ("acme", 403)])
async def test_edge_has_a_shell_for_an_admin_of_everything_only(tenant: str | None, status: int) -> None:
    answer = await Fleet().ask("/api/connect", signed_in("admin", "ann", tenant), "POST", {"connector_type": "ushell"})
    assert answer.status == status


async def test_edge_has_the_same_page_for_every_session_id(monkeypatch: pytest.MonkeyPatch) -> None:
    """It asks no object, and tells nobody whether there is such a session."""
    monkeypatch.setattr("provide.uterm.cloudflare.entry.handlers._spa_response", lambda _kind, **about: about)
    fleet = Fleet()
    fleet.registry.say("theirs", tenant_id="globex", visibility="private")
    pages = [await fleet.ask(f"/app/session/{name}", signed_in("viewer", "bob", "acme")) for name in ("theirs", "none")]
    assert pages[0] == {**pages[1], "session_id": "theirs"}
    assert fleet.objects == {}


async def test_edge_refuses_a_terminal_before_it_opens() -> None:
    registry = Registry({"s1": {"session_id": "s1", "owner": "ann", "tenant_id": "acme", "visibility": "private"}})
    edge = Edge(registry=registry)
    for tenant, status in (("globex", 404), ("acme", 403)):
        assert (await edge.knock("/ws/browser/s1/term", signed_in("viewer", "bob", tenant)))[0] == status
    assert edge.sockets == []


@pytest.mark.parametrize(
    ("method", "path"),
    [
        ("POST", "/api/gateway/key"),
        ("GET", "/api/gateway/sessions"),
        ("GET", "/api/ssh-keys"),
        ("POST", "/api/ssh-keys"),
        ("DELETE", "/api/ssh-keys/SHA256:abc"),
        ("GET", "/app/ssh-keys"),
    ],
)
async def test_edge_has_no_login_through_an_ssh_gateway(method: str, path: str) -> None:
    """Matrix row 24: whatever the caller shows, it is a path that there is not."""
    nowhere = "/app/no-such-page" if path.startswith("/app/") else "/api/no-such-thing"
    for who in ({}, signed_in("admin"), {"Authorization": "UtermGateway x.y.z"}):
        fleet = Fleet()
        body = {} if method == "POST" else None
        answers = [await fleet.ask(asked, who, method, body) for asked in (path, nowhere)]
        assert [(answer.status, _body(answer)) for answer in answers] == [
            (404, {"error": "not_found", "path": asked}) for asked in (path, nowhere)
        ]
        assert fleet.objects == {}
