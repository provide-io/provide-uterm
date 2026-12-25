#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The signing keys an issuer publishes at ``auth.jwt_jwks_url``."""

from __future__ import annotations

import asyncio
import json
import threading
import time
from concurrent.futures import Future

import jwt

from provide.uterm.server import _http

_FETCH_TIMEOUT_S = 10.0
# How long the set is believed, and so how long a withdrawn key still verifies.
_LIFESPAN_S = 300.0
# How long after a fetch an unknown key id does not cause another: anyone can
# make up a key id.
_COOLDOWN_S = 30.0
# How long a failed fetch stands. Tokens are verified one after another while
# the set is missing, and each would wait out a timeout of its own.
_FAILURE_BACKOFF_S = 5.0


class JwksClient(jwt.PyJWKClient):
    """PyJWT's key set, fetched the way every operator-configured URL is.

    The library's own fetch resolves the name again to connect, and takes a
    proxy from the environment.
    """

    def __init__(self, url: str, *, egress_proxy_url: str | None = None) -> None:
        super().__init__(url, timeout=_FETCH_TIMEOUT_S, lifespan=_LIFESPAN_S, cooldown_duration=_COOLDOWN_S)
        self._egress_proxy_url = egress_proxy_url
        self._failed_at: float | None = None

    def get_signing_key(self, kid: str) -> jwt.PyJWK:
        """The key a token names; one that is cached does not wait for a fetch.

        The library holds a lock while it fetches, so an issuer that hangs and a
        token with a made-up key id would hold up everybody else's.
        """
        cached = self.jwk_set_cache.get() if self.jwk_set_cache else None
        if cached is not None:
            known = self.match_kid(self._get_signing_keys_from_jwk_set(cached), kid)
            if known is not None:
                return known
        return super().get_signing_key(kid)

    def fetch_data(self) -> jwt.PyJWKSet:
        """Fetch the key set; blocks, for :data:`_FETCH_TIMEOUT_S` at most."""
        if self._failed_at is not None and time.monotonic() - self._failed_at < _FAILURE_BACKOFF_S:
            raise jwt.PyJWKClientConnectionError("the signing keys could not be fetched a moment ago")
        try:
            jwk_set = jwt.PyJWKSet.from_dict(self._as_jwk_set_payload(json.loads(self._download())))
        except Exception as exc:
            self._failed_at = time.monotonic()
            reason = "timed out" if isinstance(exc, TimeoutError) else _http.error_text(exc)
            # Not chained: an error of the HTTP library may quote the whole URL.
            raise jwt.PyJWKClientConnectionError(f"the signing keys could not be fetched: {reason}") from None
        self._failed_at = None
        self._last_successful_fetch = time.monotonic()
        return jwk_set

    def _download(self) -> bytes:
        """Run the request on a loop of its own: the caller may be on one, and cannot await."""
        answer: Future[bytes] = Future()

        def work() -> None:
            try:
                answer.set_result(asyncio.run(self._request()))
            except BaseException as exc:
                answer.set_exception(exc)

        # A daemon, waited for no longer than the timeout: a resolver that hangs
        # keeps its own loop from closing.
        threading.Thread(target=work, name="uterm-jwks", daemon=True).start()
        return answer.result(timeout=_FETCH_TIMEOUT_S)

    async def _request(self) -> bytes:
        answer = await _http.send_checked(
            "GET", self.uri, timeout=_FETCH_TIMEOUT_S, egress_proxy_url=self._egress_proxy_url
        )
        if answer.status_code != 200:
            raise ValueError(f"HTTP {answer.status_code}")
        return answer.content
