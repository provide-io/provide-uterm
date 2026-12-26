#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for how deep JSON from outside may nest, and how long a request may be.

The nesting is counted in the text, before anything parses it: every bracket
that opens a list or an object, outside of strings, less those that closed one.

* ``limits``: the levels a control frame may have, and any other JSON.
* ``texts``: whether ``text`` is ``ok`` at ``limit``. That is only about the
  nesting: ``valid`` says whether it is JSON at all.
* ``doors``: what a place that takes JSON makes of ``before``, so many ``lists``
  in each other, and ``after``. ``depth`` is the deepest line of the whole.
  ``result`` is its answer; ``malformed`` is what it answers to ``before``, one
  list that is not closed, and ``after``. **One level too many is answered just
  as that is**; only the control frame has words of its own for it.

  ``token_header`` and ``token_claims`` stand in a token signed with ``secret``
  (HS256), and the result is the subject, null for nobody. The ``body_`` doors
  are requests of an admin: ``method``, ``path`` and the status. A webhook's
  answer is signed where it has to be, and ``jwks`` counts the keys. For
  ``recording`` it is the events that are read, for ``cast`` the frames.

* ``lengths``: what a request to ``app``, the ``server`` or the ``manager``,
  is answered with when its body is ``before``, as many ``a`` as make it
  ``bytes`` long, and ``after``. One that is not ``declared`` comes in chunks,
  without a ``Content-Length``. ``who`` is ``admin``, whom that app lets do
  anything, or null for one who says nothing of themselves. One byte more than
  ``max_body_bytes`` is refused before anything else is looked at: ``answer`` is
  told of these only.

Usage (from the repository root)::

    uv run --all-packages --all-extras python packages/provide-uterm-ts/testdata/gen_jsonnesting_golden.py
"""

from __future__ import annotations

import asyncio
import base64
import hashlib
import hmac
import json
import os
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest import mock

if TYPE_CHECKING:
    from collections.abc import Callable

OUT = Path(__file__).with_name("jsonnesting_golden.json")
SECRET = "signing-secret-of-the-nesting-corpus"  # noqa: S105  # pragma: allowlist secret
URL = "https://policy.example/ask"
NOW = 1_700_000_000.0
ADMIN = {"x-uterm-principal": "alice", "x-uterm-role": "admin", "content-type": "application/json"}


def _lists(levels: int) -> str:
    return "[" * levels + "]" * levels


# (name, text, limit).
TEXTS: list[tuple[str, str, int]] = [
    ("nothing", "", 64),
    ("a number", "1", 1),
    ("one level", "[]", 1),
    ("two levels, one too many", "[[]]", 1),
    ("an object in a list", '[{"a":1}]', 2),
    ("a list in an object, one too many", '{"a":[1]}', 1),
    ("as deep as a control frame", _lists(32), 32),
    ("deeper than a control frame", _lists(33), 32),
    ("as deep as may be", _lists(64), 64),
    ("one too deep", _lists(65), 64),
    ("objects, as deep as may be", '{"a":' * 63 + "{}" + "}" * 63, 64),
    ("objects, one too deep", '{"a":' * 64 + "{}" + "}" * 64, 64),
    ("both in turn, as deep as may be", '[{"a":' * 32 + "1" + "}]" * 32, 64),
    ("both in turn, one too deep", '[{"a":' * 32 + "[]" + "}]" * 32, 64),
    ("5000 levels", _lists(5000), 64),
    ("many side by side", "[" + ",".join(["[]"] * 200) + "]", 2),
    ("many side by side, and one deeper at the end", "[" + "[]," * 200 + "[[]]]", 2),
    ("deep, up again and deep", "[" + _lists(63) + "," + _lists(63) + "]", 64),
    ("deep, up again and one too deep", "[" + _lists(63) + "," + _lists(64) + "]", 64),
    ("brackets in a string", '["' + "[" * 100 + '"]', 1),
    ("brackets in a key", '{"' + "{[" * 100 + '":1}', 1),
    ("closing brackets in a string do not count either", '["]]]]",[[]]]', 2),
    ("an escaped quote in a string", '["\\"' + "[" * 100 + '"]', 1),
    ("an escaped backslash ends no escape", '["\\\\",[[]]]', 2),
    ("a backslash, a quote and a bracket", '["\\\\\\"[[[",[]]', 2),
    ("a quote by its number", '["\\u0022",[[]]]', 2),
    ("a character of four bytes before them", '["\U0001f600",[[]]]', 2),
    ("a line in between", "[\n[\r\n[\t]\n]\n]", 2),
    ("nothing closed, as deep as may be", "[" * 64, 64),
    ("nothing closed, one too deep", "[" * 65, 64),
    ("nothing closed, 5000 levels", "[" * 5000, 64),
    ("a string that does not end", '["' + "[" * 100, 1),
    ("a string that ends in a backslash", '["[[[\\', 1),
    ("the wrong brackets", "[{]}", 2),
    ("something after the end", "[] [[]]", 1),
]


def _text_case(name: str, text: str, limit: int) -> dict[str, Any]:
    from provide.uterm.json_nesting import nests_deeper

    try:
        json.loads(text)
        valid = True
    except ValueError:
        valid = False
    except RecursionError:
        # Up to the interpreter; this one is.
        valid = True
    return {"name": name, "text": text, "limit": limit, "valid": valid, "ok": not nests_deeper(text, limit)}


# -- The doors: what each makes of a text --------------------------------------


def control_frame(text: str) -> Any:
    from provide.uterm.control_channel import ControlFrameDecoder, ControlFrameProtocolError

    try:
        events = ControlFrameDecoder().feed(f"\x10\x02{len(text.encode()):08x}:{text}")
    except ControlFrameProtocolError as exc:
        return {"error": str(exc)}
    return {"frames": len(events)}


def tunnel_control(text: str) -> Any:
    from provide.uterm.tunnel.protocol import TunnelProtocolError, decode_control

    try:
        return {"type": decode_control(text.encode())["type"]}
    except TunnelProtocolError as exc:
        return {"error": str(exc)}


def tunnel_http(text: str) -> Any:
    from provide.uterm.tunnel.fastapi_routes import _http_message

    try:
        return {"type": _http_message(text.encode())["type"]}
    except ValueError:
        return None


def _subject(header: str, claims: str) -> Any:
    from provide.uterm.server.auth import LocalIdentityProvider
    from provide.uterm.server.models import AuthConfig

    signed = b".".join(base64.urlsafe_b64encode(part.encode()).rstrip(b"=") for part in (header, claims))
    digest = hmac.new(SECRET.encode(), signed, hashlib.sha256).digest()
    token = (signed + b"." + base64.urlsafe_b64encode(digest).rstrip(b"=")).decode()
    auth = AuthConfig(mode="jwt", jwt_public_key_pem=SECRET, jwt_algorithms=["HS256"])
    asker: Any = SimpleNamespace(headers={"authorization": f"Bearer {token}"}, cookies={}, query_params={})
    who = asyncio.run(LocalIdentityProvider(auth).resolve_principal(asker))
    return None if who is None or who.subject_id == "anonymous" else who.subject_id


HEADER = '{"alg":"HS256","typ":"JWT"}'
CLAIMS = '{"sub":"alice","iss":"provide-uterm","aud":"provide-uterm-server","exp":4102444800,"x":'


def token_header(text: str) -> Any:
    return _subject(text, CLAIMS + "0}")


def token_claims(text: str) -> Any:
    return _subject(HEADER, text)


def _request(method: str, path: str) -> Callable[[str], Any]:
    def door(text: str) -> Any:
        return _client().request(method, path, content=text.encode(), headers=ADMIN).status_code

    return door


_CLIENTS: list[Any] = []


def _client() -> Any:
    """A server with the session ``s1``, for as long as the process lives."""
    if not _CLIENTS:
        from starlette.testclient import TestClient

        from provide.uterm.server import create_server_app, default_server_config

        home = Path(os.environ["HOME"])
        config = default_server_config()
        config.sessions = []
        config.auth.mode = "header"
        config.auth.header_mode_acknowledged = True
        config.auth.worker_bearer_token = "w" * 40
        config.profiles.directory = home / "profiles"
        config.recording.directory = home / "recordings"
        client = TestClient(create_server_app(config, api_only=True), raise_server_exceptions=False)
        client.headers.clear()
        with mock.patch("provide.uterm.server.runtime.HostedSessionRuntime.start", mock.AsyncMock()):
            answer = client.post("/api/sessions", json={"session_id": "s1"}, headers=ADMIN)
        assert answer.status_code == 200
        _CLIENTS.append(client)
    return _CLIENTS[0]


def _answered(text: str, ask: Callable[[], Any]) -> Any:
    """What *ask* returns when the webhook it asks answers *text*, signed."""
    import httpx2

    from provide.uterm.server import egress
    from provide.uterm.server.webhook_signing import build_webhook_signature

    body = text.encode()
    headers = {"X-Uterm-Signature": build_webhook_signature(SECRET, body, str(NOW)), "X-Uterm-Timestamp": str(NOW)}

    async def answer(_transport: Any, _request: Any) -> Any:
        return httpx2.Response(200, headers=headers, content=body)

    with (
        mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", answer),
        mock.patch.object(egress, "_resolve_cached", mock.AsyncMock(return_value=("192.0.2.1",))),
        mock.patch("provide.uterm.server.webhook_signing.time.time", return_value=NOW),
    ):
        return asyncio.run(ask())


def identity_webhook(text: str) -> Any:
    from provide.uterm.server.auth_webhook import WebhookIdentityProvider

    asker: Any = SimpleNamespace(headers={}, cookies={})
    who = _answered(text, lambda: WebhookIdentityProvider(URL, SECRET).resolve_principal(asker))
    return None if who is None else who.subject_id


def policy_webhook(text: str) -> Any:
    from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
    from provide.uterm.server.bridge.identity import Principal

    viewer = Principal(subject_id="alice", roles=frozenset({"viewer"}))
    return _answered(text, lambda: WebhookAuthorizationProvider(URL).is_admin(viewer))


def spawn_policy_webhook(text: str) -> Any:
    from provide.uterm.manager.ext import WebhookAgentSpawnPolicyGate

    return _answered(text, lambda: WebhookAgentSpawnPolicyGate(URL).intercept_spawn("a1", "a.yaml", {}))


def owner_hook(text: str) -> Any:
    from provide.uterm.server.pam_owner_hook import HookError, validate_hook_answer

    try:
        return {"owner": validate_hook_answer(text.encode(), "n").owner}
    except HookError as exc:
        return {"error": exc.reason}


def jwks(text: str) -> Any:
    import jwt

    from provide.uterm.server.jwks import JwksClient

    client = JwksClient("https://issuer.example/keys")
    with mock.patch.object(client, "_download", return_value=text.encode()):
        try:
            return len(client.fetch_data().keys)
        except jwt.PyJWKClientConnectionError:
            return None


def capture_record(text: str) -> Any:
    from provide.uterm.server.capture_record import RecordError, parse_bytes

    try:
        parse_bytes(text.encode(), session_id="s1", kind="pam_capture")
    except RecordError as exc:
        return {"error": str(exc)}
    raise AssertionError("no row is a whole record")


def pam_notify_line(text: str) -> Any:
    from provide.uterm.pty.pam_listener import _parse_event

    event = _parse_event(text.encode())
    return None if event is None else event.username


def recording(text: str) -> Any:
    from provide.uterm.recording import LocalFileRecordingStore

    with tempfile.TemporaryDirectory() as folder:
        store = LocalFileRecordingStore(Path(folder))
        path = store._get_path("s1")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return [entry["event"] for entry in asyncio.run(store.get_entries("s1"))]


def cast(text: str) -> Any:
    from provide.uterm.shell.commands.cast import CastError, _frames

    try:
        return {"frames": _frames(text.encode(), 10)}
    except CastError as exc:
        # Without the words of the parser.
        return {"error": str(exc).split(":")[0]}


# (name, door, before, after, limit, what else a row says).
DOORS: list[tuple[str, Callable[[str], Any], str, str, int, dict[str, Any]]] = [
    ("control_frame", control_frame, '{"type":"x","x":', "}", 32, {}),
    ("tunnel_control", tunnel_control, '{"type":"open","x":', "}", 64, {}),
    ("tunnel_http", tunnel_http, '{"type":"http_req","x":', "}", 32, {}),
    ("token_header", token_header, HEADER[:-1] + ',"x":', "}", 64, {"claims": CLAIMS + "0}", "secret": SECRET}),
    ("token_claims", token_claims, CLAIMS, "}", 64, {"header": HEADER, "secret": SECRET}),
    *(
        (name, _request(method, path), before, "}", 64, {"method": method, "path": path})
        for name, method, path, before in (
            ("body_session", "PATCH", "/api/sessions/s1", '{"display_name":"d","x":'),
            ("body_input_mode", "POST", "/worker/s1/input_mode", '{"input_mode":"open","x":'),
            ("body_pam_event", "POST", "/api/pam-events", '{"event":"close","username":"u","x":'),
        )
    ),
    ("identity_webhook", identity_webhook, '{"subject_id":"alice","claims":{"x":', "}}", 64, {"secret": SECRET}),
    ("policy_webhook", policy_webhook, '{"allow":true,"x":', "}", 64, {}),
    ("spawn_policy_webhook", spawn_policy_webhook, '{"allow":true,"x":', "}", 64, {}),
    ("owner_hook", owner_hook, '{"nonce":"n","owner":"alice","x":', "}", 64, {}),
    ("jwks", jwks, '{"keys":[{"kty":"oct","kid":"k","k":"AAAA","alg":"HS256"}],"x":', "}", 64, {}),
    ("capture_record", capture_record, '{"x":', "}", 64, {}),
    ("pam_notify_line", pam_notify_line, '{"event":"open","username":"u","x":', "}", 64, {}),
    (
        "recording",
        recording,
        '{"event":"read","data":{}}\n{"event":"screen","data":',
        '}\n{"event":"log_stop","data":{}}\n',
        64,
        {},
    ),
    ("cast_header", cast, '{"version":2,"x":', '}\n[0,"o","a"]\n', 64, {}),
    ("cast_event", cast, '{"version":2}\n[0,"o","a"]\n[0,"o","b",', ']\n[0,"o","c"]\n', 64, {}),
]


# -- The length of a request's body --------------------------------------------

_MANAGER_TOKEN = "manager-token-of-the-nesting-corpus"  # noqa: S105  # pragma: allowlist secret


def _manager_client() -> Any:
    """A manager with no agents, which wants a token."""
    from starlette.testclient import TestClient

    from provide.uterm.manager.app import create_manager_app
    from provide.uterm.manager.config import ManagerConfig

    config = ManagerConfig(state_file=str(Path(os.environ["HOME"]) / "manager.json"))
    with mock.patch.dict(os.environ, {config.auth_token_env_var: _MANAGER_TOKEN}):
        app, _manager = create_manager_app(config)
    return TestClient(app, base_url="http://localhost", raise_server_exceptions=False)


# (app, who, method, path, before, after).
LENGTHS: list[tuple[str, str | None, str, str, str, str]] = [
    ("server", "admin", "PATCH", "/api/sessions/s1", '{"display_name":"d","x":"', '"}'),
    ("server", "admin", "PATCH", "/api/sessions/s1", '{"display_name"', ""),
    ("server", None, "PATCH", "/api/sessions/s1", '{"display_name":"d","x":"', '"}'),
    ("server", "admin", "POST", "/api/nowhere", "", ""),
    ("manager", "admin", "POST", "/swarm/desired", '{"count":0,"x":"', '"}'),
    ("manager", "admin", "POST", "/swarm/pause", "", ""),
    ("manager", None, "POST", "/swarm/pause", "", ""),
]


def _length_cases(
    app: str, who: str | None, method: str, path: str, before: str, after: str, clients: dict[str, Any]
) -> list[dict[str, Any]]:
    from provide.uterm.server.body_limit import MAX_BODY_BYTES

    headers = {"content-type": "application/json"}
    if who is not None:
        headers = ADMIN if app == "server" else {**headers, "authorization": f"Bearer {_MANAGER_TOKEN}"}
    rows = []
    for length in (MAX_BODY_BYTES, MAX_BODY_BYTES + 1):
        for declared in (True, False):
            body = (before + "a" * (length - len(before) - len(after)) + after).encode()
            content = body if declared else (body[at : at + 65_536] for at in range(0, length, 65_536))
            answer = clients[app].request(method, path, content=content, headers=headers)
            rows.append(
                {
                    "app": app,
                    "who": who,
                    "method": method,
                    "path": path,
                    "before": before,
                    "after": after,
                    "bytes": length,
                    "declared": declared,
                    "status": answer.status_code,
                    **({"answer": answer.json()} if length > MAX_BODY_BYTES else {}),
                }
            )
    return rows


def _door_cases(
    name: str, door: Callable[[str], Any], before: str, after: str, limit: int, more: dict[str, Any]
) -> list[dict[str, Any]]:
    # How many are open where the lists begin; no string of ours has a bracket.
    line = before.split("\n")[-1]
    around = line.count("{") + line.count("[") - line.count("}") - line.count("]")
    rows = []
    malformed = door(before + "[" + after)
    for lists in (limit - around, limit - around + 1, 5000):
        row = {"door": name, "limit": limit, "before": before, "lists": lists, "after": after, **more}
        rows.append(
            {**row, "depth": around + lists, "result": door(before + _lists(lists) + after), "malformed": malformed}
        )
    return rows


def main() -> None:
    from provide.uterm.json_nesting import MAX_FRAME_NESTING, MAX_NESTING
    from provide.uterm.server.body_limit import MAX_BODY_BYTES

    clients = {"server": _client(), "manager": _manager_client()}
    corpus = {
        "limits": {"control_frame": MAX_FRAME_NESTING, "other": MAX_NESTING},
        "texts": [_text_case(*case) for case in TEXTS],
        "doors": [row for case in DOORS for row in _door_cases(*case)],
        "max_body_bytes": MAX_BODY_BYTES,
        "lengths": [row for case in LENGTHS for row in _length_cases(*case, clients)],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as home:
        os.environ.update(HOME=home, XDG_CACHE_HOME=home, XDG_CONFIG_HOME=home, UTERM_DEV_TOKEN_PATH=f"{home}/token")
        main()
