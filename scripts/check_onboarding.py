#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise the public onboarding path of a real CLI and server on loopback.

Run after building the web assets and the same binaries used by the browser
suites. See demo/onboarding/README.md for setup and installed-package usage.
"""

from __future__ import annotations

import argparse
import http.client
import json
import os
import re
import runpy
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from contextlib import closing, contextmanager
from http.cookies import CookieError, SimpleCookie
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterator

PACKAGES = Path(__file__).resolve().parents[1] / "packages"
FRONTEND = PACKAGES / "provide-uterm-server/src/provide/uterm/server/frontend"
COMMANDS = {
    "rust": PACKAGES / "provide-uterm-rust/target/release/uterm",
    "python": None,
    "go": PACKAGES / "provide-uterm-go/bin/uterm",
    "csharp": PACKAGES / "provide-uterm-csharp/cmd/Uterm/bin/Release/net10.0/uterm.dll",
    "typescript": PACKAGES / "provide-uterm-ts/bin/uterm-ts.mjs",
}
LANGUAGES = {"rust": "Rust", "python": "Python", "go": "Go", "csharp": "C#", "typescript": "TypeScript"}
HOST = "127.0.0.1"
DOCTOR_CHECK = PACKAGES.parent / "ci/check_doctor_report.py"


class OnboardingError(Exception):
    """Messages here can appear in a recording. Never include subprocess output."""


def require(ok: bool, message: str) -> None:
    if not ok:
        raise OnboardingError(message)


def command(backend: str, cli: Path | None) -> list[str]:
    binary = cli or COMMANDS[backend]
    if binary is None:
        found = shutil.which("uterm")
        if not found:
            raise OnboardingError("Python uterm is missing from PATH")
        binary = Path(found)
    require(binary.is_file(), f"Build or install the {backend} CLI first")
    launcher = {".dll": ["dotnet"], ".mjs": ["node"]}.get(binary.suffix, [])
    return [*launcher, str(binary.absolute())]


def environment(home: Path) -> dict[str, str]:
    keys = ("PATH", "SystemRoot", "DOTNET_ROOT", "DOTNET_ROLL_FORWARD", "LANG")
    return {
        **{k: os.environ[k] for k in keys if k in os.environ},
        "HOME": str(home),
        "USERPROFILE": str(home),
        "USER": "uterm-test",
        "LOGNAME": "uterm-test",
        "TMPDIR": str(home),
        "XDG_CONFIG_HOME": str(home / "config"),
        "XDG_CACHE_HOME": str(home / "cache"),
        "XDG_DATA_HOME": str(home / "data"),
        "XDG_STATE_HOME": str(home / "state"),
        "UTERM_DEV_TOKEN_PATH": str(home / "dev_token"),
        "DOTNET_CLI_TELEMETRY_OPTOUT": "1",
        "DOTNET_NOLOGO": "1",
    }


def run(cmd: list[str], env: dict[str, str], *args: str) -> str:
    result = subprocess.run(
        [*cmd, *args],
        cwd=env["HOME"],
        env=env,
        timeout=30,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    require(result.returncode == 0, f"{args[0]} exited with code {result.returncode}")
    return result.stdout.decode()


def report_version(backend: str, cmd: list[str], env: dict[str, str]) -> None:
    version = (PACKAGES.parent / "VERSION").read_text(encoding="utf-8").strip()
    expected = f"uterm {version} ({LANGUAGES[backend]})"
    output = run(cmd, env, "--version").splitlines()
    require(output == [expected], f"Unexpected {backend} CLI version or language")
    require(run(cmd, env, "-V").splitlines() == output, "Version flags disagree")
    print(output[0], flush=True)


def report_doctor(output: str) -> None:
    data = json.loads(output)
    healthy = runpy.run_path(str(DOCTOR_CHECK))["healthy"]
    require(healthy(data), "Expected all six successful diagnostics")
    labels = [f"{item['name']} {item['status']}" for item in data["checks"]]
    print("  " + "   ".join(labels[:3]))
    print("  " + "   ".join(labels[3:]))


def ticket_path(origin: str, output: str) -> str:
    line = output.removesuffix("\n").removesuffix("\r")
    path = line.removeprefix(origin)
    require(
        line.startswith(origin) and re.fullmatch(r"/app/\?ticket=[A-Za-z0-9_-]+", path) is not None,
        "Expected one dashboard login link for this server",
    )
    return path


@contextmanager
def server(cmd: list[str], env: dict[str, str], port: int) -> Iterator[None]:
    args = [*cmd, "server", "--host", HOST, "--port", str(port)]
    if "UTERM_FRONTEND_DIR" in env:
        args.extend(["--frontend-dir", env["UTERM_FRONTEND_DIR"]])
    # Keep private startup URLs and request logs off the recorded terminal.
    with subprocess.Popen(
        args,
        cwd=env["HOME"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    ) as proc:
        try:
            deadline = time.monotonic() + 45
            while time.monotonic() < deadline:
                require(proc.poll() is None, "Server stopped before becoming ready")
                if Path(env["UTERM_DEV_TOKEN_PATH"]).is_file():
                    try:
                        with closing(http.client.HTTPConnection(HOST, port, timeout=1)) as httpc:
                            httpc.request("GET", "/readyz")
                            if httpc.getresponse().status == 200:
                                break
                    except (OSError, http.client.HTTPException):
                        pass
                time.sleep(0.1)
            else:
                raise OnboardingError("Server did not become ready")
            require(proc.poll() is None, "Server exited during startup")
            yield
            require(proc.poll() is None, "Server exited unexpectedly")
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=3)


def visit(port: int, path: str) -> None:
    # Connect to the selected loopback port only. No proxy or automatic redirects.
    with closing(http.client.HTTPConnection(HOST, port, timeout=10)) as conn:
        conn.request("GET", path)
        response = conn.getresponse()
        require(response.status == 303 and response.getheader("Location") == "/app/", "Expected dashboard redirect")
        jar = SimpleCookie(response.getheader("Set-Cookie", ""))
        auth = jar.get("uterm_token")
        if not auth or not auth.value or not auth["httponly"] or auth["samesite"].lower() != "strict":
            raise OnboardingError("No private login cookie")
    headers = {"Cookie": auth.OutputString(attrs=[])}
    with closing(http.client.HTTPConnection(HOST, port, timeout=10)) as conn:
        conn.request("GET", "/app/", headers=headers)
        response = conn.getresponse()
        require(response.status == 200 and b"<html" in response.read(65536).lower(), "Dashboard did not load")
        print("  303 redirect followed     /app/ 200     signed in with cookie")
    session = {"session_id": "first-session", "connector_type": "shell"}
    with closing(http.client.HTTPConnection(HOST, port, timeout=10)) as conn:
        conn.request("POST", "/api/sessions", json.dumps(session), {**headers, "Content-Type": "application/json"})
        status = conn.getresponse().status
        require(status in (200, 201), f"Session creation returned HTTP {status}")
        print(f"  POST /api/sessions  {status}")
    with closing(http.client.HTTPConnection(HOST, port, timeout=10)) as conn:
        conn.request("GET", "/api/sessions/first-session", headers=headers)
        response = conn.getresponse()
        require(response.status == 200, f"Session read returned HTTP {response.status}")
        result = json.loads(response.read(65536))
        require(
            isinstance(result, dict) and all(result.get(k) == v for k, v in session.items()),
            "Session did not round-trip",
        )
        print("  GET /api/sessions/first-session  200     connector shell")


def check(backend: str, cli: Path | None, frontend: Path, *, versions_only: bool = False) -> None:
    cmd = command(backend, cli)
    with tempfile.TemporaryDirectory(prefix="onboarding-") as directory:
        env = environment(Path(directory))
        if backend != "python":
            env["UTERM_FRONTEND_DIR"] = str(frontend.resolve())
        executable = "uterm-ts" if backend == "typescript" else "uterm"
        print(f"\n{backend}   /   {executable} --version", flush=True)
        report_version(backend, cmd, env)
        if versions_only:
            return
        with socket.socket() as sock:
            sock.bind((HOST, 0))
            port = sock.getsockname()[1]
        origin = f"http://{HOST}:{port}"
        print("1   uterm doctor --json --port $PORT")
        report_doctor(run(cmd, env, "doctor", "--json", "--port", str(port)))
        print("2   uterm server --host 127.0.0.1 --port $PORT")
        with server(cmd, env, port):
            print("  GET /readyz  200")
            print("3   uterm open --no-browser --url $ORIGIN")
            path = ticket_path(origin, run(cmd, env, "open", "--no-browser", "--url", origin))
            print("  One-time login link received and kept private")
            visit(port, path)
    print("  PASS   server stopped and temporary home removed", flush=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--versions-only", action="store_true", help="Check CLI identities without starting servers")
    parser.add_argument("--backend", choices=["all", *COMMANDS], default="all")
    parser.add_argument("--cli", type=Path, help="Installed CLI file for a single backend")
    parser.add_argument("--frontend-dir", type=Path, default=FRONTEND, help="Browser assets for non-Python servers")
    args = parser.parse_args()
    if args.cli and args.backend == "all":
        parser.error("--cli requires a single --backend")
    for backend in COMMANDS if args.backend == "all" else (args.backend,):
        try:
            check(backend, args.cli, args.frontend_dir, versions_only=args.versions_only)
        except OnboardingError as error:
            print(f"{backend} failed: {error}", file=sys.stderr)
            return 1
        except (OSError, ValueError, CookieError, http.client.HTTPException, subprocess.SubprocessError) as error:
            print(f"{backend} failed: {type(error).__name__}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
