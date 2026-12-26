#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``DELETE /api/sessions``: end many sessions at once."""

from __future__ import annotations

import logging
from typing import Any

from provide.uterm.cloudflare._json_nesting import loads
from provide.uterm.cloudflare.api._ask_session import ask_the_session
from provide.uterm.cloudflare.api._body import NOT_AN_OBJECT, read_json
from provide.uterm.cloudflare.cf_types import Response, json_response
from provide.uterm.cloudflare.state.registry import SESSION_KEY_PREFIX, kv_keys, kv_text

logger = logging.getLogger(__name__)


async def _state(kv: Any, key: str) -> object:
    """The state that a session's entry names."""
    try:
        entry = loads(await kv_text(kv, key) or "null")
    except ValueError:
        return None
    return entry.get("lifecycle_state") if isinstance(entry, dict) else None


async def _delete(request: object, env: Any, kv: Any, key: str) -> bool:
    """Delete the session itself, and then its entry. Not the entry alone: the session would write it anew."""
    session_id = key.removeprefix(SESSION_KEY_PREFIX)
    try:
        response = await ask_the_session(request, env, session_id, "delete", {})
        if int(response.status) != 200:
            return False
        await kv.delete(key)
    except Exception as exc:
        logger.warning("session not deleted session_id=%s: %s", session_id, exc)
        return False
    return True


async def delete_sessions(request: object, env: Any) -> Response:
    """End every session, or those in the state that the filter names. The caller is an admin."""
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return json_response({"error": "SESSION_REGISTRY not configured"}, status=500)
    # A body that cannot be read is no order to delete everything.
    try:
        body = await read_json(request)
    except Exception:
        body = None
    if not isinstance(body, dict):
        return json_response({"error": NOT_AN_OBJECT}, status=422)
    chosen = body.get("filter", {})
    if not isinstance(chosen, dict):
        return json_response({"error": "filter must be an object"}, status=422)
    if chosen.keys() - {"state"}:
        # The edge does not know since when a session has been stopped. Passing
        # over what narrows the choice would delete more than was asked for.
        return json_response({"error": "sessions can only be filtered by state"}, status=422)
    state = chosen.get("state", "")
    if not isinstance(state, str):
        return json_response({"error": "state must be a string"}, status=422)
    state = state.strip()
    keys = [key for key in await kv_keys(kv, SESSION_KEY_PREFIX) if not state or await _state(kv, key) == state]
    failed = [key.removeprefix(SESSION_KEY_PREFIX) for key in keys if not await _delete(request, env, kv, key)]
    answer: dict[str, Any] = {"ok": not failed, "deleted": len(keys) - len(failed)}
    return json_response({**answer, "failed": failed} if failed else answer)
