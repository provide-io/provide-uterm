#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Subprocess server launcher for multi-backend Playwright parity.

Select backend with env ``UTERM_TEST_BACKEND`` = ``python`` | ``go`` | ``csharp`` | ``rust`` |
``typescript``.
Test-only hooks require ``UTERM_TEST_MODE=1`` on the child process (never default).
"""

from __future__ import annotations

import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
from collections.abc import Generator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

REPO_ROOT = Path(__file__).resolve().parents[4]
FRONTEND_DIR = REPO_ROOT / "packages" / "provide-uterm-server" / "src" / "provide" / "uterm" / "server" / "frontend"

#: Where ``make -C packages/provide-uterm-<port> build-server`` leaves the ``uterm``
#: command of a port; the TypeScript one runs from source. Only ever that one is started: ``go run``, ``dotnet run``
#: and ``cargo run`` would build inside the start-up wait, and the first two do
#: not pass on the signal that ends them, so their server outlived the tests.
PORT_COMMANDS = {
    "go": REPO_ROOT / "packages" / "provide-uterm-go" / "bin" / "uterm",
    "csharp": REPO_ROOT / "packages/provide-uterm-csharp/cmd/Uterm/bin/Release/net10.0/uterm.dll",
    "rust": REPO_ROOT / "packages" / "provide-uterm-rust" / "target" / "release" / "uterm",
    "typescript": REPO_ROOT / "packages" / "provide-uterm-ts" / "bin" / "uterm-ts.mjs",
}

#: What runs the command of a port that is no program of its own.
RUNNERS = {"csharp": ["dotnet"], "typescript": ["node"]}

#: The ports that say where they listen: the system can pick their port, and
#: nothing can take it in between.
ANNOUNCING_BACKENDS = ("rust", "typescript")

WORKER_BEARER = "parity-test-worker-token"

#: The language ports: always a subprocess, never the in-process TermHub.
PORT_BACKENDS = tuple(PORT_COMMANDS)
BACKENDS = ("python", *PORT_BACKENDS)


#: What the server is for: the hijack suites sign in with the dev token and use
#: a session of their own.
SUITE_CONFIG = f"""
[auth]
mode = "dev_token"
worker_bearer_token = "{WORKER_BEARER}"

[ui]
app_path = "/app"
assets_path = "/ui"

[[sessions]]
session_id = "demo"
display_name = "Demo"
connector_type = "shell"
visibility = "public"
owner = "dev-user"
"""

#: The dashboard verifies that a presence update keeps the original socket.
#: Only this fixture opts the reference shell into viewer counts.
REFERENCE_CONFIG = f"""
[auth]
mode = "header"
header_mode_acknowledged = true
worker_bearer_token = "{WORKER_BEARER}"

[recording]
enabled_by_default = true

[[sessions]]
session_id = "provide-shell"
display_name = "Provide Shell"
connector_type = "shell"
input_mode = "open"
auto_start = true
tags = ["shell", "reference"]
presence = true
"""


@dataclass(frozen=True)
class BackendServer:
    base_url: str
    jwt: str
    token_path: Path


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _write_config(run_dir: Path, port: int, config: str) -> Path:
    """The configuration every backend is started with; port 0 lets it pick one."""
    server = f"""
[server]
host = "127.0.0.1"
port = {port}
public_base_url = "http://127.0.0.1:{port}"
"""
    path = run_dir / "server.toml"
    path.write_text(server + config, encoding="utf-8")
    return path


def stop_uvicorn_thread(
    server: Any,
    thread: threading.Thread,
    *,
    graceful: float = 5.0,
    forced: float = 5.0,
) -> None:
    """Stop a threaded ``uvicorn.Server`` under a hard upper bound.

    ``should_exit`` only requests a *graceful* shutdown, and uvicorn's
    ``timeout_graceful_shutdown`` defaults to ``None`` — it then waits forever
    for open connections to drain.  A browser WebSocket whose client socket
    outlives the page (Chromium's network process can hold the socket after the
    context is closed) never drains, so ``thread.join(timeout=...)`` silently
    returns with the loop still running and every upstream connection the
    server was proxying still open.  Escalating to ``force_exit`` makes the
    shutdown deterministic instead of leaving the caller to discover the
    leftovers in a later, unbounded teardown step.
    """
    server.should_exit = True
    thread.join(timeout=graceful)
    if thread.is_alive():
        server.force_exit = True
        thread.join(timeout=forced)


def backend_name() -> str:
    """The backend asked for.

    An unknown one is an error: read as ``python``, it would report a pass for a
    server that never ran.
    """
    name = os.environ.get("UTERM_TEST_BACKEND", "python").strip().lower() or "python"
    if name not in BACKENDS:
        raise ValueError(f"unknown UTERM_TEST_BACKEND={name!r} (one of {', '.join(BACKENDS)})")
    return name


def subprocess_backend() -> bool:
    """Whether the suites run against a real server process.

    Every language port does; the Python one only under ``UTERM_MULTI_BACKEND``.
    """
    multi = os.environ.get("UTERM_MULTI_BACKEND", "").strip().lower() in ("1", "true", "yes")
    return backend_name() in PORT_BACKENDS or multi


def port_command(backend: str) -> list[str]:
    """How to run the built ``uterm`` command of a language port."""
    command = PORT_COMMANDS[backend]
    if not command.is_file():
        raise RuntimeError(f"{command} is not built: run `make -C packages/provide-uterm-{backend} build-server`")
    return [*RUNNERS.get(backend, []), str(command)]


def build_server_cmd(config_path: Path) -> list[str]:
    backend = backend_name()
    if backend == "python":
        return [sys.executable, "-m", "provide.uterm.server.cli", "--config", str(config_path)]
    return [*port_command(backend), "server", "--config", str(config_path), "--frontend-dir", str(FRONTEND_DIR)]


def build_proxy_cmd(telnet_port: int, port: int) -> list[str]:
    """``uterm proxy`` of the backend, for a telnet host on loopback."""
    backend = backend_name()
    if backend == "python":
        # What the installed `uterm` script runs.
        command = [sys.executable, "-c", "from provide.uterm.cli import main; main()"]
    else:
        command = port_command(backend)
    command += ["proxy", "127.0.0.1", str(telnet_port), "--bind", "127.0.0.1", "--port", str(port)]
    # Python's finds the frontend in its own package.
    return command if backend == "python" else [*command, "--frontend-dir", str(FRONTEND_DIR)]


def _wait_for_token(path: Path, deadline: float) -> str:
    while time.monotonic() < deadline:
        if path.is_file() and path.stat().st_size > 0:
            token = path.read_text(encoding="utf-8").strip()
            if token:
                return token
        time.sleep(0.05)
    raise RuntimeError(f"dev token not written to {path} within deadline")


def isolated_env(home: Path) -> dict[str, str]:
    """The environment of a child: nothing it reads or writes is the developer's."""
    env = os.environ.copy()
    env["HOME"] = str(home)
    env["XDG_CONFIG_HOME"] = str(home / "config")
    env["XDG_CACHE_HOME"] = str(home / "cache")
    env["XDG_DATA_HOME"] = str(home / "data")
    env["XDG_STATE_HOME"] = str(home / "state")
    env["UTERM_DEV_TOKEN_PATH"] = str(home / "dev-token.jwt")
    return env


def announced_url(log: Path, prefix: str) -> str | None:
    """The address in the finished line of *log* that starts with *prefix*, once it is there."""
    for line in log.read_text(encoding="utf-8", errors="replace").splitlines(keepends=True):
        if line.startswith(prefix) and line.endswith("\n"):
            return line.removeprefix(prefix).strip()
    return None


def stop_process(proc: subprocess.Popen[bytes]) -> None:
    """End *proc*, by force if asking is not enough."""
    proc.terminate()
    try:
        proc.wait(timeout=8)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=3)


def _port_of(url: str) -> int:
    return urlsplit(url).port or 0


def _accepts(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.15):
            return True
    except OSError:
        return False


@contextmanager
def spawn_backend_server(config: str = SUITE_CONFIG) -> Generator[BackendServer, None, None]:
    """Yield a live server with base URL + minted JWT for browser WS auth.

    Only the dev-token mode mints one; for another the JWT is empty.
    """
    backend = backend_name()
    run_dir = Path(tempfile.mkdtemp(prefix="uterm-backend-"))
    # Never use PIPE without a reader: a chatty server fills the OS pipe buffer
    # and the child blocks on write → WebSocket handshakes hang mid-suite (CI).
    err_path = run_dir / "stderr"
    proc: subprocess.Popen[bytes] | None = None
    try:
        port = 0 if backend in ANNOUNCING_BACKENDS else _free_port()
        config_path = _write_config(run_dir, port, config)
        env = isolated_env(run_dir)
        token_path = Path(env["UTERM_DEV_TOKEN_PATH"])
        env["UTERM_TEST_MODE"] = "1"
        env.setdefault("UTERM_HEADER_MODE_ACK", "1")
        with err_path.open("wb") as err_fh:
            proc = subprocess.Popen(
                build_server_cmd(config_path),
                cwd=str(REPO_ROOT),
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=err_fh,
            )
        deadline = time.monotonic() + 45.0
        base_url = None if port == 0 else f"http://127.0.0.1:{port}"
        while True:
            if time.monotonic() > deadline:
                raise RuntimeError(f"backend {backend!r} failed to start within 45s: {err_path.read_bytes()[:2000]!r}")
            if proc.poll() is not None:
                raise RuntimeError(f"backend {backend!r} exited {proc.returncode}: {err_path.read_bytes()[:2000]!r}")
            if base_url is None:
                base_url = announced_url(err_path, "uterm server listening on ")
            if base_url is not None and _accepts(_port_of(base_url)):
                break
            time.sleep(0.1)
        dev_login = tomllib.loads(config).get("auth", {}).get("mode") == "dev_token"
        jwt = _wait_for_token(token_path, deadline) if dev_login else ""
        yield BackendServer(base_url=base_url, jwt=jwt, token_path=token_path)
    finally:
        if proc is not None:
            stop_process(proc)
        # Teardown is best effort; leftovers must not mask the test result.
        shutil.rmtree(run_dir, ignore_errors=True)


@contextmanager
def spawn_proxy(telnet_port: int) -> Generator[str, None, None]:
    """Yield the address of the page ``uterm proxy`` serves for a telnet host on loopback."""
    run_dir = Path(tempfile.mkdtemp(prefix="uterm-proxy-"))
    out_path = run_dir / "stdout"
    err_path = run_dir / "stderr"
    proc: subprocess.Popen[bytes] | None = None
    try:
        # Python's says the port it was given; the ports say the one they got.
        port = _free_port() if backend_name() == "python" else 0
        env = isolated_env(run_dir)
        env["PYTHONUNBUFFERED"] = "1"
        with out_path.open("wb") as out_fh, err_path.open("wb") as err_fh:
            proc = subprocess.Popen(
                build_proxy_cmd(telnet_port, port),
                cwd=str(REPO_ROOT),
                env=env,
                stdout=out_fh,
                stderr=err_fh,
            )
        deadline = time.monotonic() + 15.0
        # The ports listen before they say so, Python after.
        while (url := announced_url(out_path, "  terminal   ")) is None or not _accepts(_port_of(url)):
            if proc.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError(f"uterm proxy did not start: {err_path.read_bytes()[:2000]!r}")
            time.sleep(0.05)
        yield url
    finally:
        if proc is not None:
            stop_process(proc)
        shutil.rmtree(run_dir, ignore_errors=True)
