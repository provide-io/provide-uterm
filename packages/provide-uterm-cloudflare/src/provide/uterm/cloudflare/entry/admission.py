#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who gets through to a session's Durable Object.

Whoever asks an object anything wakes it, and an object nobody ever asked for
begins to exist by it. So the Worker sees to it first that the caller has
something that may let him in. The object decides again: it alone knows whom
the session is for, and the last digests of its tokens while the registry fails.
"""

from __future__ import annotations

from provide.uterm.cloudflare.entry.auth import _read_header, _require_jwt
from provide.uterm.cloudflare.entry.fallback_stubs import (
    CloudflareConfig,
    Response,
    extract_bearer_or_cookie,
    json_response,
)
from provide.uterm.cloudflare.state.registry import entry_has_digest_of
from provide.uterm.same_secret import same_secret

_AGENT_PREFIXES = ("/ws/worker/", "/ws/raw/", "/tunnel/")
_WORKER_TOKENS = ("worker_token_hash",)


def _has_share_cookie(request: object, session_id: str) -> bool:
    return f"uterm_tunnel_{session_id}=" in _read_header(request, "Cookie", "cookie")


async def turn_away(
    request: object, env: object, config: CloudflareConfig, path: str, session_id: str
) -> Response | None:
    """The refusal for a caller of a session's own routes, or ``None`` if he may ask the object."""
    worker_bearer = str(config.worker_bearer_token or "")  # ty:ignore[unresolved-attribute]
    upgrade = _read_header(request, "Upgrade", "upgrade").lower() == "websocket"
    if upgrade and worker_bearer and path.startswith(_AGENT_PREFIXES):
        token = extract_bearer_or_cookie(request)
        if token and (
            same_secret(token, worker_bearer) or await entry_has_digest_of(env, session_id, token, _WORKER_TOKENS)
        ):
            return None
        return json_response({"error": "worker authentication required"}, status=403)
    if _has_share_cookie(request, session_id):
        from provide.uterm.cloudflare.api._tunnel_api import resolve_share_context

        if await resolve_share_context(request, env, session_id, config) is not None:
            return None
    return await _require_jwt(request, config)


__all__ = ["turn_away"]
