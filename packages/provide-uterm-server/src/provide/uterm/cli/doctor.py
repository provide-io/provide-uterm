#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm doctor`` — environment and installation diagnostics.

Checks Python version, PTY support, ``provide-uterm-server`` and built
frontend assets, default port availability, and dev-token file permissions.
Exits 0 unless a required dependency is broken.
"""

from __future__ import annotations

import importlib
import importlib.metadata
import json
import os
import socket
import stat
import sys
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Literal

from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server.app.assets import _validate_frontend_assets
from provide.uterm.server.dev_idp import _resolved_token_path

if TYPE_CHECKING:
    import argparse

CheckStatus = Literal["PASS", "WARN", "FAIL"]


@dataclass(frozen=True, slots=True)
class DoctorCheck:
    """Result of a single diagnostic check."""

    name: str
    status: CheckStatus
    detail: str


def _check_python_version() -> DoctorCheck:
    info = sys.version_info
    ver = f"{info.major}.{info.minor}.{info.micro}"
    if (info.major, info.minor) >= (3, 11):
        return DoctorCheck("python", "PASS", f"Python {ver} (>= 3.11)")
    return DoctorCheck("python", "FAIL", f"Python {ver} is unsupported; requires >= 3.11")


def _check_pty_support() -> DoctorCheck:
    try:
        pty_mod = importlib.import_module("pty")
        master, slave = pty_mod.openpty()
        try:
            return DoctorCheck("pty", "PASS", "POSIX PTY allocation works")
        finally:
            os.close(master)
            os.close(slave)
    except (ImportError, OSError, AttributeError) as exc:
        return DoctorCheck("pty", "WARN", f"PTY unavailable: {exc}")


def _check_server_package() -> DoctorCheck:
    missing: list[str] = []
    for mod in ("provide.uterm.server", "fastapi", "uvicorn"):
        try:
            importlib.import_module(mod)
        except ImportError:
            missing.append(mod)
    if missing:
        return DoctorCheck("server", "FAIL", f"missing required package(s): {', '.join(missing)}")
    try:
        version = importlib.metadata.version("provide-uterm-server")
    except importlib.metadata.PackageNotFoundError:
        version = "editable/unknown"
    return DoctorCheck("server", "PASS", f"provide-uterm-server {version} (fastapi + uvicorn ready)")


def _check_frontend_assets() -> DoctorCheck:
    try:
        _validate_frontend_assets()
    except RuntimeError as exc:
        return DoctorCheck("frontend", "WARN", f"{exc} (UI disabled; API-only mode still works)")
    return DoctorCheck("frontend", "PASS", "built frontend assets present")


def _check_port_available(port: int, host: str = "127.0.0.1") -> DoctorCheck:
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        sock.bind((host, port))
        return DoctorCheck("port", "PASS", f"{host}:{port} is available")
    except OSError as exc:
        return DoctorCheck("port", "WARN", f"{host}:{port} in use ({exc.strerror or exc})")
    finally:
        sock.close()


def _check_dev_token_permissions() -> DoctorCheck:
    path = _resolved_token_path(None)
    try:
        mode = stat.S_IMODE(path.stat().st_mode)
    except FileNotFoundError:
        return DoctorCheck("dev-token", "PASS", f"{path} not present (created on `uterm server` start)")
    except OSError as exc:
        return DoctorCheck("dev-token", "WARN", f"cannot stat {path}: {exc}")
    if mode & 0o077:
        return DoctorCheck(
            "dev-token",
            "WARN",
            f"{path} has mode {mode:04o}; tighten with `chmod 600 {path}`",
        )
    return DoctorCheck("dev-token", "PASS", f"{path} (mode {mode:04o})")


def run_doctor_checks(*, port: int = TerminalDefaults.SERVER_PORT) -> list[DoctorCheck]:
    """Run all ``uterm doctor`` checks and return their results."""
    return [
        _check_python_version(),
        _check_pty_support(),
        _check_server_package(),
        _check_frontend_assets(),
        _check_port_available(port),
        _check_dev_token_permissions(),
    ]


def format_doctor_report(checks: list[DoctorCheck]) -> str:
    """Format diagnostic checks into a concise pass/warn/fail table."""
    name_width = max((len(c.name) for c in checks), default=8)
    lines = [f"[{c.status:<4}] {c.name:<{name_width}}  {c.detail}" for c in checks]
    return "\n".join(lines)


def _cmd_doctor(args: argparse.Namespace) -> None:
    """Execute ``uterm doctor`` and exit 0 unless a required check failed."""
    checks = run_doctor_checks(port=int(args.port))
    ok = all(check.status != "FAIL" for check in checks)
    if args.json:
        rows = [
            {"name": "runtime" if c.name == "python" else c.name, "status": c.status, "message": c.detail}
            for c in checks
        ]
        print(json.dumps({"ok": ok, "checks": rows}))
    else:
        print(format_doctor_report(checks))
    sys.exit(0 if ok else 1)


def _port(value: str) -> int:
    port = int(value)
    if not 0 <= port <= 65535:
        raise ValueError("expected a port between 0 and 65535")
    return port


def add_doctor_subcommand(sub: Any) -> None:
    """Register the ``doctor`` subcommand on the ``uterm`` CLI."""
    doctor_p = sub.add_parser(
        "doctor",
        help="check environment, frontend assets, port availability, and token permissions",
        description="Run environment and installation diagnostics for provide-uterm.",
    )
    doctor_p.add_argument(
        "--port",
        type=_port,
        default=TerminalDefaults.SERVER_PORT,
        help=f"server port to check for availability (default: {TerminalDefaults.SERVER_PORT})",
    )
    doctor_p.add_argument("--json", action="store_true", help="print a machine-readable diagnostic report")
    doctor_p.set_defaults(func=_cmd_doctor)
