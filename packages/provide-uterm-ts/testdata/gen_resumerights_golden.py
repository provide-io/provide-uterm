#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a resume token gives its bearer.

A browser gets a token with its ``hello`` and presents it on the socket it opens
after a break. Each scenario is a list of steps against one server, whose session
``s1`` is in ``input_mode`` and has a worker connected:

* ``connect``: ``browser`` opens a socket to ``session`` (``s1`` by default). Its
  token is that of its ``hello``. ``person`` is signed in in it, as somebody of
  ``tenant`` if there is one, with the global ``role``. With a ``link``
  (``share`` or ``control``) it holds that link of ``s1``; ``person`` is null
  where nobody signed in beside it.
* ``hijack``, ``release``: it asks for the hijack, or gives it up.
* ``leave``: its socket closes.
* ``recreate``: the session is deleted and created again under the same id, and a
  worker connects to it.
* ``rotate``: the links of ``s1`` are replaced by others.
* ``restart``, in ``restarts`` alone: the server stops and another begins with the
  same configuration, whose sessions are ``s1`` and ``s2``, and the same database.
  A worker connects to ``s1``. All browsers have left before.
* ``resume``: it presents ``token``, or the newest token of ``token_of``.
  ``answer`` is what the new ``hello`` says, or null if there is none: the
  browser then stays what it was.

``worker`` are the control actions that reached the worker during the step.

``holders`` are pairs of who had a token and who shows it, each with the
``issuer``, ``tenant`` and ``subject`` of the sign-in, or the token of a ``link``,
or both: ``same`` says whether the token is good for the second.

What a port may not get wrong: the role is the lower of the token's and the one
the browser has now; a token is not good for the session that took the id later,
and still good for a session of the configuration after a restart;
a token is good only for the person, or for the link of somebody who did not sign
in, that it was given to: anybody else who shows it stays what they were, and it
is used up; any other resume that failed leaves the token as it was, and one that
succeeded uses it up; and a hijack that is taken back pauses the worker again.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_resumerights_golden.py
"""

from __future__ import annotations

import contextlib
import json
import os
import tempfile
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from provide.uterm.client import connect_test_ws
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.app.factory_tunnel_auth import with_link
from provide.uterm.server.bridge.hub.resume import holder_of
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.config import config_from_mapping
from provide.uterm.tunnel.token_hash import hash_token

OUT = Path(__file__).with_name("resumerights_golden.json")

WORKER_TOKEN = "w" * 40
ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}
SESSION = {"session_id": "s1", "connector_type": "shell", "auto_start": False}


def connect(browser: str, role: str, person: str | None = "ann", **more: Any) -> dict[str, Any]:
    return {"do": "connect", "browser": browser, "role": role, "person": person, **more}


def step(do: str, browser: str, **more: Any) -> dict[str, Any]:
    return {"do": do, "browser": browser, **more}


def resume(browser: str, token_of: str) -> dict[str, Any]:
    return step("resume", browser, token_of=token_of)


ROLES = ("viewer", "operator", "admin")
SCENARIOS: list[tuple[str, str, list[dict[str, Any]]]] = [
    *(
        (
            f"a token of {'an' if old[0] in 'ao' else 'a'} {old}, presented by {'an' if new[0] in 'ao' else 'a'} {new}",
            "open",
            [connect("a", old), step("leave", "a"), connect("b", new), resume("b", "a")],
        )
        for old in ROLES
        for new in ROLES
    ),
    (
        "a token is good once, and the next one is another",
        "open",
        [
            connect("a", "admin"),
            step("leave", "a"),
            connect("b", "admin"),
            resume("b", "a"),
            connect("c", "admin"),
            resume("c", "a"),
            step("leave", "b"),
            resume("c", "b"),
        ],
    ),
    *(
        (
            name,
            mode,
            [
                connect("a", "admin"),
                step("hijack", "a"),
                step("leave", "a"),
                connect("b", "admin"),
                resume("b", "a"),
                step("release", "b"),
            ],
        )
        for name, mode in (
            ("the hijack is taken back", "hijack"),
            ("in open mode there is no hijack to take back", "open"),
        )
    ),
    (
        "the hijack is not taken back by a lower role",
        "hijack",
        [
            connect("a", "admin"),
            step("hijack", "a"),
            step("leave", "a"),
            connect("b", "operator"),
            resume("b", "a"),
        ],
    ),
    (
        "a hijack given up before the break is not taken back",
        "hijack",
        [
            connect("a", "admin"),
            step("hijack", "a"),
            step("release", "a"),
            step("leave", "a"),
            connect("b", "admin"),
            resume("b", "a"),
        ],
    ),
    (
        "another has the hijack: refused, and good again when it is free",
        "hijack",
        [
            connect("a", "admin"),
            step("hijack", "a"),
            step("leave", "a"),
            connect("rival", "admin"),
            step("hijack", "rival"),
            connect("b", "admin"),
            resume("b", "a"),
            step("release", "rival"),
            resume("b", "a"),
        ],
    ),
    (
        "the session was created again under the same id",
        "open",
        [
            connect("a", "admin"),
            step("leave", "a"),
            {"do": "recreate"},
            connect("b", "admin"),
            resume("b", "a"),
        ],
    ),
    (
        "the hijack of a session that was created again",
        "hijack",
        [
            connect("a", "admin"),
            step("hijack", "a"),
            step("leave", "a"),
            {"do": "recreate"},
            connect("b", "admin"),
            resume("b", "a"),
        ],
    ),
    (
        "a token of another session, which is still good there",
        "open",
        [
            connect("a", "admin", session="s2"),
            step("leave", "a"),
            connect("b", "admin"),
            resume("b", "a"),
            connect("c", "admin", session="s2"),
            resume("c", "a"),
        ],
    ),
    *(
        (
            f"the token of {whose}, shown by {who}",
            "hijack",
            [
                connect("a", "admin", **has),
                step("hijack", "a"),
                step("leave", "a"),
                connect("b", "admin", **shows),
                resume("b", "a"),
                connect("c", "admin", **has),
                resume("c", "a"),
            ],
        )
        for whose, has, who, shows in (
            ("ann", {}, "bob", {"person": "bob"}),
            ("ann of a tenant", {"tenant": "acme"}, "ann of another", {"tenant": "globex"}),
            ("ann of a tenant", {"tenant": "acme"}, "ann of none", {}),
            ("ann with a link", {"link": "control"}, "ann without it", {}),
            ("ann with a link", {"link": "control"}, "bob with the same", {"person": "bob", "link": "control"}),
            ("ann", {}, "whoever has a link", {"person": None, "link": "control"}),
            ("whoever has a link", {"person": None, "link": "control"}, "ann with the same", {"link": "control"}),
            (
                "whoever has a link",
                {"person": None, "link": "control"},
                "whoever has another",
                {"person": None, "link": "share"},
            ),
        )
    ),
    (
        "whoever has the link takes the hijack back",
        "hijack",
        [
            connect("a", "admin", None, link="control"),
            step("hijack", "a"),
            step("leave", "a"),
            connect("b", "admin", None, link="control"),
            resume("b", "a"),
        ],
    ),
    (
        "the link was replaced meanwhile",
        "hijack",
        [
            connect("a", "admin", None, link="control"),
            step("hijack", "a"),
            step("leave", "a"),
            {"do": "rotate"},
            connect("b", "admin", None, link="control"),
            resume("b", "a"),
        ],
    ),
    (
        "a token of another session, shown by another person, is good there no more",
        "open",
        [
            connect("a", "admin", session="s2"),
            step("leave", "a"),
            connect("b", "admin", "bob"),
            resume("b", "a"),
            connect("c", "admin", session="s2"),
            resume("c", "a"),
        ],
    ),
    (
        "the token of a resume is good for the same person alone",
        "open",
        [
            connect("a", "admin"),
            step("leave", "a"),
            connect("b", "admin"),
            resume("b", "a"),
            step("leave", "b"),
            connect("c", "admin", "bob"),
            resume("c", "b"),
        ],
    ),
    *(
        # One each: a browser may only ask so often.
        (f"what is no token: {token!r}", "open", [connect("a", "admin"), step("resume", "a", token=token)])
        for token in ("", "unknown", None, 7, ["x"], {})
    ),
]

RESTARTS: list[tuple[str, str, list[dict[str, Any]]]] = [
    (
        "a session of the configuration is the same one after a restart",
        "open",
        [
            connect("a", "operator"),
            step("leave", "a"),
            {"do": "restart"},
            connect("b", "admin"),
            resume("b", "a"),
            step("leave", "b"),
            {"do": "restart"},
            connect("c", "admin"),
            resume("c", "a"),
            resume("c", "b"),
        ],
    ),
    (
        "the hijack is taken back after a restart",
        "hijack",
        [
            connect("a", "admin"),
            step("hijack", "a"),
            step("leave", "a"),
            {"do": "restart"},
            connect("b", "admin"),
            resume("b", "a"),
        ],
    ),
    (
        "a session of the configuration that was created again after a restart",
        "open",
        [
            connect("a", "admin"),
            step("leave", "a"),
            {"do": "restart"},
            {"do": "recreate"},
            connect("b", "admin"),
            resume("b", "a"),
        ],
    ),
    (
        "the token of ann, shown by bob after a restart",
        "hijack",
        [
            connect("a", "admin"),
            step("hijack", "a"),
            step("leave", "a"),
            {"do": "restart"},
            connect("b", "admin", "bob"),
            resume("b", "a"),
            connect("c", "admin"),
            resume("c", "a"),
        ],
    ),
]

ANN = {"issuer": "https://a.example", "tenant": "acme", "subject": "ann"}
HOLDERS: list[tuple[dict[str, str], dict[str, str]]] = [
    (ANN, ANN),
    (ANN, {**ANN, "issuer": "https://b.example"}),
    (ANN, {**ANN, "tenant": "globex"}),
    (ANN, {**ANN, "subject": "bob"}),
    (ANN, {"tenant": "acme", "subject": "ann"}),
    (ANN, {"issuer": ANN["issuer"], "subject": "ann"}),
    ({"tenant": "a/b", "subject": "c"}, {"tenant": "a", "subject": "b/c"}),
    ({"subject": "acme/ann"}, {"tenant": "acme", "subject": "ann"}),
    (ANN, {**ANN, "link": "one"}),
    ({**ANN, "link": "one"}, {**ANN, "link": "another"}),
    ({"link": "one"}, {"link": "one"}),
    ({"link": "one"}, {"link": "another"}),
    ({"link": "one"}, {**ANN, "link": "one"}),
    ({"link": "one"}, {"subject": "one"}),
]


def _holder(who: dict[str, str]) -> str | None:
    principal = Principal(
        who.get("subject", "anonymous"),
        tenant_id=who.get("tenant"),
        claims={"iss": who["issuer"]} if "issuer" in who else {},
    )
    if "link" in who:
        principal = with_link(principal, Principal("share:s1:operator"))
    return holder_of(
        SimpleNamespace(state=SimpleNamespace(uterm_principal=principal, uterm_share_token=who.get("link")))
    )


class _Server:
    def __init__(self, client: TestClient, mode: str, stack: contextlib.ExitStack, tokens: dict[str, str]) -> None:
        self._client, self._mode, self._stack = client, mode, stack
        self._sockets: dict[str, tuple[Any, contextlib.ExitStack]] = {}
        self._tokens = tokens
        self._asked = 0
        self._links = 0
        self._rotate()
        self._connect_worker()

    def _rotate(self) -> None:
        self._links += 1
        kinds = {f"{kind}_token_hash": hash_token(f"{kind}-{self._links}") for kind in ("share", "control")}
        self._client.app.state.uterm_tunnel_tokens["s1"] = kinds  # type: ignore[attr-defined]

    def _connect_worker(self) -> None:
        headers = {"Authorization": f"Bearer {WORKER_TOKEN}"}
        self._worker = self._stack.enter_context(connect_test_ws(self._client, "/ws/worker/s1/term", headers=headers))
        self._worker.send_json({"type": "worker_hello", "input_mode": self._mode})
        self._until_worker_idle()

    def _until_worker_idle(self) -> list[str]:
        """The control actions the worker was sent, up to a marker of our own."""
        self._asked += 1
        marker = {"type": "control", "action": f"marker {self._asked}"}
        hub = self._client.app.state.uterm_hub  # type: ignore[attr-defined]
        assert self._client.portal is not None
        assert self._client.portal.call(hub.send_worker, "s1", marker)
        seen: list[str] = []
        while (frame := self._worker.receive_json()).get("action") != marker["action"]:
            if frame["type"] == "control":
                seen.append(frame["action"])
        return seen

    def _until_answered(self, browser: str) -> list[dict[str, Any]]:
        """What *browser* got, up to the answer to a ping."""
        socket = self._sockets[browser][0]
        socket.send_json({"type": "ping"})
        seen = []
        while (frame := socket.receive_json())["type"] != "pong":
            seen.append(frame)
        return seen

    def _hello(self, browser: str) -> dict[str, Any] | None:
        hello = next((frame for frame in self._until_answered(browser) if frame["type"] == "hello"), None)
        if hello is None:
            return None
        self._tokens[browser] = hello["resume_token"]
        return {name: hello[name] for name in ("role", "can_hijack", "hijacked", "hijacked_by_me")}

    def _leave(self, socket: Any, stack: contextlib.ExitStack) -> None:
        """Hang up, and let the server see to it: the test client ends it at once otherwise."""
        hub = self._client.app.state.uterm_hub  # type: ignore[attr-defined]

        def connected() -> int:
            return sum(len(pace.outboxes) for pace in list(hub.browser_paces.values()))

        before = connected()
        socket.close()
        while connected() == before:
            time.sleep(0.001)
        stack.close()

    def run(self, step: dict[str, Any]) -> dict[str, Any]:
        done = dict(step)
        do, browser = step["do"], step.get("browser", "")
        if do == "connect":
            stack = contextlib.ExitStack()
            headers = {}
            if step["person"] is not None:
                headers |= {"X-Uterm-Principal": step["person"], "X-Uterm-Role": step["role"]}
            if "tenant" in step:
                headers["X-Uterm-Tenant"] = step["tenant"]
            if "link" in step:
                headers["Cookie"] = f"uterm_tunnel_s1={step['link']}-{self._links}"
            url = f"/ws/browser/{step.get('session', 's1')}/term"
            self._sockets[browser] = (stack.enter_context(connect_test_ws(self._client, url, headers=headers)), stack)
            assert self._hello(browser) is not None
        elif do == "leave":
            self._leave(*self._sockets.pop(browser))
        elif do == "rotate":
            self._rotate()
        elif do == "recreate":
            assert self._client.delete("/api/sessions/s1", headers=ADMIN).status_code == 200
            created = self._client.post("/api/sessions", json={**SESSION, "input_mode": self._mode}, headers=ADMIN)
            assert created.status_code == 200, created.text
            self._rotate()
            self._connect_worker()
        elif do == "resume":
            token = step["token"] if "token" in step else self._tokens[step["token_of"]]
            self._sockets[browser][0].send_json({"type": "resume", "token": token})
            done["answer"] = self._hello(browser)
        else:
            self._sockets[browser][0].send_json({"type": f"hijack_{'request' if do == 'hijack' else do}"})
            self._until_answered(browser)
        return {**done, "worker": self._until_worker_idle()}

    def close(self) -> None:
        for _socket, stack in self._sockets.values():
            stack.close()


def _scenario(name: str, mode: str, steps: list[dict[str, Any]], database: Path | None = None) -> dict[str, Any]:
    """Run *steps*; those from a ``restart`` on against another server, with the same *database*."""
    config: dict[str, Any] = {
        "auth": {"mode": "header", "header_mode_acknowledged": True},
        "sessions": [{**SESSION, "input_mode": mode}, {**SESSION, "session_id": "s2"}],
    }
    if database is not None:
        config["control_plane"] = {"backend": "sqlite", "database_url": str(database)}
    done: list[dict[str, Any]] = []
    tokens: dict[str, str] = {}
    left = iter(steps)
    while len(done) < len(steps):
        app_config = config_from_mapping(config)
        app_config.auth.worker_bearer_token = WORKER_TOKEN
        app = create_server_app(app_config, api_only=True)
        with TestClient(app) as client, contextlib.ExitStack() as stack:
            server = _Server(client, mode, stack, tokens)
            try:
                for each in left:
                    if each["do"] == "restart":
                        done.append(each)
                        break
                    done.append(server.run(each))
            finally:
                server.close()
    return {"name": name, "input_mode": mode, "steps": done}


def main() -> None:
    with tempfile.TemporaryDirectory() as home:
        # The server writes under these; it must never find the operator's own.
        isolated = {
            "HOME": home,
            "XDG_CACHE_HOME": f"{home}/cache",
            "XDG_CONFIG_HOME": f"{home}/config",
            "UTERM_DEV_TOKEN_PATH": f"{home}/dev_token",
        }
        with mock.patch.dict(os.environ, isolated):
            corpus = {
                "scenarios": [_scenario(*scenario) for scenario in SCENARIOS],
                "restarts": [
                    _scenario(*scenario, database=Path(home) / f"{at}.db") for at, scenario in enumerate(RESTARTS)
                ],
                "holders": [
                    {"had": had, "shows": shows, "same": _holder(had) == _holder(shows)} for had, shows in HOLDERS
                ],
            }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
