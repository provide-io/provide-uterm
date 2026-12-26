#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``DELETE /api/sessions``: end many sessions at once."""

from __future__ import annotations

import logging
from typing import Any, get_args

from provide.uterm.cloudflare.api._ask_session import ask_the_session
from provide.uterm.cloudflare.api._body import NOT_AN_OBJECT, BodyTooLongError, read_json
from provide.uterm.cloudflare.auth.access import belongs, runs_the_deployment
from provide.uterm.cloudflare.cf_types import Response, json_response
from provide.uterm.cloudflare.state.registry import SESSION_KEY_PREFIX, kv_keys, kv_text

from provide.uterm.bridge.contracts import SessionLifecycle
from provide.uterm.json_nesting import loads

logger = logging.getLogger(__name__)

# As on the hosted server, and that of a session that no worker has come to yet.
_STATES = (*sorted(get_args(SessionLifecycle)), "waiting")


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


def _problem(body: object) -> str | None:
    """Why *body* does not say which sessions to end, or ``None``.

    As on the hosted server: only an empty filter means all. Passing over a
    field, or taking a value that says nothing for no value, would delete more
    than was asked for.
    """
    if not isinstance(body, dict):
        return NOT_AN_OBJECT
    chosen = body.get("filter")
    if not isinstance(chosen, dict):
        return "filter must be an object"
    if body.keys() != {"filter"}:
        return "nothing but filter may be given"
    if chosen.keys() - {"state"}:
        # The edge does not know since when a session has been stopped.
        return "sessions can only be filtered by state"
    if "state" in chosen and chosen["state"] not in _STATES:
        return f"state must be one of {', '.join(_STATES)}"
    return None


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
    except BodyTooLongError:
        raise
    except Exception:
        return json_response({"error": NOT_AN_OBJECT}, status=422)
    problem = _problem(body)
    if problem is not None:
        return json_response({"error": problem}, status=422)
    state = body["filter"].get("state")
    all_are_theirs = principal is None or runs_the_deployment(principal)

    async def is_meant(key: str) -> bool:
        if all_are_theirs and state is None:
            return True
        entry = await _entry(kv, key)
        return (all_are_theirs or belongs(principal, entry)) and (
            state is None or entry.get("lifecycle_state") == state
        )

    keys = [key for key in await kv_keys(kv, SESSION_KEY_PREFIX) if await is_meant(key)]
    failed = [key.removeprefix(SESSION_KEY_PREFIX) for key in keys if not await _delete(request, env, kv, key)]
    answer: dict[str, Any] = {"ok": not failed, "deleted": len(keys) - len(failed)}
    return json_response({**answer, "failed": failed} if failed else answer)
