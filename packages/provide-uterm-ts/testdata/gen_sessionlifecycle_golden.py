#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the session runtime's lifecycle.

What a Durable Object does when a socket opens, closes or fails. The plumbing
is Cloudflare's; the decisions are not, and three of them matter:

* **What a browser is told on connect.** The hello frame carries
  ``can_hijack``, and it is the *JWT-resolved* role that decides it — not what
  the browser asked for. A port that read the requested role would show hijack
  controls to a viewer.
* **That all of it happens while the upgrade is answered.** workerd calls
  nothing when a socket of a Durable Object opens. A port that waits for that
  tells a browser no more than hello, and nobody of a worker.
* **What a disconnect leaves behind.** A browser that held the hijack has its
  resume token marked so it can reclaim ownership on reconnect — without the
  mark a reconnecting admin comes back a plain viewer with every keystroke
  fenced — and the release is broadcast so every other viewer's controls
  update; a worker leaving moves the session to ``stopped`` on a clean close
  and ``error`` on a failure. A deleted session is told nothing, though the
  token is still marked and the registry still corrected.

The real handlers are driven here, not transcribed: the mixin reads everything
it needs off ``self``, so a recording stub standing in for the Durable Object
is enough to make it run, and what is recorded is what it actually did.

# uv-package: provide-uterm-cloudflare

Usage (from the repository root)::

    uv run --package provide-uterm-cloudflare python \\
        packages/provide-uterm-ts/testdata/gen_sessionlifecycle_golden.py
"""

from __future__ import annotations

import asyncio
import contextlib
import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

from provide.uterm.cloudflare.do.session_runtime import io as session_io
from provide.uterm.cloudflare.do.session_runtime import lifecycle
from provide.uterm.cloudflare.turns import Turns

OUT = Path(__file__).resolve().parent / "sessionlifecycle_golden.json"

FIXED_TS = 1_700_000_000.0
RESUME_TOKEN = "recorded-resume-token"  # noqa: S105 — a fixed stand-in, not a credential
WS_ID = "ws-1"
WORKER_ID = "w1"
HIJACK_ID = "h1"


class FakeSocket:
    """A socket that records only that it was closed."""

    def __init__(self) -> None:
        self.closed: list[tuple[int, str]] = []

    def close(self, code: int, reason: str) -> None:
        self.closed.append((code, reason))


class RecordingRuntime:
    """Everything ``_LifecycleMixin`` reads off ``self``, and nothing else.

    Every effect is appended to :attr:`actions` in the order it happened, so
    the corpus records the sequence and not merely the end state.
    """

    def __init__(self, case: dict[str, Any]) -> None:
        self.actions: list[dict[str, Any]] = []
        self._case = case
        # Set while the real ``remove_browser_socket`` runs. Its own socket
        # bookkeeping is the same work the port models as the single
        # ``remove_browser_socket`` action, so recording those calls again
        # would double-count them; what is recorded from inside it is only
        # what outlives the call — the resume token it marks.
        self._inside_remove_browser = False
        self._role = case.get("role", "browser")
        self._deleted_at = 1.0 if case.get("deleted") else None
        self.worker_id = WORKER_ID
        self.worker_ws = None
        self.env = object()
        self.turns = Turns(self)
        self.input_mode = case.get("input_mode", "open")
        self.meta = {"presence": case.get("presence", False)}
        self.lifecycle_state = "starting"
        self.browser_sockets: dict[str, Any] = {}
        self.raw_sockets: dict[str, Any] = {}
        self.last_snapshot = {"type": "snapshot", "screen": "the screen"} if case.get("has_snapshot", True) else None
        self.browser_resume_tokens = {WS_ID: RESUME_TOKEN} if case.get("has_resume_token") else {}
        self.browser_hijack_owner = {WS_ID: HIJACK_ID} if case.get("held_hijack") else {}
        self.config = _Config(case.get("resume_on", True))
        self.store = _Store(self.actions)
        self.hijack = _Hijack(HIJACK_ID if case.get("held_hijack") else None)
        self._ushell = None
        self._worker_generation = None
        self._ended_sockets: set[str] = set()

    # ── the accessors the mixin calls ────────────────────────────────────
    def ws_key(self, _ws: Any) -> str:
        return WS_ID

    def wake_for(self, _visitor: Any) -> None:
        """When a right ends is told by the corpus ``withdrawn``. Nobody's does here."""

    def _socket_role(self, _ws: Any) -> str:
        return self._role

    def _socket_browser_role(self, _ws: Any) -> str:
        return self._case.get("browser_role", "viewer")

    def _socket_worker_id(self, _ws: Any) -> str:
        return WORKER_ID

    # ── the effects ──────────────────────────────────────────────────────
    def _restore_worker_id_from_socket(self, _ws: Any) -> None:
        # Identity restore is invisible bookkeeping; recording it would put a
        # noise row in front of every event.
        pass

    def _register_socket(self, _ws: Any, role: str) -> None:
        self.actions.append({"kind": "register_socket", "role": role})

    def _restore_browser_identity(self, _ws: Any) -> None:
        if self._inside_remove_browser:
            return
        self.actions.append({"kind": "restore_browser_identity"})

    def _set_browser_ownership_attachment(self, _ws: Any, _hijack_id: Any) -> None:
        pass

    def input_delivery_guard(self) -> Any:
        return contextlib.nullcontext()

    def clear_lease(self) -> None:
        # Persisting the released lease is the store's business; the port
        # models the removal and the release together as one action.
        pass

    async def push_worker_control(self, _op: str, **_kwargs: Any) -> None:
        pass

    async def _apply_flow_control(self) -> None:
        # Decided by the flow controller, which has a corpus of its own.
        pass

    async def tell_worker_flow(self) -> None:
        self.actions.append({"kind": "tell_worker_flow"})

    def _attach(self, _ws: Any, _role: str, _browser_role: str, _resume_token: Any, _visitor: Any, **_: Any) -> None:
        # What is written on the socket is the socket corpus's business.
        pass

    def _attachment_data(self, _ws: Any) -> dict[str, str]:
        # Nor is the start of a character that waits there: see the frame corpus.
        return {}

    async def _join_worker(self, ws: Any, browser_role: str, visitor: Any, *, is_tunnel: bool) -> bool:
        return await lifecycle._LifecycleMixin._join_worker(self, ws, browser_role, visitor, is_tunnel=is_tunnel)

    async def _leave(self, ws: Any, state: str) -> None:
        await lifecycle._LifecycleMixin._leave(self, ws, state)

    async def _part_with(self, ws: Any, state: str) -> None:
        await lifecycle._LifecycleMixin._part_with(self, ws, state)

    async def report_to_registry(self, *, connected: bool) -> None:
        await session_io.update_kv_session(
            self.env,
            self.worker_id,
            connected=connected,
            hijacked=self.hijack.session is not None,
            input_mode=self.input_mode,
        )

    async def register_worker_socket(self, _ws: Any) -> bool:
        accepted = self._case.get("worker_current", True)
        self.actions.append({"kind": "activate_worker_socket", "accepted": accepted})
        return accepted

    async def unregister_worker_socket(self, _ws: Any) -> bool:
        current = self._case.get("worker_current", True)
        self.actions.append({"kind": "unregister_worker_socket", "current": current})
        return current

    async def remove_browser_socket(self, ws: Any) -> bool:
        # The real one, so what a departing owner leaves behind is the
        # reference's own doing rather than a stand-in for it — in particular
        # the resume token it marks, without which a reconnecting admin comes
        # back a viewer with every keystroke fenced.
        self._inside_remove_browser = True
        try:
            released = await session_io._SessionRuntimeIoMixin.remove_browser_socket(self, ws)
        finally:
            self._inside_remove_browser = False
        self.actions.append({"kind": "remove_browser_socket", "released": released})
        return released

    async def broadcast_hijack_state(self) -> None:
        self.actions.append({"kind": "broadcast_hijack_state"})

    def _remove_ws(self, _ws: Any) -> None:
        if self._inside_remove_browser:
            return
        self.actions.append({"kind": "remove_socket"})

    async def request_snapshot(self) -> None:
        self.actions.append({"kind": "request_snapshot"})

    async def request_screen_for(self, browsers: set[str]) -> None:
        # Who is asked, and what becomes of the answer, is the corpus ``joinedscreen``.
        assert browsers == {WS_ID}
        self.actions.append({"kind": "request_own_screen"})

    async def broadcast_worker_frame(self, frame: dict[str, Any]) -> None:
        self.actions.append({"kind": "broadcast_worker_frame", "frame": _fix(frame)})

    async def broadcast_to_browsers(self, frame: dict[str, Any]) -> None:
        self.actions.append({"kind": "broadcast_browsers", "frame": _fix(frame)})

    async def send_ws(self, _ws: Any, frame: dict[str, Any]) -> None:
        self.actions.append({"kind": "send", "frame": _fix(frame)})

    async def _send_text(self, _ws: Any, text: str) -> None:
        self.actions.append({"kind": "send_text", "text": text})

    async def _ensure_entry(self) -> None:
        """What the registry says is given with the case."""

    def _meets_people(self, _ws: Any) -> bool:
        # Somebody of another tenant does not, which is the tenant corpus's business.
        return bool(self.meta["presence"])

    async def _maybe_send_presence_sync(self, _ws: Any) -> None:
        # Nobody is told of themselves.
        self.actions.append({"kind": "presence_sync", "exclude_self": True})

    async def send_hijack_state(self, _ws: Any) -> None:
        self.actions.append({"kind": "send_hijack_state"})


class _Config:
    def __init__(self, resume_enabled: bool) -> None:
        self.resume_enabled = resume_enabled
        self.resume_ttl_s = 300.0


class _Session:
    def __init__(self, hijack_id: str) -> None:
        self.hijack_id = hijack_id


class _Hijack:
    """The live hijack, when the case says this browser is the one driving."""

    def __init__(self, hijack_id: str | None) -> None:
        self.session = None if hijack_id is None else _Session(hijack_id)

    def release(self, hijack_id: str) -> Any:
        ok = self.session is not None and self.session.hijack_id == hijack_id
        if ok:
            self.session = None
        return SimpleNamespace(ok=ok)


class _Store:
    def __init__(self, actions: list[dict[str, Any]]) -> None:
        self._actions = actions

    def create_resume_token(self, token: str, worker_id: str, role: str, ttl: float) -> None:
        self._actions.append(
            {"kind": "create_resume_token", "token": token, "worker_id": worker_id, "role": role, "ttl": ttl}
        )

    def mark_resume_hijack_owner(self, token: str, owner: bool) -> None:
        self._actions.append({"kind": "mark_resume_hijack_owner", "token": token, "owner": owner})


def _fix(frame: dict[str, Any]) -> dict[str, Any]:
    """Replace the wall clock so the corpus does not differ from itself."""
    fixed = dict(frame)
    if "ts" in fixed:
        fixed["ts"] = FIXED_TS
    if isinstance(fixed.get("protocol"), dict):
        fixed["protocol"] = dict(fixed["protocol"])
    return fixed


async def _run(case: dict[str, Any], event: str) -> dict[str, Any]:
    """Drive one real handler and record everything it did."""
    runtime = RecordingRuntime(case)
    socket = FakeSocket()
    kv_calls: list[dict[str, Any]] = []

    async def fake_update_kv(_env: Any, worker_id: str, **kwargs: Any) -> None:
        kv_calls.append({"worker_id": worker_id, **{key: value for key, value in kwargs.items() if key != "meta"}})
        runtime.actions.append({"kind": "update_kv", "connected": kwargs.get("connected")})

    class _Shell:
        """The session's own, which greets whoever came once the server has."""

        async def start(self) -> None:
            runtime.actions.append({"kind": "on_browser_connected"})

    with (
        patch.object(session_io, "update_kv_session", fake_update_kv),
        patch.object(lifecycle, "open_shell", lambda _runtime: _Shell()),
        patch.object(lifecycle, "resume_token_for", lambda _visitor: RESUME_TOKEN),
        patch.object(lifecycle.time, "time", lambda: FIXED_TS),
    ):
        if event == "open":
            role = case.get("role", "browser")
            tunnel = case.get("is_tunnel", False)
            await lifecycle._LifecycleMixin.join(
                runtime, socket, role, case.get("browser_role", "viewer"), is_tunnel=tunnel
            )
        elif event == "close":
            await lifecycle._LifecycleMixin.webSocketClose(runtime, socket, 1000, "bye")
        else:
            await lifecycle._LifecycleMixin.webSocketError(runtime, socket, RuntimeError("boom"))

    closed = [{"code": code, "reason": reason} for code, reason in socket.closed]
    return {
        "actions": runtime.actions,
        # Whoever closes a socket is answered. That is not the session turning
        # somebody away, which is what "closed" is about.
        **({"answered": closed, "closed": []} if event == "close" else {"closed": closed}),
        "lifecycle_state": runtime.lifecycle_state,
        "kv": kv_calls,
    }


OPEN_CASES: list[tuple[str, dict[str, Any]]] = [
    ("a worker arriving", {"role": "worker"}),
    ("a worker that could not be told of a hijack", {"role": "worker", "worker_current": False}),
    ("the agent of a tunnel arriving", {"role": "worker", "is_tunnel": True}),
    ("a raw socket arriving with a screen to show", {"role": "raw", "has_snapshot": True}),
    ("a raw socket arriving with nothing to show", {"role": "raw", "has_snapshot": False}),
    # A port's test looks this one up by its name.
    ("an admin browser after hibernation", {"role": "browser", "browser_role": "admin", "presence": True}),
    ("an operator browser arriving", {"role": "browser", "browser_role": "operator"}),
    ("a viewer browser arriving", {"role": "browser", "browser_role": "viewer"}),
    ("a browser with a role nobody defined", {"role": "browser", "browser_role": "superuser"}),
    ("a browser arriving with resume off", {"role": "browser", "browser_role": "admin", "resume_on": False}),
    ("a browser arriving with no screen yet", {"role": "browser", "browser_role": "admin", "has_snapshot": False}),
    ("a browser on a session in hijack mode", {"role": "browser", "browser_role": "admin", "input_mode": "hijack"}),
]

DISCONNECT_CASES: list[tuple[str, dict[str, Any]]] = [
    ("a browser leaving a presence session", {"role": "browser", "presence": True}),
    ("a browser leaving a session without presence", {"role": "browser", "presence": False}),
    (
        "a browser that held the hijack leaving",
        {"role": "browser", "held_hijack": True, "has_resume_token": True},
    ),
    (
        "a browser that held the hijack with no resume token",
        {"role": "browser", "held_hijack": True, "has_resume_token": False},
    ),
    ("a browser leaving a deleted session", {"role": "browser", "presence": True, "deleted": True}),
    (
        "a browser that held the hijack leaving a deleted session",
        {"role": "browser", "deleted": True, "held_hijack": True, "has_resume_token": True},
    ),
    ("a worker leaving", {"role": "worker"}),
    ("a worker leaving a deleted session", {"role": "worker", "deleted": True}),
    ("a stale worker socket leaving a live session", {"role": "worker", "worker_current": False}),
    ("a raw socket leaving", {"role": "raw"}),
]


async def main_async() -> None:
    corpus = {
        "fixed_ts": FIXED_TS,
        "resume_token": RESUME_TOKEN,
        "ws_id": WS_ID,
        "worker_id": WORKER_ID,
        "open": [{"name": name, "case": case, **await _run(case, "open")} for name, case in OPEN_CASES],
        "close": [{"name": name, "case": case, **await _run(case, "close")} for name, case in DISCONNECT_CASES],
        "error": [{"name": name, "case": case, **await _run(case, "error")} for name, case in DISCONNECT_CASES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n")
    print(f"wrote {OUT} ({len(corpus['open'])} opens, {len(corpus['close'])} closes)")


def main() -> None:
    asyncio.run(main_async())


if __name__ == "__main__":
    main()
