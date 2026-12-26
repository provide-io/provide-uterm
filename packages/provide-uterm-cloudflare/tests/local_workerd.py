#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The deployment that ``wrangler.toml`` describes, in a workerd of this machine.

Nothing here leaves the machine. The identity provider is a server of the
test's own, every port is one the system picks, the names of the real
deployment's account and namespaces are left out, and the bundle and what
wrangler keeps are in a folder that goes with it.
"""

from __future__ import annotations

import asyncio
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
import tomllib
import urllib.error
import urllib.request
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

import dev_server
import websockets
from cf_jwt_harness import AUDIENCE, ISSUER
from cf_lifecycle_ws import WORKER_TOKEN, decode

from provide.uterm.control_channel import encode_control_frame

PACKAGE_ROOT = Path(os.environ.get("UTERM_WORKERD_PACKAGE_ROOT", Path(__file__).resolve().parents[1]))
START_TIMEOUT_S = 120.0
FRAME_TIMEOUT_S = 10.0
_POLL_S = 0.05
_READY = re.compile(r"Ready on (http://[\d.]+:\d+)")

#: Stands in for the telemetry package, which is not what is looked at here.
_TELEMETRY = """
import logging
class _Span:
    def __enter__(self): return self
    def __exit__(self, *_args): return False
    def set_attribute(self, *_args): pass
class _Tracer:
    def start_as_current_span(self, _name, **_options): return _Span()
def get_tracer(_name): return _Tracer()
def get_logger(name): return logging.getLogger(name)
"""


def _wrangler() -> Path:
    for folder in Path(__file__).resolve().parents:
        if (script := folder / "node_modules/wrangler/bin/wrangler.js").is_file():
            return script
    raise AssertionError("wrangler is not installed; run npm ci")


def stage(folder: Path, frontend: Path | None = None) -> None:
    """Lay the bundle out as ``.ci/vendor_cf_worker.sh`` does, from this checkout.

    With the build of the *frontend* where that script and wrangler's own build
    command put it, or without one.
    """
    skip = shutil.ignore_patterns("__pycache__", "static", "frontend")
    shutil.copytree(PACKAGE_ROOT / "src", folder / "src", ignore=skip)
    vendored = folder / "python_modules/provide"
    packages = PACKAGE_ROOT.parent
    for source in (
        packages / "provide-uterm-server/src/provide/uterm",
        packages / "provide-uterm/src/provide/uterm",
    ):
        shutil.copytree(source, vendored / "uterm", ignore=skip, dirs_exist_ok=True)
    shutil.copytree(PACKAGE_ROOT / "src/provide/uterm/cloudflare", vendored / "uterm/cloudflare", ignore=skip)
    if frontend is not None:
        shutil.copytree(frontend, vendored / "uterm/server/frontend")
        shutil.copytree(frontend, folder / "src/provide/uterm/cloudflare/ui/static")
    (vendored / "telemetry").mkdir()
    (vendored / "telemetry/__init__.py").write_text(_TELEMETRY, encoding="utf-8")
    for package in (vendored, vendored / "uterm"):
        (package / "__init__.py").write_text("", encoding="utf-8")

    config = tomllib.loads((PACKAGE_ROOT / "wrangler.toml").read_text(encoding="utf-8"))
    for of_the_deployment in ("account_id", "build", "vars", "routes", "observability", "dev"):
        config.pop(of_the_deployment, None)
    for namespace in config["kv_namespaces"]:
        namespace.pop("preview_id", None)
        namespace["id"] = "local"
    (folder / "wrangler.json").write_text(json.dumps(config), encoding="utf-8")


class Peer:
    """One end of a WebSocket to the deployment."""

    def __init__(self, socket: Any) -> None:
        self.socket = socket
        self._frames: list[dict[str, Any]] = []

    async def next(self, kind: str, *, timeout_s: float = FRAME_TIMEOUT_S, **fields: Any) -> dict[str, Any]:
        """The next frame of a kind that has these fields. The ones before it are passed over."""
        async with asyncio.timeout(timeout_s):
            while True:
                while self._frames:
                    frame = self._frames.pop(0)
                    if frame.get("type") == kind and all(frame.get(k) == v for k, v in fields.items()):
                        return frame
                self._frames.extend(decode(await self.socket.recv()))

    async def rest(self, wait_s: float = 0.5) -> list[dict[str, Any]]:
        """Every frame that arrives in the meantime and was not taken."""
        try:
            async with asyncio.timeout(wait_s):
                while True:
                    self._frames.extend(decode(await self.socket.recv()))
        except (TimeoutError, websockets.ConnectionClosed):
            taken, self._frames = self._frames, []
            return taken

    async def say(self, message: str | bytes | dict[str, Any]) -> None:
        await self.socket.send(encode_control_frame(message) if isinstance(message, dict) else message)

    async def close(self) -> tuple[int, float]:
        """Close it, and say with which code and after how long the other end answered."""
        asked = time.monotonic()
        await self.socket.close()
        return self.socket.close_code, time.monotonic() - asked

    def drop(self) -> None:
        """Break the connection off without saying so."""
        self.socket.transport.abort()

    async def gone(self) -> int:
        """Wait until the other end closes it. @returns its code.

        Not until the connection ends: wrangler's proxy keeps that for another
        ten seconds, when the object has long let go of the socket.
        """
        async with asyncio.timeout(FRAME_TIMEOUT_S):
            while self.socket.protocol.close_rcvd is None:
                await asyncio.sleep(0.01)
        return int(self.socket.protocol.close_rcvd.code)


class LocalWorkerd:
    """A running deployment."""

    def __init__(self, origin: str, state: Path, read_log: Callable[[], str]) -> None:
        self.origin = origin
        self._state = state
        self.log = read_log

    def ask(
        self,
        path: str,
        *,
        method: str = "GET",
        token: str | None = None,
        body: object = None,
        headers: dict[str, str] | None = None,
    ) -> tuple[int, Any]:
        """Make a request. @returns the status, and the body as far as it is JSON."""
        sent = {**(headers or {}), **({"Authorization": f"Bearer {token}"} if token else {})}
        data = None if body is None else json.dumps(body).encode()
        if data is not None:
            sent.setdefault("Content-Type", "application/json")
        request = urllib.request.Request(  # noqa: S310 - the loopback workerd
            f"{self.origin}{path}", data=data, headers=sent, method=method
        )
        try:
            with urllib.request.urlopen(request, timeout=30) as response:  # noqa: S310
                status, raw = response.status, response.read()
        except urllib.error.HTTPError as refused:
            status, raw = refused.code, refused.read()
        try:
            return status, json.loads(raw)
        except ValueError:
            return status, raw

    async def connect(self, path: str, token: str | None = None, **headers: str) -> Peer:
        sent = {**headers, **({"Authorization": f"Bearer {token}"} if token else {})}
        socket = await websockets.connect(
            self.origin.replace("http", "ws", 1) + path,
            additional_headers=sent,
            ping_interval=None,
            close_timeout=15,
            max_size=None,
        )
        return Peer(socket)

    async def refused(self, path: str, token: str | None = None, **headers: str) -> int:
        """With which status an upgrade is turned down, or 101."""
        try:
            peer = await self.connect(path, token, **headers)
        except websockets.InvalidStatus as refusal:
            return refusal.response.status_code
        peer.drop()
        return 101

    async def worker(self, session_id: str) -> Peer:
        return await self.connect(f"/ws/worker/{session_id}/term", WORKER_TOKEN)

    async def browser(self, session_id: str, token: str) -> Peer:
        return await self.connect(f"/ws/browser/{session_id}/term", token)

    def objects(self) -> int:
        """How many sessions' objects have a database on the disk."""
        return sum(path.name != "metadata.sqlite" for path in self._state.glob("v3/do/*/*.sqlite"))


@contextmanager
def local_workerd(jwks_url: str, *, frontend: Path | None = None, **settings: str) -> Iterator[LocalWorkerd]:
    """Run the deployment, with some of its settings changed."""
    node = shutil.which("node")
    assert node is not None, "node is required to run wrangler"
    variables = {
        "ENVIRONMENT": "production",
        "AUTH_MODE": "jwt",
        "JWT_JWKS_URL": jwks_url,
        "JWT_ISSUER": ISSUER,
        "JWT_AUDIENCE": AUDIENCE,
        "WORKER_BEARER_TOKEN": WORKER_TOKEN,
        **settings,
    }
    with tempfile.TemporaryDirectory(prefix="uterm-cf-workerd-") as name:
        folder = Path(name)
        stage(folder, frontend)
        state = folder / "state"
        command = [node, str(_wrangler()), "dev", "--local", "--config", str(folder / "wrangler.json")]
        command += ["--ip", "127.0.0.1", "--port", "0", "--inspector-port", "0", "--persist-to", str(state)]
        command += ["--show-interactive-dev-session", "false"]
        command += [word for key, value in variables.items() for word in ("--var", f"{key}:{value}")]
        log_path = folder / "wrangler.log"

        def read_log() -> str:
            return log_path.read_text(encoding="utf-8", errors="replace")

        with log_path.open("w", encoding="utf-8") as log:
            process = dev_server.start(
                command,
                cwd=folder,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                # Nothing of what this process knows: it may be somebody's secrets.
                env={
                    "PATH": os.environ["PATH"],
                    "HOME": str(folder),
                    "TMPDIR": str(folder),
                    "CI": "1",
                    "CLOUDFLARE_CF_FETCH_ENABLED": "false",
                    "WRANGLER_SEND_METRICS": "false",
                    "WRANGLER_SEND_ERROR_REPORTS": "false",
                    "WRANGLER_REGISTRY_PATH": str(folder / "registry"),
                    "WRANGLER_LOG_PATH": str(folder / "logs"),
                },
            )
            try:
                yield LocalWorkerd(_origin(process, read_log), state, read_log)
            finally:
                dev_server.stop(process)


def _origin(process: subprocess.Popen[Any], read_log: Callable[[], str]) -> str:
    deadline = time.monotonic() + START_TIMEOUT_S
    while time.monotonic() < deadline:
        if (ready := _READY.search(read_log())) is not None:
            return ready.group(1)
        if process.poll() is not None:
            break
        time.sleep(_POLL_S)
    raise AssertionError(f"wrangler dev did not start:\n{read_log()[-8000:]}")
