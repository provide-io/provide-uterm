#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The reference worker bridge and clients against the Rust server.

Run by ``server_ws_e2e.rs``, which sets the ``INTEROP_*`` variables.
"""

from __future__ import annotations

import asyncio
import os
from collections.abc import Awaitable, Callable
from typing import Any

import websockets
from provide.uterm.client.control_ws import connect_async_ws
from provide.uterm.client.hijack import HijackClient

from provide.uterm.server.bridge.worker_link import TermBridge

URL = os.environ["INTEROP_URL"]
WS_URL = URL.replace("http://", "ws://", 1) + "/ws/browser/s/term"
WORKER_TOKEN = os.environ["INTEROP_WORKER_TOKEN"]
ADMIN = {"Authorization": f"Bearer {os.environ['INTEROP_ADMIN_TOKEN']}"}
VIEWER = {"Authorization": f"Bearer {os.environ['INTEROP_VIEWER_TOKEN']}"}
WAIT_S = 20.0

Frame = dict[str, Any]


class Echo:
    """A terminal that shows what is typed."""

    def __init__(self) -> None:
        self.screen = ""
        self.emulator = self
        self._watches: list[Callable[[Frame, bytes], None]] = []

    def get_snapshot(self) -> Frame:
        return {"screen": self.screen, "cols": 80, "rows": 25, "screen_hash": str(len(self.screen))}

    def add_watch(self, fn: Callable[[Frame, bytes], None], *, interval_s: float) -> None:
        self._watches.append(fn)

    async def send(self, data: str) -> None:
        self.screen += data
        for watch in self._watches:
            watch(self.get_snapshot(), data.encode())

    async def set_size(self, cols: int, rows: int) -> None:
        return None


class Worker:
    def __init__(self) -> None:
        self.session = Echo()
        self.hijacked = False
        self.steps = 0

    async def set_hijacked(self, enabled: bool) -> None:
        self.hijacked = enabled

    async def request_step(self) -> None:
        self.steps += 1


async def eventually(what: str, check: Callable[[], Awaitable[bool]] | Callable[[], bool]) -> None:
    async def poll() -> None:
        while True:
            found = check()
            if found if isinstance(found, bool) else await found:
                return
            await asyncio.sleep(0.02)

    try:
        await asyncio.wait_for(poll(), WAIT_S)
    except TimeoutError:
        raise AssertionError(f"timed out waiting for {what}") from None


async def until(ws: Any, what: str, fits: Callable[[Frame], bool]) -> Frame:
    seen: list[str] = []

    async def read() -> Frame:
        while True:
            frame: Frame = await ws.recv_frame()
            seen.append(str(frame)[:200])
            if fits(frame):
                return frame

    try:
        return await asyncio.wait_for(read(), WAIT_S)
    except TimeoutError:
        raise AssertionError(f"timed out waiting for {what}; saw {seen[-10:]}") from None


async def kind(ws: Any, name: str) -> Frame:
    return await until(ws, name, lambda frame: frame.get("type") == name)


async def echoed(ws: Any, text: str) -> None:
    await until(ws, text, lambda f: text in str(f.get("data", "")) or text in str(f.get("screen", "")))


async def good(call: Awaitable[tuple[bool, Any]]) -> Any:
    ok, body = await call
    assert ok, body
    return body


async def over_rest(api: HijackClient, worker: Worker) -> None:
    lease = await good(api.acquire("s"))
    lease_id = lease["hijack_id"]
    await eventually("the pause", lambda: worker.hijacked)
    await good(api.heartbeat("s", lease_id, lease_s=600))
    await good(api.step("s", lease_id))
    await eventually("a step", lambda: worker.steps == 1)
    await good(api.send("s", lease_id, keys="over-rest\r"))

    async def shown() -> bool:
        body = await good(api.snapshot("s", lease_id))
        return "over-rest" in ((body["snapshot"] or {}).get("screen") or "")

    await eventually("the echo", shown)
    events = await good(api.events("s", lease_id))
    assert "hijack_acquired" in [event["type"] for event in events["events"]], events
    ok, body = await api.acquire("s")
    assert (ok, body) == (False, {"error": "Worker is already hijacked."})
    await good(api.release("s", lease_id))
    await eventually("the end of the pause", lambda: not worker.hijacked)
    ok, body = await api.heartbeat("s", lease_id)
    assert (ok, body) == (False, {"error": "Invalid or expired hijack session."})


async def over_websockets(api: HijackClient, worker: Worker) -> None:
    async with connect_async_ws(WS_URL, additional_headers=VIEWER) as viewer:
        await kind(viewer, "presence_sync")
        async with connect_async_ws(WS_URL, additional_headers=ADMIN) as admin:
            hello = await kind(admin, "hello")
            assert hello["worker_online"] is True, hello
            await kind(admin, "presence_sync")
            await viewer.send_frame({"type": "presence_update", "scroll_line": 7})
            await until(admin, "presence", lambda f: f.get("scroll_line") == 7)
            await admin.send_frame({"type": "hijack_request"})
            await until(admin, "ownership", lambda f: f.get("owner") == "me")
            await eventually("the pause", lambda: worker.hijacked)
            await admin.send_frame({"type": "heartbeat"})
            await kind(admin, "heartbeat_ack")
            await admin.send_frame({"type": "input", "data": "over-ws\r"})
            await echoed(viewer, "over-ws")
            steps = worker.steps
            await admin.send_frame({"type": "hijack_step"})
            await eventually("a step", lambda: worker.steps == steps + 1)
            # The test approves it.
            await admin.send_frame({"type": "input", "data": "rm it\r"})
            await kind(admin, "approval_pending")
            await admin.send_frame({"type": "input", "data": "afterwards\r"})
            await echoed(viewer, "rm it")
            await echoed(viewer, "afterwards")
        await eventually("the end of the pause", lambda: not worker.hijacked)

        async with connect_async_ws(WS_URL, additional_headers=ADMIN) as admin:
            await kind(admin, "hello")
            await admin.send_frame({"type": "resume", "token": hello["resume_token"]})
            resumed = await kind(admin, "hello")
            assert resumed["resumed"] is True, resumed
            assert resumed["hijacked_by_me"] is True, resumed
            await eventually("the pause", lambda: worker.hijacked)
            await admin.send_frame({"type": "hijack_release"})
            await eventually("the end of the pause", lambda: not worker.hijacked)
            await good(api.set_input_mode("s", "open"))
            await until(viewer, "open mode", lambda f: f.get("input_mode") == "open")
            await viewer.send_frame({"type": "input", "data": "viewer was here\r"})
            await admin.send_frame({"type": "input", "data": "in-the-open\r"})
            await echoed(viewer, "in-the-open")
            await admin.send_frame({"type": "fanout_send", "group_id": os.environ["INTEROP_GROUP"], "data": "to-all"})
            result = await kind(admin, "fanout_result")
            assert result["results"][0]["ok"] is True, result
            assert "to-all" in result["results"][0]["output_delta"], result
            assert "viewer was here" not in worker.session.screen
        await good(api.disconnect_worker("s"))
        await kind(viewer, "worker_disconnected")
        await kind(viewer, "worker_connected")


async def main() -> None:
    # The bridge has no setting for the token its server may ask for.
    headers = {"Authorization": f"Bearer {WORKER_TOKEN}"}
    worker = Worker()
    bridge = TermBridge(worker, "s", URL)
    websockets.connect = Dispatching(websockets.connect, headers)  # type: ignore[assignment,misc]
    await bridge.start()
    async with HijackClient(URL, headers=ADMIN) as api:

        async def registered() -> bool:
            return (await api.set_input_mode("s", "hijack"))[0]

        try:
            await eventually("the worker", registered)
            await over_rest(api, worker)
            await over_websockets(api, worker)
        finally:
            await bridge.stop()


class Dispatching:
    """Gives the worker's connections, and only those, the worker's token."""

    def __init__(self, connect: Any, headers: dict[str, str]) -> None:
        self._connect = connect
        self._headers = headers

    def __call__(self, uri: str, *args: Any, **kwargs: Any) -> Any:
        if "/ws/worker/" in uri:
            kwargs["additional_headers"] = self._headers
        return self._connect(uri, *args, **kwargs)


if __name__ == "__main__":
    asyncio.run(main())
