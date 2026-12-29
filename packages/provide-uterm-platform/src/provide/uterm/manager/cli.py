#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""CLI entry point for a standalone swarm manager (uterm-manager)."""

from __future__ import annotations

import asyncio
import sys


def _configure_diagnostics(level: str) -> None:
    from provide.telemetry import TelemetryConfig
    from provide.telemetry.logger.core import configure_logging

    config = TelemetryConfig.from_env()
    config.logging.module_levels["provide.uterm.manager"] = level.upper()
    configure_logging(config, force=True)


def main() -> None:
    """Run a bare swarm manager without game plugins."""
    from provide.uterm.manager.app import create_manager_app
    from provide.uterm.manager.config import ManagerConfig

    config = ManagerConfig()

    # Simple CLI arg parsing (--host, --port, --log-level)
    args = sys.argv[1:]
    if args in (["--help"], ["-h"]):
        print("Usage: uterm-manager [--host HOST] [--port PORT] [--log-level LEVEL]")
        print("Manager diagnostics: trace, debug, info, warn, error, critical (aliases warning, fatal)")
        return
    explicit = False
    i = 0
    while i < len(args):
        if args[i] == "--host" and i + 1 < len(args):
            config.host = args[i + 1]
            i += 2
        elif args[i] == "--port" and i + 1 < len(args):
            config.port = int(args[i + 1])
            i += 2
        elif args[i] == "--log-level":
            if i + 1 >= len(args):
                raise SystemExit("--log-level requires a value")
            level = args[i + 1].strip().lower()
            level = {"warn": "warning", "fatal": "critical"}.get(level, level)
            if level not in {"trace", "debug", "info", "warning", "error", "critical"}:
                raise SystemExit("invalid --log-level")
            config.log_level = level
            explicit = True
            i += 2
        else:
            i += 1

    if explicit:
        _configure_diagnostics(config.log_level)
    _app, manager = create_manager_app(config)
    asyncio.run(manager.run())


if __name__ == "__main__":  # pragma: no cover - module entrypoint
    main()
