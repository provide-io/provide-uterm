#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the Worker asks of a session's Durable Object on its own account."""

from __future__ import annotations

import json
from typing import Any
from urllib.parse import quote, urlparse


async def ask_the_session(request: object, env: object, session_id: str, what: str, payload: dict[str, Any]) -> Any:
    """Have a session's object do something that only this Worker may ask of it."""
    from js import Request  # type: ignore[import-not-found]  # ty:ignore[unresolved-import]
    from pyodide.ffi import to_js

    namespace: Any = env.SESSION_RUNTIME  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
    target = urlparse(str(getattr(request, "url", "https://worker.invalid")))
    path = f"/_internal/tunnel-invite/{quote(session_id, safe='')}/{what}"
    url = f"{target.scheme or 'https'}://{target.netloc or 'worker.invalid'}{path}"
    headers = {"X-Provide-Uterm-Internal": "worker-invite-redemption-v1", "content-type": "application/json"}
    # A class of JavaScript, which takes ``new``, and a list of pairs: neither
    # a call nor a Python dict means anything to it.
    internal_request = Request.new(url, method="POST", headers=to_js(list(headers.items())), body=json.dumps(payload))
    return await namespace.get(namespace.idFromName(session_id)).fetch(internal_request)
