#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Shared signing helpers for governance webhook payloads."""

from __future__ import annotations

import hashlib
import hmac
import math
import time
from typing import TYPE_CHECKING, cast

if TYPE_CHECKING:
    from provide.uterm.server import _http

_DEFAULT_MAX_AGE_S = 300.0


def build_webhook_signature(secret: str, body: bytes, timestamp: str) -> str:
    """Return ``sha256=<hex>`` over ``"{timestamp}.".encode() + body`` (replay-resistant)."""
    signed = timestamp.encode("utf-8") + b"." + body
    digest = hmac.new(secret.encode("utf-8"), signed, hashlib.sha256).hexdigest()
    return f"sha256={digest}"


def verified_digest(
    secret: str | None,
    body: bytes,
    signature_header: str | None,
    timestamp_header: str | None,
    *,
    max_age_s: float = _DEFAULT_MAX_AGE_S,
    now: float | None = None,
) -> str | None:
    """The digest a fresh ``X-Uterm-Signature`` over ``ts.body`` holds, or ``None``.

    It names the message, where the header does not: the same digest can be
    written with or without its prefix, in other letters, with blanks around it.
    """
    # L8a: fail closed when there is no signing key. A signature cannot be
    # authenticated without a shared secret — verifying with an empty key would
    # HMAC over an empty key, which any attacker who knows the body+timestamp
    # can forge. Reject before touching the signature so an empty-key HMAC can
    # never validate, regardless of how this function is reached (a directly
    # constructed WebhookIdentityProvider bypasses the config validator).
    if not (secret or "").strip():
        return None
    if not signature_header or not timestamp_header:
        return None
    try:
        ts_val = float(timestamp_header)
    except (TypeError, ValueError):
        return None
    # NaN compares false with everything, so it would pass the window below at
    # any age and make a captured request replayable forever.
    if not math.isfinite(ts_val):
        return None
    current = time.time() if now is None else now
    if abs(current - ts_val) > max_age_s:
        return None
    supplied = signature_header.strip()
    if supplied.lower().startswith("sha256="):
        supplied = supplied.split("=", 1)[1].strip()
    if not supplied:
        return None
    # The fail-closed guard above guarantees secret is a non-empty str here.
    expected = build_webhook_signature(cast("str", secret), body, timestamp_header).split("=", 1)[1]
    # As bytes: a header may hold what str comparison refuses to compare.
    return expected if hmac.compare_digest(supplied.encode(), expected.encode()) else None


def verify_webhook_signature(
    secret: str | None,
    body: bytes,
    signature_header: str | None,
    timestamp_header: str | None,
    *,
    max_age_s: float = _DEFAULT_MAX_AGE_S,
    now: float | None = None,
) -> bool:
    """Verify ``X-Uterm-Signature`` over ``ts.body`` and that the timestamp is fresh."""
    digest = verified_digest(secret, body, signature_header, timestamp_header, max_age_s=max_age_s, now=now)
    return digest is not None


def response_signature_ok(secret: str | None, resp: _http.Response) -> bool:
    """Whether a policy webhook's *resp* may be believed.

    With a secret configured the answer must carry a fresh signature over its
    own bytes, so that whoever sits between the server and its policy engine
    cannot answer for it. Without one there is nothing to verify against.
    """
    if not (secret or "").strip():
        return True
    return verify_webhook_signature(
        secret,
        resp.content,
        resp.headers.get("X-Uterm-Signature") or resp.headers.get("x-uterm-signature"),
        resp.headers.get("X-Uterm-Timestamp") or resp.headers.get("x-uterm-timestamp"),
    )
