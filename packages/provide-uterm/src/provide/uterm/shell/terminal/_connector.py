#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""UshellConnector — SessionConnector implementation for provide.uterm.shell.

This connector implements the same interface as ``ShellSessionConnector``,
``SSHSessionConnector``, etc., allowing ushell to be used anywhere a
``SessionConnector`` is accepted — most importantly with
``HostedSessionRuntime`` (FastAPI server).

For the Cloudflare DO runtime, :mod:`provide_uterm_cloudflare.do.ushell`
imports this class and drives it inline (no external process or WebSocket).

Input model
-----------
``handle_input()`` receives raw keystroke bytes exactly as xterm.js sends
them.  A :class:`~provide.uterm.shell._repl.LineBuffer` accumulates them
into lines, echoes printable characters, and handles backspace / Ctrl+C.
Commands are executed only on Enter; partial lines produce only echo frames.

Output model
------------
All output is returned as a list of ``{"type": "term", "data": "..."}``
worker-protocol frames.  Callers broadcast these to connected browsers.
"""

from __future__ import annotations

import asyncio
import time
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.server.connectors.base import SessionConnector as _SessionConnector
else:
    try:
        from provide.uterm.server.connectors.base import SessionConnector as _SessionConnector
    except ImportError:  # pragma: no cover
        _SessionConnector = object

from provide.uterm.shell._output import BANNER, CLEAR_SCREEN, PROMPT, error_msg
from provide.uterm.shell._repl import CTRL_C, LineBuffer
from provide.uterm.shell.commands import AnimatedResult, CommandDispatcher
from provide.uterm.shell.terminal._kept_screen import KeptScreen
from provide.uterm.shell.terminal._output import term, worker_hello

#: The most frames that wait to be polled before what moves waits for them.
MAX_PENDING = 256


class UshellConnector(_SessionConnector):
    """A small command shell that needs no external process.

    Args:
        session_id:   Worker / session identifier (used in analysis output).
        display_name: Human-readable name (unused in output; reserved).
        config:       Optional connector config dict. ``send`` in it is not
                      a setting but what the server hands in: it makes the
                      commands' requests to the web. ``limit_s`` is how long
                      the commands of one input may take, for a host where
                      something waits for them.
        extra_ctx:    What the commands work with.  Pass CF bindings here (e.g.
                      ``{"env": cf_env, "list_kv_sessions": fn}``).
        ready:        Told that something waits to be polled, for a host that
                      does not go on asking.
    """

    def __init__(
        self,
        session_id: str = "",  # pragma: no mutate
        display_name: str = "",  # pragma: no mutate
        config: dict[str, Any] | None = None,
        extra_ctx: dict[str, Any] | None = None,
        ready: Callable[[], None] = lambda: None,
    ) -> None:
        self._session_id = session_id
        self._display_name = display_name or session_id
        self._connected = False
        self._welcomed = False
        self._buf = LineBuffer()
        self._dispatcher = CommandDispatcher(dict(extra_ctx or {}), send=(config or {}).get("send"))
        self._limit_s: float | None = (config or {}).get("limit_s")
        self._ready = ready
        self._pending_frames: list[dict[str, Any]] = []
        self._animation_task: asyncio.Task[None] | None = None
        # Tier-A backpressure: when flow-paused, poll_messages withholds output so
        # the DO stops forwarding to congested browsers (the CF SessionRuntime sends
        # flow_pause/flow_resume via handle_control). Distinct from hijack pause.
        self._flow_paused = False
        # What was handed out so far, for whoever comes late. Not what still
        # waits: nobody has seen that, and everybody is going to.
        self._shown = KeptScreen()

    # ------------------------------------------------------------------
    # SessionConnector lifecycle
    # ------------------------------------------------------------------

    async def start(self) -> None:
        self._connected = True

    def go_on(self, screen: str, typed: str | None) -> None:
        """Take the place of a shell that ended without notice, with *screen* for its last.

        *typed* is what :attr:`typed` was then. If something went on, a new
        prompt waits to be polled.
        """
        self._connected = self._welcomed = True
        self._shown.add(screen)
        if typed is None:
            self._pending_frames.append(term(f"\r\n{PROMPT}"))
        else:
            self._buf.feed(typed)
            self._buf.take_echo()

    @property
    def typed(self) -> str | None:
        """What is typed of the next line; ``None`` while a command goes on, or some output waits."""
        goes_on = self._animation_task is not None and not self._animation_task.done()
        return None if goes_on or self._pending_frames else self._buf.current_line()

    async def stop(self) -> None:
        self._connected = False
        self._stop_animation()

    def is_connected(self) -> bool:
        return self._connected

    # ------------------------------------------------------------------
    # Message production
    # ------------------------------------------------------------------

    async def poll_messages(self) -> list[dict[str, Any]]:
        """Return the initial welcome frames on first call after connect.

        Returns a ``worker_hello`` frame (sets ``input_mode=open`` so all
        operators can type) followed by the banner + first prompt.
        Subsequent calls sleep briefly so the HostedSessionRuntime's
        recv_task can win the poll/recv race and deliver browser input.
        """
        if not self._connected:
            return []
        if self._flow_paused:
            return []
        if not self._welcomed:
            self._welcomed = True
            return [worker_hello("open"), *self._hand_out([term(BANNER + PROMPT)])]
        if self._pending_frames:
            frames = self._hand_out(self._pending_frames)
            self._pending_frames = []
            return frames
        await asyncio.sleep(0.05)
        return []

    def _hand_out(self, frames: list[dict[str, Any]]) -> list[dict[str, Any]]:
        """Give *frames* to whoever asked, and keep them for whoever comes late."""
        for frame in frames:
            self._shown.add(frame["data"])
        return frames

    async def handle_input(self, data: str) -> list[dict[str, Any]]:
        """Process raw keystroke *data* and return terminal frames."""
        self._buf.feed(data)
        frames: list[dict[str, Any]] = []

        echo = self._buf.take_echo()
        if echo:
            frames.append(term(echo))

        give_up_at = None if self._limit_s is None else asyncio.get_running_loop().time() + self._limit_s
        for line in self._buf.take_completed():
            if line == CTRL_C:
                self._stop_animation()
            result: list[str] | AnimatedResult
            try:
                async with asyncio.timeout_at(give_up_at):
                    result = await self._dispatcher.dispatch(line)
            except TimeoutError:
                result = [error_msg(f"this took longer than {self._limit_s:g} s and was given up"), PROMPT]
            if isinstance(result, AnimatedResult):
                if not self._connected:
                    # It ended meanwhile, and nobody would end this.
                    break
                self._stop_animation()
                self._animation_task = asyncio.create_task(self._stream_animation(result))
            else:
                frames.extend(term(s) for s in result)

        return self._hand_out(frames)

    async def _stream_animation(self, result: AnimatedResult) -> None:
        """Stream animation frames as terminal output, and the prompt after the last."""
        delay = 1.0 / result.fps if result.fps > 0 else 0.1
        while True:
            for frame in result.frames:
                await asyncio.sleep(delay)
                while self._flow_paused or len(self._pending_frames) >= MAX_PENDING:
                    # Nobody can follow: it stands still, and is no film of the past afterwards.
                    await asyncio.sleep(delay)
                self._push(term(frame))
            if not result.loop:
                break
        self._push(term(PROMPT))

    def _push(self, frame: dict[str, Any]) -> None:
        self._pending_frames.append(frame)
        self._ready()

    def _stop_animation(self) -> None:
        """End the animation, if there is one; whoever ends it has the prompt or the next frames to show."""
        if self._animation_task is not None:
            self._animation_task.cancel()
            self._animation_task = None
        # What it drew and nobody has seen yet, too.
        self._pending_frames.clear()

    async def handle_control(self, action: str) -> list[dict[str, Any]]:
        """Handle control actions.

        Hijack ``pause``/``resume``/``step`` are ignored — the shell is always
        interactive. Tier-A backpressure ``flow_pause``/``flow_resume`` gate
        ``poll_messages`` output, and ``snapshot_request`` returns a fresh
        snapshot to resync a recovered viewer.
        """
        if action == "flow_pause":
            self._flow_paused = True
        elif action == "flow_resume":
            self._flow_paused = False
            if self._pending_frames:
                self._ready()
        elif action == "snapshot_request":
            return [await self.get_snapshot()]
        return []

    # ------------------------------------------------------------------
    # Snapshot / analysis
    # ------------------------------------------------------------------

    async def get_snapshot(self) -> dict[str, Any]:
        current = self._buf.current_line()
        screen = self._shown.text
        return {
            "type": "snapshot",
            "screen": screen,
            # Of an empty screen a viewer takes it as it is, and the welcome comes next.
            "cursor": {"x": len(PROMPT) + len(current), "y": 1} if screen else {"x": 0, "y": 0},
            "cols": 80,
            "rows": 24,
            "screen_hash": str(hash(screen))[:16],
            "cursor_at_end": True,
            "has_trailing_space": False,
            "prompt_detected": {"prompt_id": "ushell_prompt"},
            "ts": time.time(),
        }

    async def get_analysis(self) -> str:
        return "\n".join(
            [
                f"[ushell analysis — session: {self._session_id}]",
                f"connected: {self._connected}",
                f"current_line: {self._buf.current_line()!r}",
            ]
        )

    # ------------------------------------------------------------------
    # Clear / mode
    # ------------------------------------------------------------------

    async def clear(self) -> list[dict[str, Any]]:
        self._buf.clear()
        return self._hand_out([term(CLEAR_SCREEN + PROMPT)])

    async def set_mode(self, mode: str) -> list[dict[str, Any]]:
        # Ushell is always open mode; silently accept set_mode calls.
        return [worker_hello(mode)]
