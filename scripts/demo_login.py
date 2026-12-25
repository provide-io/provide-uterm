#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How a demo script signs in to the servers it starts.

The Python server runs in ``dev_token`` mode: building the app writes a token to
``UTERM_DEV_TOKEN_PATH`` (see ``dev_token_isolation``), and every request after
that needs it. The Cloudflare worker accepts nothing but a JWT, and in its own
runtime only an RS256 one from a key set, so the script serves the set of a key
made for the run, and signs a token with that.
"""

from __future__ import annotations

import contextlib
import json
import os
import secrets
import shutil
import signal
import subprocess
import tempfile
import threading
import time
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import Any

import jwt
from cryptography.hazmat.primitives.asymmetric import rsa
from jwt.algorithms import RSAAlgorithm

from provide.uterm.server.dev_idp import read_dev_token
from provide.uterm.server.models import AuthConfig

_WORKER_PACKAGE = Path(__file__).resolve().parents[1] / "packages" / "provide-uterm-cloudflare"
_ISSUER = "provide-uterm-demo"
_KEY_ID = "demo"
_TOKEN_TTL_S = 24 * 3600


def dev_token() -> str:
    """The token of the server this process has built."""
    token = read_dev_token()
    if token is None:
        raise RuntimeError("no dev token: build the server's app first")
    return token


def dev_headers() -> dict[str, str]:
    return {"Authorization": f"Bearer {dev_token()}"}


def dev_cookies(base_url: str) -> list[dict[str, Any]]:
    """The same sign-in for a Playwright context: a page's WebSocket sends no other header."""
    return [{"name": AuthConfig().token_cookie, "value": dev_token(), "url": base_url}]


def browser_hint() -> str:
    """What somebody who opens a printed URL has to do first."""
    path = os.environ["UTERM_DEV_TOKEN_PATH"]
    return f"Sign in first: set the cookie {AuthConfig().token_cookie!r} for this address to what {path} holds."


@dataclass(frozen=True)
class EdgeWorker:
    """A Cloudflare worker under ``pywrangler dev``, and how to sign in to it."""

    base_url: str
    user_token: str
    worker_token: str
    process: subprocess.Popen[bytes]
    key_server: HTTPServer
    directory: Path

    def stop(self) -> None:
        # The whole group: uv does not pass a signal on to the runtime it started.
        with contextlib.suppress(ProcessLookupError):
            os.killpg(self.process.pid, signal.SIGTERM)
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            os.killpg(self.process.pid, signal.SIGKILL)
        self.key_server.shutdown()
        self.key_server.server_close()
        shutil.rmtree(self.directory, ignore_errors=True)


def _serve_key_set(key: rsa.RSAPrivateKey) -> HTTPServer:
    entry = RSAAlgorithm.to_jwk(key.public_key(), as_dict=True) | {"kid": _KEY_ID, "alg": "RS256", "use": "sig"}
    body = json.dumps({"keys": [entry]}).encode()

    class _Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args: object) -> None:
            return

    server = HTTPServer(("127.0.0.1", 0), _Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def start_edge_worker(port: int) -> EdgeWorker:
    """Start the worker on ``port``. It does not answer yet when this returns."""
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    key_server = _serve_key_set(key)
    worker_token = secrets.token_urlsafe(48)
    now = int(time.time())
    claims = {"sub": "demo", "iss": _ISSUER, "aud": _ISSUER, "iat": now, "exp": now + _TOKEN_TTL_S, "roles": ["admin"]}
    settings = {
        "ENVIRONMENT": "development",
        "AUTH_MODE": "jwt",
        "JWT_ALGORITHMS": "RS256",
        "JWT_JWKS_URL": f"http://127.0.0.1:{key_server.server_port}/jwks",
        "JWT_ISSUER": _ISSUER,
        "JWT_AUDIENCE": _ISSUER,
        "WORKER_BEARER_TOKEN": worker_token,
    }
    # A file, since a command line shows in the process list. Given one, wrangler
    # leaves the .dev.vars of the checkout alone.
    directory = Path(tempfile.mkdtemp(prefix="uterm-edge-"))
    env_file = directory / "env"
    env_file.touch(mode=0o600)
    env_file.write_text("".join(f"{name}={value}\n" for name, value in settings.items()), encoding="utf-8")
    process = subprocess.Popen(
        ["uv", "run", "pywrangler", "dev", "--port", str(port), "--ip", "127.0.0.1", "--env-file", str(env_file)],
        cwd=_WORKER_PACKAGE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    return EdgeWorker(
        base_url=f"http://127.0.0.1:{port}",
        user_token=jwt.encode(claims, key, algorithm="RS256", headers={"kid": _KEY_ID}),
        worker_token=worker_token,
        process=process,
        key_server=key_server,
        directory=directory,
    )
