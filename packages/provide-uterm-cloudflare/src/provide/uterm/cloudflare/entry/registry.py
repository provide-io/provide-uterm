#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Worker registration: route-pattern matching, ``Default`` handler class.

Defines the worker-id extractor used by the DO proxy path and the
``Default`` ``WorkerEntrypoint`` subclass that Cloudflare's Pyodide
validation phase detects as the registered HTTP handler.
"""

from __future__ import annotations

import re

from provide.telemetry import get_logger
from provide.uterm.cloudflare._session_ids import SESSION_ID, names_a_session
from provide.uterm.cloudflare.entry.fallback_stubs import (
    CloudflareConfig,
    WorkerEntrypoint,
    _import_error,
)
from provide.uterm.cloudflare.entry.handlers import _route_request
from provide.uterm.cloudflare.entry.security import _apply_security_headers

logger = get_logger(__name__)

_NATIVE_DO_ROUTE_PATTERNS = (
    re.compile(rf"^/ws/browser/(?P<worker_id>{SESSION_ID})/term$"),
    re.compile(rf"^/ws/worker/(?P<worker_id>{SESSION_ID})/term$"),
    re.compile(rf"^/ws/raw/(?P<worker_id>{SESSION_ID})/term$"),
    re.compile(rf"^/tunnel/(?P<worker_id>{SESSION_ID})$"),
    re.compile(rf"^/worker/(?P<worker_id>{SESSION_ID})/hijack(?:/.*)?$"),
    re.compile(rf"^/worker/(?P<worker_id>{SESSION_ID})/(?:input_mode|disconnect_worker)$"),
)


def _extract_worker_id(path: str) -> str | None:
    """Return the worker-id captured by any DO-proxied route, or ``None``."""
    for pattern in _NATIVE_DO_ROUTE_PATTERNS:
        match = pattern.fullmatch(path)
        if match and names_a_session(match.group("worker_id")):
            return str(match.group("worker_id"))
    return None


class Default(WorkerEntrypoint):  # type: ignore[misc]
    """Default HTTP handler exposed to the Cloudflare Workers runtime."""

    async def fetch(self, request: object) -> object:
        if not hasattr(self, "_config"):
            if _import_error:  # pragma: no cover
                logger.error("IMPORT_FALLBACK:\n%s", _import_error)  # pragma: no cover
            self._config = CloudflareConfig.from_env(self.env)  # ty:ignore[unresolved-attribute]
        response = await _route_request(request, self.env, self._config)
        if getattr(response, "status", None) != 101:
            _apply_security_headers(response, self._config)
        return response


ProvideTerminalCloudflareWorker = Default


__all__ = [
    "Default",
    "ProvideTerminalCloudflareWorker",
    "_extract_worker_id",
]
