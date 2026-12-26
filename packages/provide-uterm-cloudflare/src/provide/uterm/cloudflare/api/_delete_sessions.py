#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``DELETE /api/sessions``: end many sessions at once."""

from __future__ import annotations

import logging
from typing import Any

from provide.uterm.cloudflare.api._ask_session import ask_the_session
from provide.uterm.cloudflare.api._body import NOT_AN_OBJECT, read_json
from provide.uterm.cloudflare.auth.access import belongs, runs_the_deployment
from provide.uterm.cloudflare.cf_types import Response, json_response
from provide.uterm.cloudflare.state.registry import SESSION_KEY_PREFIX, kv_keys, kv_text

from provide.uterm.json_nesting import loads

logger = logging.getLogger(__name__)


async def _entry(kv: Any, key: str) -> dict[str, Any]:
    """What the registry has of a session. One that cannot be read is in no state and of no tenant."""
    try:
        entry = loads(await kv_text(kv, key) or "null")
    except ValueError:
        return {}
    return entry if isinstance(entry, dict) else {}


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


async def delete_sessions(request: object, env: Any, principal: Any = None) -> Response:
    """End every session, or those in the state that the filter names.

    The caller is an admin, and what is of another tenant is not theirs to end.
    ``principal=None`` is a deployment where nobody signs in.
    """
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
    all_are_theirs = principal is None or runs_the_deployment(principal)

    async def is_meant(key: str) -> bool:
        if all_are_theirs and not state:
            return True
        entry = await _entry(kv, key)
        return (all_are_theirs or belongs(principal, entry)) and (not state or entry.get("lifecycle_state") == state)

    keys = [key for key in await kv_keys(kv, SESSION_KEY_PREFIX) if await is_meant(key)]
    failed = [key.removeprefix(SESSION_KEY_PREFIX) for key in keys if not await _delete(request, env, kv, key)]
    answer: dict[str, Any] = {"ok": not failed, "deleted": len(keys) - len(failed)}
    return json_response({**answer, "failed": failed} if failed else answer)
