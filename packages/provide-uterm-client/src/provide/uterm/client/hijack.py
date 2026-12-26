#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Async REST client for the provide-uterm hijack control plane.

Wraps :mod:`httpx2.AsyncClient` to provide typed methods for every hijack
and session endpoint.  Returns ``tuple[bool, dict]`` from each call —
matching the agent ``_manager_request()`` convention for zero-effort
migration.

Usage::

    async with HijackClient("http://localhost:8780") as c:
        ok, data = await c.acquire("worker-1", owner="agent")
        if ok:
            ok, snap = await c.snapshot("worker-1", data["hijack_id"])
"""

from __future__ import annotations

import re
from typing import TYPE_CHECKING, Any

import httpx2
from provide.telemetry import get_logger

if TYPE_CHECKING:
    from types import TracebackType

log = get_logger(__name__)

# A single safe URL path segment: no ``/`` (route forging) and no ``.``/``..``
# dot-segments (path traversal). Caller/LLM-supplied ids are interpolated into
# request paths, so an unvalidated id like ``../../api/keys`` would let httpx2
# resolve the URL to a *different* server route, escaping the per-method authz
# model. Allow dotted ids (e.g. ``session.1``) but reject the bare traversal
# segments.
_ID_RE = re.compile(r"[A-Za-z0-9._-]+")


def _safe_id(value: str, kind: str = "id") -> str:
    """Return *value* if it is a single safe path segment, else raise.

    Prevents request-path injection / route forging from caller-supplied ids.
    """
    if not value or value in (".", "..") or not _ID_RE.fullmatch(value):
        raise ValueError(f"invalid {kind}: {value!r}")
    return value


def _sanitize(data: Any) -> Any:
    """Deeply strip sensitive keys and truncate long strings/lists."""
    if isinstance(data, dict):
        return {
            k: (
                "***"
                if any(s in k.lower() for s in ("token", "secret", "password", "key", "auth", "session_id"))
                else _sanitize(v)
            )
            for k, v in data.items()
        }
    if isinstance(data, list):
        if len(data) > 10:
            return [_sanitize(x) for x in data[:10]] + ["..."]
        return [_sanitize(x) for x in data]
    if isinstance(data, str) and len(data) > 500:
        return f"{data[:500]}..."
    return data


class HijackClient:
    """Async REST client for the provide-uterm hijack + session API.

    Parameters
    ----------
    base_url:
        Root URL of the provide-uterm server (e.g. ``http://localhost:8780``).
    entity_prefix:
        Path prefix for worker endpoints.  ``"/worker"`` for provide-uterm,
        ``"/agent"`` for agent compatibility.
    timeout:
        Default request timeout in seconds.
    headers:
        Extra headers sent with every request (e.g. auth tokens).
    """

    def __init__(
        self,
        base_url: str,
        *,
        entity_prefix: str = "/worker",
        timeout: float = 20.0,
        headers: dict[str, str] | None = None,
        transport: httpx2.AsyncBaseTransport | None = None,
    ) -> None:
        self._base_url = base_url.rstrip("/")
        self._entity_prefix = entity_prefix.rstrip("/")
        self._timeout = timeout
        self._extra_headers = headers or {}
        self._transport = transport
        self._client: httpx2.AsyncClient | None = None
        self._owns_client = True

    # -- context manager -----------------------------------------------------

    def _make_client(self) -> httpx2.AsyncClient:
        kw: dict[str, Any] = {
            "base_url": self._base_url,
            "headers": self._extra_headers,
            "timeout": httpx2.Timeout(self._timeout),
        }
        if self._transport is not None:
            kw["transport"] = self._transport
        return httpx2.AsyncClient(**kw)

    async def __aenter__(self) -> HijackClient:
        self._client = self._make_client()
        self._owns_client = True
        return self

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc_val: BaseException | None,
        exc_tb: TracebackType | None,
    ) -> None:
        if self._client and self._owns_client:
            await self._client.aclose()
            self._client = None

    # -- internal transport ---------------------------------------------------

    def _get_client(self) -> httpx2.AsyncClient:
        if self._client is not None:
            return self._client
        # Lazy single-request client (caller did not use ``async with``).
        self._client = self._make_client()
        self._owns_client = True
        return self._client

    async def _request(
        self,
        method: str,
        path: str,
        *,
        json: dict[str, Any] | None = None,
        params: dict[str, Any] | None = None,
        timeout: float | None = None,
    ) -> tuple[bool, Any]:
        """Issue an HTTP request and return ``(ok, body_or_error)``."""
        client = self._get_client()
        kw: dict[str, Any] = {"json": json, "params": params}
        if timeout is not None:
            kw["timeout"] = httpx2.Timeout(timeout)
        try:
            r = await client.request(method, path, **kw)
        except httpx2.HTTPError as exc:
            msg = str(exc)
            if isinstance(
                exc, httpx2.HTTPStatusError
            ):  # pragma: no cover — defensive; we don't call raise_for_status()
                try:
                    body = exc.response.json()
                    msg += f" - body: {_sanitize(body)}"
                except Exception:
                    msg += f" - body: {_sanitize(exc.response.text)}"
            log.warning("HijackClient %s %s failed: %s", method, path, msg)
            return False, {"error": str(exc)}

        if 300 <= r.status_code < 400:
            # Not followed, and what it says is not handed on: it names where
            # to go instead, and that is not the server's to choose.
            refusal = f"redirect refused: HTTP {r.status_code}"
            log.warning("HijackClient %s %s failed: %s", method, path, refusal)
            return False, {"error": refusal}

        try:
            body = r.json()
        except Exception:
            body = {"raw": r.text}

        if r.is_success:
            return True, body

        log.warning(
            "HijackClient %s %s failed (status %d): %s",
            method,
            path,
            r.status_code,
            _sanitize(body),
        )
        return False, body

    # -- worker path helpers --------------------------------------------------

    def _wp(self, worker_id: str) -> str:
        return f"{self._entity_prefix}/{_safe_id(worker_id, 'worker_id')}"

    def _hp(self, worker_id: str, hijack_id: str) -> str:
        return f"{self._entity_prefix}/{_safe_id(worker_id, 'worker_id')}/hijack/{_safe_id(hijack_id, 'hijack_id')}"

    def _sp(self, session_id: str) -> str:
        return f"/api/sessions/{_safe_id(session_id, 'session_id')}"

    # -- hijack lifecycle -----------------------------------------------------

    async def acquire(
        self,
        worker_id: str,
        *,
        owner: str = "operator",
        lease_s: int = 90,
    ) -> tuple[bool, dict[str, Any]]:
        """Acquire a lease-based hijack session."""
        return await self._request(
            "POST",
            f"{self._wp(worker_id)}/hijack/acquire",
            json={"owner": owner, "lease_s": lease_s},
        )

    async def heartbeat(
        self,
        worker_id: str,
        hijack_id: str,
        *,
        lease_s: int = 90,
    ) -> tuple[bool, dict[str, Any]]:
        """Extend a hijack lease."""
        return await self._request(
            "POST",
            f"{self._hp(worker_id, hijack_id)}/heartbeat",
            json={"lease_s": lease_s},
        )

    async def send(
        self,
        worker_id: str,
        hijack_id: str,
        *,
        keys: str,
        expect_prompt_id: str | None = None,
        expect_regex: str | None = None,
        timeout_ms: int = 2000,
        poll_interval_ms: int = 120,
    ) -> tuple[bool, dict[str, Any]]:
        """Send input to a hijacked worker; true once it is typed.

        A server with an input policy may accept keys and not type them. That
        is not a success, and its body says which it is: ``status`` is
        ``"approval_required"`` for a command held until somebody approves it
        (with ``request_id`` and ``expires_at``), and ``"buffered"`` for a line
        that is kept until a later send ends it.
        """
        body: dict[str, Any] = {
            "keys": keys,
            "timeout_ms": timeout_ms,
            "poll_interval_ms": poll_interval_ms,
        }
        if expect_prompt_id is not None:
            body["expect_prompt_id"] = expect_prompt_id
        if expect_regex is not None:
            body["expect_regex"] = expect_regex
        accepted, answer = await self._request(
            "POST",
            f"{self._hp(worker_id, hijack_id)}/send",
            json=body,
        )
        typed = not (isinstance(answer, dict) and answer.get("ok") is False)
        return accepted and typed, answer

    async def step(
        self,
        worker_id: str,
        hijack_id: str,
    ) -> tuple[bool, dict[str, Any]]:
        """Single-step a hijacked worker loop."""
        return await self._request(
            "POST",
            f"{self._hp(worker_id, hijack_id)}/step",
        )

    async def release(
        self,
        worker_id: str,
        hijack_id: str,
    ) -> tuple[bool, dict[str, Any]]:
        """Release hijack session and resume worker automation."""
        return await self._request(
            "POST",
            f"{self._hp(worker_id, hijack_id)}/release",
        )

    async def snapshot(
        self,
        worker_id: str,
        hijack_id: str,
        *,
        wait_ms: int = 1500,
    ) -> tuple[bool, dict[str, Any]]:
        """Read terminal snapshot from an active hijack session."""
        return await self._request(
            "GET",
            f"{self._hp(worker_id, hijack_id)}/snapshot",
            params={"wait_ms": wait_ms},
        )

    async def events(
        self,
        worker_id: str,
        hijack_id: str,
        *,
        after_seq: int = 0,
        limit: int = 200,
    ) -> tuple[bool, dict[str, Any]]:
        """Read events from an active hijack session."""
        return await self._request(
            "GET",
            f"{self._hp(worker_id, hijack_id)}/events",
            params={"after_seq": after_seq, "limit": limit},
        )

    # -- GUI lifecycle --------------------------------------------------------

    async def gui_screenshot(
        self,
        worker_id: str,
        hijack_id: str,
    ) -> tuple[bool, dict[str, Any]]:
        """Read a GUI screenshot from an active hijack session."""
        return await self._request(
            "GET",
            f"{self._hp(worker_id, hijack_id)}/gui/screenshot",
        )

    async def gui_click(
        self,
        worker_id: str,
        hijack_id: str,
        x: int,
        y: int,
        button: str = "left",
    ) -> tuple[bool, dict[str, Any]]:
        """Send a GUI click event."""
        return await self._request(
            "POST",
            f"{self._hp(worker_id, hijack_id)}/gui/click",
            json={"x": x, "y": y, "button": button},
        )

    async def gui_type(
        self,
        worker_id: str,
        hijack_id: str,
        text: str,
    ) -> tuple[bool, dict[str, Any]]:
        """Send GUI text typing."""
        return await self._request(
            "POST",
            f"{self._hp(worker_id, hijack_id)}/gui/type",
            json={"text": text},
        )

    async def gui_key(
        self,
        worker_id: str,
        hijack_id: str,
        key_name: str,
    ) -> tuple[bool, dict[str, Any]]:
        """Send GUI key event."""
        return await self._request(
            "POST",
            f"{self._hp(worker_id, hijack_id)}/gui/key",
            json={"key_name": key_name},
        )

    async def gui_drag(
        self,
        worker_id: str,
        hijack_id: str,
        start_x: int,
        start_y: int,
        end_x: int,
        end_y: int,
    ) -> tuple[bool, dict[str, Any]]:
        """Send a GUI drag event."""
        return await self._request(
            "POST",
            f"{self._hp(worker_id, hijack_id)}/gui/drag",
            json={"start_x": start_x, "start_y": start_y, "end_x": end_x, "end_y": end_y},
        )

    # -- worker control -------------------------------------------------------

    async def set_input_mode(
        self,
        worker_id: str,
        mode: str,
    ) -> tuple[bool, dict[str, Any]]:
        """Set input mode (``"hijack"`` or ``"open"``)."""
        return await self._request(
            "POST",
            f"{self._wp(worker_id)}/input_mode",
            json={"input_mode": mode},
        )

    async def disconnect_worker(
        self,
        worker_id: str,
    ) -> tuple[bool, dict[str, Any]]:
        """Disconnect the worker WebSocket."""
        return await self._request(
            "POST",
            f"{self._wp(worker_id)}/disconnect_worker",
        )

    # -- session API (/api prefix) --------------------------------------------

    async def health(self) -> tuple[bool, dict[str, Any]]:
        """Health check."""
        return await self._request("GET", "/api/health")

    async def list_sessions(self) -> tuple[bool, Any]:
        """List all sessions."""
        return await self._request("GET", "/api/sessions")

    async def get_session(self, session_id: str) -> tuple[bool, dict[str, Any]]:
        """Get a single session's status."""
        return await self._request("GET", self._sp(session_id))

    async def session_snapshot(self, session_id: str) -> tuple[bool, Any]:
        """Get terminal snapshot for a session."""
        return await self._request("GET", f"{self._sp(session_id)}/snapshot")

    async def list_previous_sessions(self) -> tuple[bool, Any]:
        """List the ended capture sessions this caller may read, newest first.

        ``{"sessions": [...]}``, each with ``id``, ``display_name``, ``owner``,
        ``ended_at``, ``cols`` and ``rows``. A server lists ``sessions.previous``
        in its health ``features`` when it keeps them.
        """
        return await self._request("GET", "/api/previous-sessions")

    async def get_previous_session(self, session_id: str) -> tuple[bool, Any]:
        """Read one ended capture session: its listing fields, last ``screen`` and ``scrollback``."""
        return await self._request("GET", f"/api/previous-sessions/{_safe_id(session_id, 'session_id')}")

    async def update_previous_session(
        self,
        session_id: str,
        *,
        owner: str | None = None,
        visibility: str | None = None,
    ) -> tuple[bool, Any]:
        """Set an ended capture session's ``owner`` and/or ``visibility``; admins only.

        Only the fields given are sent, so the other keeps its value. Answers
        the session's listing fields, as :meth:`list_previous_sessions` lists
        them. A server lists ``sessions.previous.owner`` in its health
        ``features`` when it takes this.
        """
        payload: dict[str, Any] = {}
        if owner is not None:
            payload["owner"] = owner
        if visibility is not None:
            payload["visibility"] = visibility
        return await self._request(
            "PATCH", f"/api/previous-sessions/{_safe_id(session_id, 'session_id')}", json=payload
        )

    async def session_events(
        self,
        session_id: str,
        *,
        limit: int = 100,
    ) -> tuple[bool, Any]:
        """Get events for a session."""
        return await self._request(
            "GET",
            f"{self._sp(session_id)}/events",
            params={"limit": limit},
        )

    async def watch_session_events(
        self,
        session_id: str,
        *,
        event_types: str | None = None,
        pattern: str | None = None,
        timeout_ms: int = 5000,
        max_events: int = 50,
    ) -> tuple[bool, Any]:
        """Long-poll the session event stream via the watch endpoint.

        The HTTP request timeout is set to ``timeout_ms + 5 s`` to accommodate
        the server-side wait plus network overhead.
        """
        params: dict[str, Any] = {"timeout_ms": timeout_ms, "max_events": max_events}
        if event_types is not None:
            params["event_types"] = event_types
        if pattern is not None:
            params["pattern"] = pattern
        return await self._request(
            "GET",
            f"{self._sp(session_id)}/events/watch",
            params=params,
            timeout=timeout_ms / 1000 + 5.0,
        )

    async def set_session_mode(
        self,
        session_id: str,
        mode: str,
    ) -> tuple[bool, dict[str, Any]]:
        """Set session input mode."""
        return await self._request(
            "POST",
            f"{self._sp(session_id)}/mode",
            json={"input_mode": mode},
        )

    async def connect_session(self, session_id: str) -> tuple[bool, dict[str, Any]]:
        """Start/connect a session."""
        return await self._request("POST", f"{self._sp(session_id)}/connect")

    async def disconnect_session(self, session_id: str) -> tuple[bool, dict[str, Any]]:
        """Stop/disconnect a session."""
        return await self._request("POST", f"{self._sp(session_id)}/disconnect")

    async def quick_connect(
        self,
        connector_type: str,
        *,
        display_name: str | None = None,
        **connector_config: Any,
    ) -> tuple[bool, dict[str, Any]]:
        """Create an ephemeral session via quick-connect."""
        body: dict[str, Any] = {"connector_type": connector_type}
        if display_name is not None:
            body["display_name"] = display_name
        body.update(connector_config)
        return await self._request("POST", "/api/connect", json=body)

    async def post(self, path: str, *, json: dict[str, Any] | None = None) -> tuple[bool, Any]:
        """Generic POST helper for API paths not covered by a dedicated method."""
        return await self._request("POST", path, json=json)
