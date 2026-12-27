#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""OpenTelemetry tracing for API operations via provide.telemetry."""

from __future__ import annotations

from typing import Any

from provide.telemetry import get_tracer, inject_traceparent, should_allow
from provide.telemetry.logger.context import get_context

_tracer = get_tracer("provide.uterm.server")


def inject_trace_context(headers: dict[str, str]) -> None:
    """Propagate the active trace and preserve the inbound sampling decision on this trace."""
    if not should_allow("context"):
        return
    parent = inject_traceparent({}).get("traceparent")
    if parent is None:
        return
    incoming = get_context().get("traceparent")
    # The SDK's context-only path uses 01 for a synthetic span. When it belongs
    # to an incoming trace we also have the original flags.
    if isinstance(incoming, str) and len(incoming) == 55 and incoming[:36] == parent[:36]:
        flags = incoming[-2:]
        if all(c in "0123456789abcdef" for c in flags):
            parent = parent[:-2] + flags
    headers["traceparent"] = parent


def span(name: str, **attributes: Any) -> _SpanContext:
    """Create a tracing span context manager with attributes."""
    return _SpanContext(_tracer.start_as_current_span(name), attributes)


class _SpanContext:
    """Wrapper to set attributes on span entry."""

    def __init__(self, cm: Any, attributes: dict[str, Any]) -> None:
        self._cm = cm
        self._attributes = attributes
        self._span: Any = None

    def __enter__(self) -> Any:
        self._span = self._cm.__enter__()
        set_attr = getattr(self._span, "set_attribute", None)
        if callable(set_attr):
            for k, v in self._attributes.items():
                if v is not None:
                    set_attr(k, str(v))
        return self._span

    def __exit__(self, *args: Any) -> Any:
        return self._cm.__exit__(*args)

    async def __aenter__(self) -> Any:
        return self.__enter__()

    async def __aexit__(self, *args: Any) -> Any:
        return self.__exit__(*args)
