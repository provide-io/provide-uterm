#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""CF Durable Object adapter for ushell.

Architecture
------------

::

    browser WS (xterm.js keystrokes)
          ↓
    DO.webSocketMessage() → push_worker_input(data)
          ↓
    _ushell.handle_input(data)   ← UshellConnector (provide.uterm.shell.terminal)
          ↓
    list[term frames]
          ↓
    broadcast_to_browsers(frame) for each frame

The DO detects ushell sessions by the ``ushell-`` prefix on ``worker_id``
(set in ``entry.py`` when ``connector_type == "ushell"`` is POSTed to
``/api/connect``).  No external worker process is required.  The commands
reach every session and the registry without asking who types them, so
``SessionRuntime.fetch()`` answers nobody but an admin.

Public API
----------
``init_ushell(runtime)``
    Called from ``SessionRuntime.join()`` when a browser socket connects.
    Creates the ``UshellConnector`` and sets ``input_mode = "open"``.

``on_browser_connected(runtime)``
    Called from ``SessionRuntime.join()`` after a browser joined.
    On the first browser, broadcasts ``worker_connected`` and the welcome
    banner.  Subsequent browsers receive the standard hello/snapshot flow
    already handled by the DO.
"""

from __future__ import annotations

import logging
import time
from typing import TYPE_CHECKING, Any

from provide.uterm.cloudflare._session_ids import is_a_shell

logger = logging.getLogger(__name__)

# Sentinel used when UshellConnector cannot be imported (missing dependency).
_IMPORT_ERROR: str | None = None


def _recording_available(runtime: Any) -> bool:
    """Return whether persisted recording events exist, without trusting mocks."""
    try:
        event_seq = runtime.store.current_event_seq(runtime.worker_id)
    except Exception:
        return False
    return isinstance(event_seq, (int, float)) and event_seq > 0


if TYPE_CHECKING:
    from provide.uterm.cloudflare.state.registry import list_kv_sessions as _worker_list_kv_sessions

    from provide.uterm.shell._http import Answer, Send


def _guarded_send(config: Any) -> Send | None:
    """What makes the requests of a shell; ``None`` when it goes wherever it is told.

    With ``SECURITY_USHELL_BLOCK_PRIVATE_ADDRESSES`` each one, that of a
    redirect too, passes the guard of the webhooks before it is made. The
    refusal is worded as on the hosted server.
    """
    if not config.security_ushell_block_private_addresses:
        return None
    from provide.uterm.cloudflare.do._outbound import leads_inside

    from provide.uterm.shell import _http

    async def send(method: str, url: str, body: str | None, max_bytes: int, timeout_s: float) -> Answer:
        if leads_inside(url):
            raise _http.RequestError(
                "the address is internal or cannot be found (security.ushell_block_private_addresses)"
            )
        return await _http._send(method, url, body, max_bytes, timeout_s)

    return send


def _load_connector(session_id: str, env: Any, storage: Any = None, send: Send | None = None) -> Any:
    """Import and instantiate UshellConnector, wiring CF env bindings."""
    global _IMPORT_ERROR
    try:
        from provide.uterm.shell.commands import CommandDispatcher  # noqa: F401
        from provide.uterm.shell.terminal._connector import UshellConnector
    except ImportError as exc:
        _IMPORT_ERROR = str(exc)
        logger.warning("ushell: could not import UshellConnector: %s", exc)
        return None

    # Build context dict with CF bindings available to commands.
    ctx: dict[str, Any] = {"env": env}
    if storage is not None:
        ctx["storage"] = storage
    try:
        from provide.uterm.cloudflare.state.registry import list_kv_sessions

        async def _list_sessions() -> list[dict[str, Any]]:
            return await list_kv_sessions(env)

        ctx["list_kv_sessions"] = _list_sessions
    except Exception:
        try:
            if TYPE_CHECKING:
                _lks = _worker_list_kv_sessions
            else:
                from state.registry import list_kv_sessions as _lks

            async def _list_sessions2() -> list[dict[str, Any]]:
                result: list[dict[str, Any]] = await _lks(env)
                return result

            ctx["list_kv_sessions"] = _list_sessions2
        except Exception:
            # KV registry unavailable: the ushell simply runs without the list_kv_sessions helper.
            pass

    return UshellConnector(session_id=session_id, config={"send": send}, extra_ctx=ctx)


def init_ushell(runtime: Any) -> None:
    """Create and attach a ``UshellConnector`` to *runtime* if applicable.

    Safe to call on every browser connect — no-op if already initialized or
    if the session is not an ushell session.

    Mutates *runtime*:
    - ``runtime._ushell``: the ``UshellConnector`` instance
    - ``runtime.input_mode``: set to ``"open"``: every admin who is there can type
    """
    if not is_a_shell(runtime.worker_id):
        return
    if runtime._ushell is not None:
        return
    storage = getattr(getattr(runtime, "ctx", None), "storage", None)
    connector = _load_connector(runtime.worker_id, runtime.env, storage=storage, send=_guarded_send(runtime.config))
    if connector is None:
        logger.error("ushell: failed to load connector for %s", runtime.worker_id)
        return
    runtime.input_mode = "open"
    runtime._ushell = connector
    logger.debug("ushell: initialized for %s", runtime.worker_id)


async def on_browser_connected(runtime: Any) -> None:
    """Send welcome frames when the first browser connects to an ushell session.

    Subsequent browser connections are handled by the standard DO hello/
    snapshot flow; this function is a no-op once ``runtime._ushell_started``
    is True.
    """
    if runtime._ushell is None:
        return
    if runtime._ushell_started:
        return

    await runtime._ushell.start()
    runtime._ushell_started = True
    runtime.lifecycle_state = "running"
    try:
        from provide.uterm.cloudflare.state.registry import update_kv_session
    except ImportError:  # pragma: no cover - CF flat bundle path
        from state.registry import (  # type: ignore[import-not-found,no-redef]  # ty:ignore[unresolved-import]
            update_kv_session,
        )
    await update_kv_session(
        runtime.env,
        runtime.worker_id,
        connected=True,
        hijacked=runtime.hijack.session is not None,
        input_mode=runtime.input_mode,
        recording_available=_recording_available(runtime),
        meta=runtime.meta,
    )

    # Broadcast worker_connected so all browsers see "Live" in the widget.
    await runtime.broadcast_worker_frame(
        {"type": "worker_connected", "worker_id": runtime.worker_id, "ts": time.time()}
    )

    # Send welcome banner + initial prompt.
    for frame in await runtime._ushell.poll_messages():
        if frame.get("type") == "worker_hello":
            # Already handled: input_mode set in init_ushell(); skip the frame.
            continue
        await runtime.broadcast_to_browsers(frame)
