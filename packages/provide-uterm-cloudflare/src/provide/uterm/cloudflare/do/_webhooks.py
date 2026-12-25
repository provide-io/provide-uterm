#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Webhook delivery routes and mixin for the CF Durable Object session runtime.

Webhooks are stored in the DO's SQLite store.  When an event arrives (via
``broadcast_worker_frame``), ``_fire_webhooks()`` loads all registered webhooks
for the session and fires outbound ``fetch()`` requests for each matching one.

Routes:
  POST   /api/sessions/{id}/webhooks          — register
  GET    /api/sessions/{id}/webhooks          — list
  DELETE /api/sessions/{id}/webhooks/{wh_id}  — unregister

Outbound delivery is fire-and-forget: CF DOs cannot hold async tasks between
requests, so a failed delivery is silently dropped (no retry queue).  The
caller should use the FastAPI package for reliable webhook delivery if needed.
"""

from __future__ import annotations

import asyncio
import hashlib
import hmac
import json
import logging
import time
import uuid
from typing import TYPE_CHECKING, Any
from urllib.parse import urlparse

from provide.uterm.server._patterns import MAX_SEARCHED_CHARS, compile_bounded

try:
    from provide.uterm.cloudflare.do._webhook_crypto import decrypt_secret, encrypt_secret
except ImportError:  # pragma: no cover - CF flat bundle path
    from _webhook_crypto import (  # type: ignore[import-not-found,no-redef]  # ty:ignore[unresolved-import]
        decrypt_secret,
        encrypt_secret,
    )

logger = logging.getLogger(__name__)

if TYPE_CHECKING:
    from provide.uterm.cloudflare.contracts import RuntimeProtocol

# Injected at module level in tests to avoid CF-only js.fetch dependency.
_outbound_fetch: Any = None

# The longest pattern that a screen has to match.
_MAX_PATTERN_CHARS = 256


def _url_problem(url: str) -> str | None:
    """Why nothing may be sent to *url*, or ``None``.

    An address is judged by the guard that the hosted server's connections go
    through, whatever way it is spelt. Where a name leads to cannot be asked
    here. Cloudflare connects a Worker to no private address.
    """
    # Imported here: see _shown_url.
    from provide.uterm.server._net import addresses_in_host
    from provide.uterm.server.egress import assert_ip_allowed

    try:
        parsed = urlparse(url)
    except ValueError:
        return "url is not a valid URL"
    if parsed.scheme != "https":
        return "url must use https"
    host = parsed.hostname
    if not host:
        return "url host is required"
    try:
        # fetch reads a backslash as a slash, so that the host ends there.
        if "\\" in parsed.netloc:
            raise ValueError
        addresses = addresses_in_host(host)
        for address in addresses:
            assert_ip_allowed(address, block_private=True)
        # A name of a single part is one of the network that asks for it.
        if not addresses and "." not in host.removesuffix("."):
            raise ValueError
    except ValueError:
        return "url host is not allowed"
    return None


# Per-delivery wall-clock cap. workerd exposes no fetch timeout we can rely on, so
# each POST is bounded by asyncio.wait_for. Combined with off-critical-path
# delivery (SessionRuntime._spawn_webhook_delivery), this keeps a slow or
# blackholed webhook URL from pinning a delivery task open indefinitely.
_WEBHOOK_TIMEOUT_S = 10.0


def _shown_url(url: str) -> str:
    """*url* as logs and listings may show it: without the credentials in it."""
    # Imported here: deployment validates this module before the vendored
    # packages can be imported.
    from provide.uterm.server.connector_secrets import display_url

    return display_url(url)


async def _deliver_webhook(
    url: str,
    payload: dict[str, Any],
    secret: str | None,
    *,
    _fetch: Any = None,
) -> None:
    """POST *payload* to *url*, and nowhere that sends it on to.

    Uses *_fetch* if provided, else ``js.fetch``.
    """
    fetch_fn = _fetch or _outbound_fetch
    if fetch_fn is None:
        try:
            import js  # type: ignore[import-not-found]  # CF flat path  # ty:ignore[unresolved-import]
            from pyodide.ffi import to_js
        except ImportError:
            logger.debug("outbound fetch unavailable — skipping webhook delivery")
            return

        def fetch_fn(url: str, *, headers: dict[str, str], **options: str) -> Any:
            # As a list of pairs: a Python dict is not one that fetch can read,
            # and its TypeError is fatal to the whole interpreter.
            return js.fetch(url, headers=to_js(list(headers.items())), **options)

    body = json.dumps(payload, ensure_ascii=True)
    headers: dict[str, str] = {"content-type": "application/json"}
    if secret:
        sig = hmac.new(secret.encode(), body.encode(), hashlib.sha256).hexdigest()
        headers["x-uterm-signature"] = f"sha256={sig}"

    try:
        await asyncio.wait_for(
            fetch_fn(url, method="POST", headers=headers, body=body, redirect="manual"),
            timeout=_WEBHOOK_TIMEOUT_S,
        )
    except TimeoutError:
        logger.warning("webhook_delivery_timeout url=%s after=%ss", _shown_url(url), _WEBHOOK_TIMEOUT_S)
    except Exception as exc:
        # Only its kind: what fetch says may quote the URL.
        logger.warning("webhook_delivery_error url=%s error=%s", _shown_url(url), type(exc).__name__)


async def fire_webhooks(
    runtime: RuntimeProtocol,
    event: dict[str, Any],
    *,
    _fetch: Any = None,
    _webhooks: list[dict[str, Any]] | None = None,
) -> None:
    """Fire all registered webhooks that match *event*.

    Scheduled off the broadcast critical path by
    ``SessionRuntime._spawn_webhook_delivery``. *_webhooks* lets that caller pass
    the already-loaded list so the store is not read twice per frame; when None
    the list is loaded here (the path direct callers/tests use).
    """
    webhooks = _webhooks if _webhooks is not None else runtime.store.load_webhooks(runtime.worker_id)
    event_type = str(event.get("type") or "")
    screen = str(event.get("screen") or event.get("data", {}).get("screen") or "")

    for wh in webhooks:
        # event_types filter
        et = wh.get("event_types")
        if et is not None and event_type not in et:
            continue
        # pattern filter (only on snapshot events with a screen field)
        pat = wh.get("pattern")
        if pat and event_type == "snapshot":
            try:
                if compile_bounded(pat, _MAX_PATTERN_CHARS).search(screen[:MAX_SEARCHED_CHARS]) is None:
                    continue
            except ValueError as exc:
                logger.warning("webhook_pattern_not_used webhook=%s reason=%s", wh["webhook_id"], exc)
                continue
        # What was registered before may have been let through by less.
        problem = _url_problem(wh["url"])
        if problem is not None:
            logger.warning("webhook_not_allowed url=%s reason=%s", _shown_url(wh["url"]), problem)
            continue

        payload = {
            "webhook_id": wh["webhook_id"],
            "session_id": runtime.worker_id,
            "event": event,
            "timestamp": time.time(),
        }
        stored_secret = wh.get("secret")
        secret = await decrypt_secret(getattr(runtime, "env", None), stored_secret) if stored_secret else None
        await _deliver_webhook(wh["url"], payload, secret, _fetch=_fetch)


async def route_webhooks(
    runtime: RuntimeProtocol,
    request: object,
    path: str,
    _url: str,
    method: str,
    session_id: str,
    webhook_id: str | None = None,
) -> object:
    """Handle /api/sessions/{id}/webhooks[/{webhook_id}] routes."""
    if TYPE_CHECKING:
        from provide.uterm.cloudflare.cf_types import json_response
    else:
        try:
            from provide.uterm.cloudflare.cf_types import json_response
        except ImportError:  # pragma: no cover
            from cf_types import (
                json_response,  # type: ignore[import-not-found,no-redef]  # CF flat path  # pragma: no cover
            )

    if session_id != runtime.worker_id:
        return json_response({"error": "not_found", "path": path}, status=404)

    # POST /api/sessions/{id}/webhooks — register
    if method == "POST" and webhook_id is None:
        payload = await runtime.request_json(request)
        hook_url = payload.get("url")
        if not hook_url or not isinstance(hook_url, str):
            return json_response({"error": "url is required"}, status=422)
        url_err = _url_problem(hook_url)
        if url_err is not None:
            return json_response({"error": url_err}, status=422)
        event_types = payload.get("event_types")
        if event_types is not None and not (
            isinstance(event_types, list) and all(isinstance(item, str) for item in event_types)
        ):
            return json_response({"error": "event_types must be a list of strings"}, status=422)
        pattern = payload.get("pattern")
        if pattern is not None:
            try:
                if not isinstance(pattern, str):
                    raise ValueError("not a string")
                compile_bounded(pattern, _MAX_PATTERN_CHARS)
            except ValueError as exc:
                return json_response({"error": f"invalid pattern: {exc}"}, status=422)
        secret_raw = payload.get("secret") or None
        if secret_raw is not None and not isinstance(secret_raw, str):
            return json_response({"error": "secret must be a string"}, status=422)
        wh_id = uuid.uuid4().hex
        secret_stored = await encrypt_secret(getattr(runtime, "env", None), secret_raw) if secret_raw else None
        runtime.store.save_webhook(
            wh_id,
            session_id,
            hook_url,
            event_types=event_types,
            pattern=pattern,
            secret=secret_stored,
        )
        return json_response(
            {
                "webhook_id": wh_id,
                "session_id": session_id,
                "url": _shown_url(hook_url),
                "event_types": event_types,
                "pattern": payload.get("pattern"),
            }
        )

    # GET /api/sessions/{id}/webhooks — list
    if method == "GET" and webhook_id is None:
        webhooks = runtime.store.load_webhooks(session_id)
        return json_response(
            {
                "webhooks": [
                    {
                        "webhook_id": wh["webhook_id"],
                        "session_id": wh["session_id"],
                        "url": _shown_url(wh["url"]),
                        "event_types": wh["event_types"],
                        "pattern": wh["pattern"],
                    }
                    for wh in webhooks
                ]
            }
        )

    # DELETE /api/sessions/{id}/webhooks/{webhook_id}
    if method == "DELETE" and webhook_id is not None:
        # Verify it belongs to this session before deleting.
        webhooks = runtime.store.load_webhooks(session_id)
        if not any(wh["webhook_id"] == webhook_id for wh in webhooks):
            return json_response({"error": "not_found", "webhook_id": webhook_id}, status=404)
        runtime.store.delete_webhook(webhook_id)
        return json_response({"ok": True, "webhook_id": webhook_id})

    return json_response({"error": "not_found", "path": path}, status=404)
