# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""
POST /api/pam-events — accept PAM session notifications from a local bridge.

The pam_uterm.so module writes to a Unix socket on the SSH host.  A local
bridge (e.g. scripts/deckmux_demo_server.py or a dedicated forwarder) reads
those events and POSTs them here so the operator dashboard can reflect
live SSH sessions.

Wire format (same JSON as pam_uterm.so):
  {"event":"open",  "username":"alice","tty":"/dev/pts/3","pid":12345,"mode":"notify"}
  {"event":"close", "username":"alice","tty":"/dev/pts/3","pid":12345}

On "open" (notify mode), a read-only observer session entry is written to KV.
On "close", the session is removed from KV.

Capture mode (LD_PRELOAD) is a local-server-only capability — the CF edge
cannot receive a Unix socket connection from the SSH host, so capture events
are accepted but treated identically to notify events (session visible in
dashboard but no live I/O).
"""

from __future__ import annotations

import json
import re
import time
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.cloudflare.api._ask_session import ask_the_session
from provide.uterm.cloudflare.api._body import BodyTooLongError, body_problem, read_json
from provide.uterm.cloudflare.auth.access import belongs
from provide.uterm.cloudflare.state.registry import read_entry

logger = get_logger(__name__)

_TTY_SLUG_RE = re.compile(r"[^a-zA-Z0-9]+")


def _tty_slug(tty: str) -> str:
    """/dev/pts/3 → last component slug."""
    basename = tty.split("/")[-1] if "/" in tty else tty
    return _TTY_SLUG_RE.sub("-", basename).strip("-") or "tty"


async def _told(request: object, env: object, entry: dict[str, Any]) -> bool:
    """Tell the session's object of the login, before anybody gets there."""
    try:
        response = await ask_the_session(request, env, entry["session_id"], "login", entry)
        return int(response.status) == 200
    except Exception as exc:
        logger.warning("session not told of its login session_id=%s: %s", entry["session_id"], type(exc).__name__)
        return False


async def handle_pam_event(request: object, env: object, principal: Any = None) -> object:
    """Handle POST /api/pam-events.

    A login is of the tenant of whoever reports it. Its id says who logged in
    and where, so two tenants can come to the same one, and the second is
    refused as long as the login of the first lasts. ``principal=None`` is a
    deployment where nobody signs in.
    """
    if TYPE_CHECKING:
        from provide.uterm.cloudflare.cf_types import json_response
    else:
        try:
            from provide.uterm.cloudflare.cf_types import json_response
        except ImportError:  # pragma: no cover
            from cf_types import json_response  # type: ignore[import-not-found,no-redef]

    method = str(getattr(request, "method", "GET")).upper()
    if method != "POST":
        return json_response({"error": "method_not_allowed"}, status=405)

    try:
        body = await read_json(request)
    except BodyTooLongError:
        raise
    except Exception:
        return json_response({"error": "invalid_json"}, status=400)
    problem = body_problem(body, {"event": "string", "username": "string", "tty": "string", "mode": "string"})
    if problem is not None:
        return json_response({"error": problem}, status=422)

    event = body.get("event") or ""
    if event not in ("open", "close"):
        return json_response({"error": "unknown_event", "event": event}, status=422)

    username = body.get("username") or ""
    if not username:
        return json_response({"error": "missing_username"}, status=422)

    tty = body.get("tty") or ""
    slug = _tty_slug(tty)
    session_id = f"pam-{username}-{slug}"

    kv = getattr(env, "SESSION_REGISTRY", None)
    there = {} if kv is None else await read_entry(kv, f"session:{session_id}")
    if there is None:
        return json_response({"error": "registry_unavailable"}, status=503)
    is_theirs = not there or principal is None or belongs(principal, there, session_id)

    if event == "open":
        if not is_theirs:
            return json_response({"error": f"session already exists: {session_id}"}, status=409)
        entry: dict[str, Any] = {
            "session_id": session_id,
            "display_name": f"{username} ({tty or 'pam'})",
            "created_at": time.time(),
            "connector_type": "shell",
            "lifecycle_state": "running",
            "input_mode": "open",
            "connected": True,
            "auto_start": False,
            "tags": ["pam", body.get("mode") or "notify", username],
            "recording_enabled": False,
            "recording_available": False,
            "owner": username,
            "tenant_id": there.get("tenant_id") if there else getattr(principal, "tenant_id", None),
            "visibility": "operator",
            "last_error": None,
        }
        if kv is not None:
            if principal is not None and not await _told(request, env, entry):
                return json_response({"error": "session_unreachable"}, status=503)
            await kv.put(f"session:{session_id}", json.dumps({**entry, "hijacked": False}))
        return json_response({"ok": True, "session_id": session_id, "action": "created"})

    # event == "close". The login of another tenant has not ended.
    if kv is not None and is_theirs:
        await kv.delete(f"session:{session_id}")
    return json_response({"ok": True, "session_id": session_id, "action": "deleted"})
