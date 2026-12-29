#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The shell of a session that has one in the place of a worker.

A session is one if its id begins with ``ushell-`` (``entry.py`` makes such ids
when ``connector_type == "ushell"`` is POSTed to ``/api/connect``). It is told
what a worker is told, and what it says is recorded and shown as a worker's
output is. The commands reach every session and the registry without asking who
types them, so ``SessionRuntime.fetch()`` answers nobody but an admin.

It runs while somebody has a browser open there. It lives in the runtime's
memory, and what it showed in the object's storage as well: a runtime that is
started while the browsers are still there goes on with that.

``open_shell(runtime)``
    Called when a browser arrives. Makes the shell if none runs.
``recall_shell(runtime)``
    Called when a runtime begins that did not see the browsers arrive.
``end_shell(runtime)``
    Called when the last browser left, and by whoever disconnects the shell.
"""

from __future__ import annotations

import asyncio
import time
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.cloudflare._session_ids import is_a_shell

from provide.uterm.control_channel import terminal_data_chunks

logger = get_logger(__name__)

# What stands for the generation of a worker while the session's own shell runs.
SHELL_GENERATION = "ushell"
# How long an answer may take while whoever asks holds the runtime's guard.
_ANSWER_TIMEOUT_S = 5.0
# How often the screen is put away while something moves on it. The rest of the
# time that is done with each output, of which there is one to a key.
_PUT_AWAY_EVERY_S = 1.0

# Sentinel used when UshellConnector cannot be imported (missing dependency).
_IMPORT_ERROR: str | None = None


if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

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


async def _end_itself(runtime: Any) -> None:
    from provide.uterm.cloudflare.api.http_routes._session import delete_session
    from provide.uterm.cloudflare.state.registry import delete_kv_session

    await delete_session(runtime)
    await delete_kv_session(runtime.env, runtime.worker_id)


async def _end_session(runtime: Any, session_id: str) -> bool:
    """End a session for good, which its own object has to do. @returns whether there was one."""
    from provide.uterm.cloudflare.api._delete_sessions import end_session
    from provide.uterm.cloudflare.state.registry import SESSION_KEY_PREFIX, kv_text

    if session_id == runtime.worker_id:
        # Once this command is over: until then the object would wait for itself.
        task = asyncio.create_task(_end_itself(runtime))
        runtime._leaving.add(task)
        task.add_done_callback(runtime._leaving.discard)
        return True
    kv = getattr(runtime.env, "SESSION_REGISTRY", None)
    listed = kv is not None and await kv_text(kv, f"{SESSION_KEY_PREFIX}{session_id}") is not None
    return await end_session(None, runtime.env, session_id, listed=listed)


def _load_connector(
    session_id: str,
    env: Any,
    storage: Any = None,
    send: Send | None = None,
    ready: Callable[[], None] = lambda: None,
    end_session: Callable[[str], Awaitable[bool]] | None = None,
) -> Any:
    """Import and instantiate UshellConnector, wiring CF env bindings."""
    global _IMPORT_ERROR
    try:
        from provide.uterm.shell.commands import CommandDispatcher  # noqa: F401
        from provide.uterm.shell.terminal._connector import UshellConnector
    except ImportError as exc:
        _IMPORT_ERROR = str(exc)
        logger.warning("ushell: could not import UshellConnector: %s", type(exc).__name__)
        return None

    # Build context dict with CF bindings available to commands.
    ctx: dict[str, Any] = {"env": env, "end_session": end_session}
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

    return UshellConnector(
        session_id=session_id, config={"send": send, "limit_s": _ANSWER_TIMEOUT_S}, extra_ctx=ctx, ready=ready
    )


class SessionShell:
    """A shell, and the session that it runs in."""

    def __init__(self, runtime: Any, connector: Any) -> None:
        self._runtime = runtime
        self.connector = connector
        # What it says is shown in the order in which it said it.
        self._turn = asyncio.Lock()
        self._hearing: set[asyncio.Task[None]] = set()
        self._will_hear = False
        self._cut_off = False
        self._typed: str | None = None
        self._put_away_at = float("-inf")

    def go_on(self, screen: str, typed: str | None) -> None:
        """Take the place of the shell of an earlier runtime."""
        self.connector.go_on(screen, typed)
        self._typed = typed
        self._cut_off = typed is None

    async def catch_up(self) -> None:
        """Show everybody a new prompt if the last runtime ended while something went on.

        The screen first: the last of it may have been shown to some and not have
        been put away.
        """
        if self._cut_off:
            self._cut_off = False
            await self.repaint()
            await self._hear()

    async def start(self) -> None:
        """Welcome whoever is there, who may still see something else."""
        await self.connector.start()
        await self._runtime.broadcast_worker_frame(
            {"type": "worker_connected", "worker_id": self._runtime.worker_id, "ts": time.time()}
        )
        await self._hear()
        await self.repaint()
        await self._runtime.report_to_registry(connected=True)
        self._runtime.report_later()

    async def stop(self) -> None:
        """End it, with whatever it is doing."""
        await self.connector.stop()

    async def type(self, data: str) -> bool:
        """Take what somebody typed. @returns whether it did."""
        try:
            async with self._turn:
                await self._say(await self.connector.handle_input(data))
        except Exception as exc:
            logger.warning("ushell input failed worker_id=%s: %s", self._runtime.worker_id, type(exc).__name__)
            return False
        return True

    async def control(self, action: str) -> bool:
        """Take a control frame that a worker would be sent. @returns whether it did."""
        try:
            await self.connector.handle_control(action)
        except Exception as exc:
            logger.warning("ushell control failed worker_id=%s: %s", self._runtime.worker_id, type(exc).__name__)
            return False
        return True

    async def analyze(self) -> None:
        """Say what it makes of its screen."""
        self._runtime.last_analysis = await self.connector.get_analysis()
        await self._runtime.broadcast_worker_frame(
            {"type": "analysis", "formatted": self._runtime.last_analysis, "ts": time.time()}
        )

    async def clear(self) -> None:
        """Clear the screen, and the line that is typed there."""
        async with self._turn:
            await self._say(await self.connector.clear())

    async def repaint(self) -> None:
        """Show every browser the screen as it is: that of the last output that they were sent."""
        await self._runtime.broadcast_to_browsers(self._runtime.last_snapshot or await self.connector.get_snapshot())

    def hear(self) -> None:
        """Pass on soon what waits to be said."""
        if not self._will_hear:
            self._will_hear = True
            task = asyncio.create_task(self._hear())
            self._hearing.add(task)
            task.add_done_callback(self._hearing.discard)

    async def _hear(self) -> None:
        async with self._turn:
            # From here on something may come that is not among it.
            self._will_hear = False
            await self._say(await self.connector.poll_messages())

    async def _say(self, frames: list[dict[str, Any]]) -> None:
        runtime = self._runtime
        printed = [str(frame["data"]) for frame in frames if frame["type"] == "term"]
        if not printed or runtime._ushell is not self:
            return
        # A viewer who can follow again gets the screen from before this.
        await runtime._apply_flow_control()
        runtime.last_snapshot = await self.connector.get_snapshot()
        self._put_away(runtime.last_snapshot)
        for data in printed:
            for piece in terminal_data_chunks(data):
                await runtime.broadcast_worker_frame({"type": "term", "data": piece, "ts": time.time()})

    def _put_away(self, snapshot: dict[str, Any]) -> None:
        typed = self.connector.typed
        now = time.monotonic()
        if typed is None and self._typed is None and now - self._put_away_at < _PUT_AWAY_EVERY_S:
            return
        self._typed, self._put_away_at = typed, now
        self._runtime.store.save_snapshot(self._runtime.worker_id, {**snapshot, "typed": typed})


def _make_shell(runtime: Any) -> SessionShell | None:
    connector = _load_connector(
        runtime.worker_id,
        runtime.env,
        storage=runtime.ctx.storage,
        send=_guarded_send(runtime.config),
        ready=lambda: runtime._ushell.hear(),
        end_session=lambda session_id: _end_session(runtime, session_id),
    )
    if connector is None:
        logger.error("ushell: failed to load connector for %s", runtime.worker_id)
        return None
    runtime.lifecycle_state = "running"
    shell = runtime._ushell = SessionShell(runtime, connector)
    return shell


def open_shell(runtime: Any) -> SessionShell | None:
    """Make the shell of *runtime* if it is to have one and none runs. @returns the one that is to be started."""
    if not is_a_shell(runtime.worker_id) or runtime._ushell is not None or not runtime.browser_sockets:
        return None
    shell = _make_shell(runtime)
    if shell is not None:
        # What another shell showed is not its own.
        runtime.last_snapshot = None
        runtime._worker_generation = SHELL_GENERATION
        # A new state row otherwise defaults to hijack when an ad-hoc shell wakes.
        runtime.store.save_input_mode(runtime.worker_id, runtime.input_mode)
        runtime.store.save_worker_generation(runtime.worker_id, SHELL_GENERATION)
    return shell


def recall_shell(runtime: Any) -> None:
    """Go on with the shell of an earlier runtime, if one ran and somebody is still there."""
    if runtime._worker_generation != SHELL_GENERATION or not runtime.browser_sockets:
        return
    shell = _make_shell(runtime)
    if shell is not None:
        shell.go_on(str((runtime.last_snapshot or {}).get("screen") or ""), runtime._typed_before)


async def end_shell(runtime: Any) -> bool:
    """End the shell, and whatever it is doing. @returns whether one ran."""
    if runtime._worker_generation != SHELL_GENERATION:
        return False
    shell, runtime._ushell = runtime._ushell, None
    if shell is not None:
        await shell.stop()
    runtime._worker_generation = None
    runtime.store.save_worker_generation(runtime.worker_id, None)
    runtime.lifecycle_state = "stopped"
    await runtime.broadcast_worker_frame(
        {"type": "worker_disconnected", "worker_id": runtime.worker_id, "ts": time.time()}
    )
    await runtime.report_to_registry(connected=False)
    return True
