#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus of the swarm manager as a whole.

Each scenario is one manager, with real processes for workers, and a list of
steps. What a step finds is recorded with it, so that a port goes through the
same steps and has to find the same:

* ``ask``: one request to the API, and the answer to it.
* ``socket``: one WebSocket that somebody would like to open. It is refused with
  a status before it is one, closed with a code right after, or stays open.
* ``fleet``: how the manager says that things are, by ``GET /swarm/status``.
* ``rounds``: the monitor looks at the whole fleet that many times.
* ``until``: an agent gets into a state. Where the step is ``watched``, the
  monitor looks again and again meanwhile: only it sees that a process ended.
* ``wait``: whatever was to happen a moment later has the time to.
* ``forget_queue``: everybody has waited to be started for longer than the
  monitor waits before it starts an agent without having been asked.
* ``stop``: the manager stops. How many of its workers go on is recorded, and
  what it wrote down. ``start`` then starts one with the same directory.

A worker is told by the configuration it is started from: one kind runs until it
is ended, the others end at once with an exit code. ``{configs}`` stands for the
directory the configurations are in, ``<pid>`` and ``<time>`` for what differs
from one run to the next.

``tools`` are the requests the tools of a model send to a manager elsewhere.

# uv-package: provide-uterm-platform

Usage (from the repository root)::

    uv run --package provide-uterm-platform python \\
        packages/provide-uterm-ts/testdata/gen_manager_golden.py
"""

from __future__ import annotations

import asyncio
import json
import os
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, patch

import httpx2

from provide.uterm.manager.app import create_manager_app
from provide.uterm.manager.auth import derive_agent_token
from provide.uterm.manager.config import ManagerConfig
from provide.uterm.manager.mcp_tools import register_manager_tools
from provide.uterm.manager.routes import spawn as spawn_routes
from provide.uterm.server import _http

OUT = Path(__file__).resolve().parent / "manager_golden.json"

HERE = "localhost:2272"
LISTED = "https://pages.example"
EVIL = "https://evil.example"
OPERATOR = {"UTERM_MANAGER_API_TOKEN": "operator"}
BOTH = {**OPERATOR, "UTERM_MANAGER_WORKER_TOKEN": "fleet"}

#: Each kind of worker, by the exit code it ends with at once, or none.
WORKERS: dict[str, int | None] = {"idle": None, "ends": 0, "fails": 3}
#: The configurations there are. The link leads to the first.
CONFIGS = {f"{kind}.yaml": f"worker_type: {kind}\n" for kind in WORKERS}
LINKS = {"link.yaml": "idle.yaml", "way-out.yaml": "../outside.yaml"}

IDLE = "{configs}/idle.yaml"
#: What the fleet says of an agent. The rest is what a worker says of itself.
TOLD = ("state", "config", "paused", "exit_reason", "error_message", "error_type")
TIMES = frozenset(
    {"last_update_time", "started_at", "stopped_at", "completed_at", "queued_at", "updated_at", "error_timestamp"}
)

Step = dict[str, Any]


def ask(method: str, path: str, body: Any = None, *, query: dict[str, str] | None = None, **headers: str) -> Step:
    """One request, from this machine unless *headers* say otherwise."""
    step: Step = {"do": "ask", "method": method, "path": path}
    if query is not None:
        step["query"] = query
    if headers:
        step["headers"] = headers
    if body is not None:
        step["body"] = body
    return step


def post(path: str, body: Any = None, **more: Any) -> Step:
    return ask("POST", path, body, **more)


def spawn(agent_id: str, config: str = IDLE) -> Step:
    return post("/swarm/spawn", query={"config_path": config, "agent_id": agent_id})


def batch(count: int, *, config: str = IDLE, **more: Any) -> Step:
    return post("/swarm/spawn-batch", {"config_paths": [config] * count, **more})


def desired(count: Any) -> Step:
    return post("/swarm/desired", {"count": count})


def socket(path: str = "/ws/swarm", **headers: str) -> Step:
    return {"do": "socket", "path": path, **({"headers": headers} if headers else {})}


def until(agent_id: str, state: str, *, watched: bool = False) -> Step:
    return {"do": "until", "agent": agent_id, "state": state, "watched": watched}


def wait(seconds: float) -> Step:
    return {"do": "wait", "seconds": seconds}


FLEET: Step = {"do": "fleet"}
ROUND: Step = {"do": "rounds", "count": 1}
STOP: Step = {"do": "stop"}
START: Step = {"do": "start"}
FORGET_QUEUE: Step = {"do": "forget_queue"}

#: Name, settings, environment, state on disk, steps.
SCENARIOS: list[tuple[str, dict[str, Any], dict[str, str], dict[str, Any] | None, list[Step]]] = [
    (
        "a batch larger than the fleet may be is refused as a whole",
        {"max_agents": 2},
        {},
        None,
        [batch(3), FLEET, batch(2, group_size=2), until("agent_001", "running"), FLEET],
    ),
    (
        "of a batch those are started there is room for",
        {"max_agents": 2},
        {},
        None,
        [spawn("mine"), batch(2, group_size=2), until("agent_000", "running"), FLEET],
    ),
    (
        "one agent more than there may be",
        {"max_agents": 1},
        {},
        None,
        [
            spawn("a"),
            spawn("b"),
            post("/agent/c/register", {}),
            post("/agent/c/status", {}),
            ask("DELETE", "/agent/a"),
            spawn("a"),
            FLEET,
        ],
    ),
    (
        "the size a fleet is to have",
        {"max_agents": 2},
        {},
        None,
        [
            *(desired(count) for count in (3, 1_000_000, -1, "x", None, [], "2", 1.9)),
            post("/swarm/desired", {}),
            spawn("a"),
            desired(2),
            ROUND,
            until("agent_000", "running"),
            FLEET,
            desired(1),
            ROUND,
            FLEET,
        ],
    ),
    (
        "a fleet that was written down with a size it may not have",
        {"max_agents": 2},
        {},
        {"desired_agents": 50, "agents": {"agent_000": {"agent_id": "agent_000", "state": "running", "config": IDLE}}},
        [FLEET, ROUND, until("agent_000", "running"), until("agent_001", "running"), FLEET],
    ),
    (
        "a page of another site, where no token is needed",
        {"cors_origins": [LISTED]},
        {},
        None,
        [
            spawn("a"),
            *(
                post("/swarm/kill-all", origin=origin)
                for origin in (EVIL, "null", f"https://{HERE}", "http://localhost")
            ),
            *(post("/swarm/kill-all", host=host) for host in ("evil.example", "evil.example:2272", "0.0.0.0")),
            post("/swarm/kill-all", host="evil.example", origin="http://evil.example"),
            socket(origin=EVIL),
            socket("/ws/mcp-client", origin=EVIL),
            socket(host="evil.example"),
            FLEET,
            ask("GET", "/health", origin=f"http://{HERE}"),
            ask("GET", "/health", origin=LISTED),
            ask("GET", "/health", origin=f"{LISTED.upper()}/"),
            *(
                ask("GET", "/health", host=host)
                for host in ("localhost", "LOCALHOST:1", "127.0.0.1:9", "[::1]", "[::1]:9")
            ),
            socket(origin=f"http://{HERE}"),
            socket("/ws/mcp-client", origin=LISTED),
            socket(),
        ],
    ),
    (
        "a page of another site, where a token is needed",
        {"cors_origins": [LISTED]},
        OPERATOR,
        None,
        [
            post("/swarm/kill-all", origin=EVIL, authorization="Bearer operator"),
            post("/swarm/kill-all", origin=LISTED),
            post("/swarm/kill-all", origin=LISTED, authorization="Bearer operator"),
            ask("GET", "/health", host="manager.example", authorization="Bearer operator"),
            socket("/ws/swarm?token=operator", origin=EVIL),
            socket("/ws/swarm?token=operator", host="manager.example"),
            socket("/ws/swarm"),
        ],
    ),
    (
        "a manager that is said to be for everybody",
        {},
        {"UTERM_MANAGER_ALLOW_UNAUTHENTICATED": "1"},
        None,
        [ask("GET", "/health", host="manager.example"), post("/swarm/kill-all", origin=EVIL)],
    ),
    (
        "what a worker may do with its own token",
        {},
        BOTH,
        None,
        [
            post("/agent/a/register", {}, authorization=f"Bearer {derive_agent_token('fleet', 'a')}"),
            post("/agent/b/register", {}, authorization=f"Bearer {derive_agent_token('fleet', 'a')}"),
            post("/swarm/kill-all", authorization=f"Bearer {derive_agent_token('fleet', 'a')}"),
        ],
    ),
    (
        "killing the fleet",
        {},
        {},
        None,
        [spawn("a"), spawn("b"), desired(2), post("/swarm/kill-all"), FLEET, {**ROUND, "count": 2}, FLEET],
    ),
    (
        "clearing the fleet",
        {},
        {},
        None,
        [spawn("a"), spawn("b"), desired(2), post("/swarm/clear"), FLEET, {**ROUND, "count": 2}, FLEET],
    ),
    (
        "an agent that was to restart when the fleet was killed",
        {},
        {},
        None,
        [spawn("a"), post("/agent/a/restart"), post("/swarm/kill-all"), wait(0.2), FLEET],
    ),
    (
        "removing agents",
        {},
        {},
        None,
        [
            spawn("a"),
            spawn("b"),
            desired(2),
            ask("DELETE", "/agent/a"),
            FLEET,
            ask("DELETE", "/agent/a"),
            post("/agent/b/status", {"state": "completed"}),
            ask("DELETE", "/agent/b"),
            FLEET,
            ask("DELETE", "/agent/b"),
            STOP,
        ],
    ),
    (
        "an agent is started from what its path leads to",
        {},
        {},
        None,
        [
            spawn("a", "{configs}/link.yaml"),
            batch(1, config="{configs}/link.yaml"),
            until("agent_000", "running"),
            FLEET,
            *(
                spawn("b", path)
                for path in ("{configs}/way-out.yaml", "{configs}/../outside.yaml", "{configs}/idle.txt", "a\0.yaml")
            ),
            batch(1, config="{configs}/way-out.yaml"),
            spawn("b", "{configs}/missing.yaml"),
            spawn("a"),
        ],
    ),
    (
        "a manager that stops, and starts again",
        {},
        {},
        None,
        [spawn("a"), spawn("b"), desired(2), STOP, START, FLEET, ROUND, until("agent_000", "running"), STOP],
    ),
    (
        "an agent that failed and is started again",
        {},
        {},
        None,
        [
            spawn("a", "{configs}/fails.yaml"),
            until("a", "error", watched=True),
            FLEET,
            spawn("a", "{configs}/ends.yaml"),
            until("a", "completed", watched=True),
            FLEET,
            spawn("a"),
            FLEET,
        ],
    ),
    (
        "the numbers of commands",
        {},
        {},
        None,
        [
            spawn("a"),
            post("/agent/a/set-goal", query={"goal": "x"}),
            post("/agent/a/status", {}),
            post("/agent/a/status", {"last_manager_command_seq": 1}),
            post("/agent/a/pause"),
            post("/agent/a/status", {"last_manager_command_seq": 1}),
            post("/agent/a/cancel-command"),
            post("/agent/a/cancel-command"),
            post("/agent/a/set-directive", {"directive": "d", "turns": 2}),
            desired(1),
            post("/agent/a/restart"),
            post("/agent/a/status", {"state": "completed"}),
            until("a", "running"),
            post("/agent/a/resume"),
            FLEET,
            ask("GET", "/agent/a/status"),
        ],
    ),
    (
        "a batch that is cancelled",
        {},
        {},
        None,
        [
            batch(3, group_delay=3600),
            until("agent_000", "running"),
            FLEET,
            post("/swarm/kill-all"),
            FLEET,
            FORGET_QUEUE,
            {**ROUND, "count": 2},
            FLEET,
        ],
    ),
    (
        "a batch in place of another",
        {},
        {},
        None,
        [batch(2, group_delay=3600), until("agent_000", "running"), batch(1), until("agent_002", "running"), FLEET],
    ),
    (
        "agents of a batch that cannot be started, or are not wanted any more",
        {},
        {},
        None,
        [
            batch(1, config="{configs}/missing.yaml"),
            until("agent_000", "error"),
            batch(2, group_delay=0.5),
            ask("DELETE", "/agent/agent_002"),
            until("agent_001", "running"),
            wait(1),
            FLEET,
        ],
    ),
]


class Run:
    """One scenario that is being gone through."""

    def __init__(self, directory: Path, config: dict[str, Any]) -> None:
        self.directory = directory
        self.config = config
        self.pids: set[int] = set()
        self.start()

    def start(self) -> None:
        kept = {
            "state_file": str(self.directory / "state.json"),
            "log_dir": str(self.directory / "logs"),
            "timeseries_dir": str(self.directory / "metrics"),
            "spawn_config_dir": str(self.directory / "configs"),
        }
        workers = {
            kind: SimpleNamespace(worker_module=f"corpus_{kind}", configure_worker_env=lambda *_args, **_more: None)
            for kind in WORKERS
        }
        self.app, self.manager = create_manager_app(
            ManagerConfig(**{**kept, **self.config}),
            worker_registry=workers,  # type: ignore[arg-type]
        )

    def placed(self, value: Any) -> Any:
        """*value* with the directory in it."""
        return json.loads(json.dumps(value).replace("{configs}", str(self.directory / "configs")))

    def masked(self, value: Any, name: str = "") -> Any:
        """*value* without what differs from one run to the next."""
        if isinstance(value, dict):
            return {key: self.masked(one, key) for key, one in value.items()}
        if isinstance(value, list):
            return [self.masked(one) for one in value]
        if isinstance(value, str):
            return value.replace(str(self.directory / "configs"), "{configs}")
        if name == "pid" and value:
            self.pids.add(value)
            return "<pid>"
        return "<time>" if name in TIMES and value else value

    async def request(self, step: Step) -> httpx2.Response:
        transport = httpx2.ASGITransport(app=self.app)
        async with httpx2.AsyncClient(transport=transport, base_url=f"http://{HERE}") as client:
            return await client.request(
                step["method"],
                step["path"],
                params=self.placed(step.get("query", {})),
                headers=step.get("headers", {}),
                **({"json": self.placed(step["body"])} if "body" in step else {}),
            )

    async def do_ask(self, step: Step) -> Step:
        answer = await self.request(step)
        return {"status": answer.status_code, "answer": self.masked(answer.json())}

    async def do_socket(self, step: Step) -> Step:
        path, _, query = step["path"].partition("?")
        headers = {"host": HERE, **step.get("headers", {})}
        received = iter([{"type": "websocket.connect"}, {"type": "websocket.disconnect", "code": 1000}])
        sent: list[Any] = []

        async def receive() -> Any:
            return next(received)

        async def send(message: Any) -> None:
            sent.append(message)

        scope = {
            "type": "websocket",
            "scheme": "ws",
            "path": path,
            "query_string": query.encode(),
            "headers": [(name.encode(), value.encode()) for name, value in headers.items()],
            "subprotocols": [],
        }
        await self.app(scope, receive, send)
        if sent[0]["type"] == "websocket.close":
            # The server makes this of a socket that is closed before it was accepted.
            return {"status": 403}
        return {"closed": sent[1]["code"]} if len(sent) > 1 else {"open": True}

    async def do_fleet(self, _step: Step) -> Step:
        status = (await self.request(ask("GET", "/swarm/status"))).json()
        counts = ("total_agents", "running", "completed", "errors", "stopped", "desired_agents", "swarm_paused")
        agents = {agent["agent_id"]: {name: self.masked(agent[name]) for name in TOLD} for agent in status["agents"]}
        return {"fleet": {name: status[name] for name in counts}, "agents": agents}

    async def do_rounds(self, step: Step) -> Step:
        for _ in range(step["count"]):
            await self.manager.agent_process_manager._look_at_all()
        return {}

    async def do_until(self, step: Step) -> Step:
        async with asyncio.timeout(30):
            while True:
                agent = self.manager.agents.get(step["agent"])
                if agent is not None and agent.state == step["state"]:
                    return {}
                await asyncio.sleep(0.01)
                if step["watched"]:
                    await self.manager.agent_process_manager._look_at_all()

    async def do_wait(self, step: Step) -> Step:
        await asyncio.sleep(step["seconds"])
        return {}

    async def do_forget_queue(self, _step: Step) -> Step:
        self.manager.agent_process_manager._queued_launch_delay = 0
        return {}

    async def do_stop(self, _step: Step) -> Step:
        self.pids |= {process.pid for process in self.manager.processes.values()}
        await self.manager.close()
        saved = json.loads((self.directory / "state.json").read_text())
        return {
            "still_running": sum(_is_there(pid) for pid in self.pids),
            "saved": {
                "desired_agents": saved["desired_agents"],
                "swarm_paused": saved["swarm_paused"],
                "bust_respawn": saved["bust_respawn"],
                "states": {agent_id: agent["state"] for agent_id, agent in saved["agents"].items()},
            },
        }

    async def do_start(self, _step: Step) -> Step:
        self.start()
        return {}


def _is_there(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


async def _gone_through(
    config: dict[str, Any], env: dict[str, str], state: dict[str, Any] | None, steps: list[Step]
) -> list[Step]:
    with tempfile.TemporaryDirectory() as place:
        directory = Path(place).resolve()
        (directory / "configs").mkdir()
        (directory / "outside.yaml").write_text(CONFIGS["idle.yaml"])
        for name, text in CONFIGS.items():
            (directory / "configs" / name).write_text(text)
        for name, target in LINKS.items():
            (directory / "configs" / name).symlink_to(target)
        for kind, code in WORKERS.items():
            does = "import time; time.sleep(600)" if code is None else f"raise SystemExit({code})"
            (directory / f"corpus_{kind}.py").write_text(f"{does}\n")
        own = {name: value for name, value in os.environ.items() if not name.startswith("UTERM_")}
        with patch.dict(os.environ, {**own, "PYTHONPATH": place, **env}, clear=True):
            if state is not None:
                text = json.dumps(state).replace("{configs}", str(directory / "configs"))
                (directory / "state.json").write_text(text)
            run = Run(directory, config)
            try:
                return [{**step, **await getattr(run, f"do_{step['do']}")(step)} for step in steps]
            finally:
                await run.manager.close()


#: Each tool, and what a model calls it with.
CALLS: list[tuple[str, dict[str, Any]]] = [
    ("swarm_status", {}),
    ("swarm_spawn_batch", {"config_paths": ["a.yaml"]}),
    (
        "swarm_spawn_batch",
        {"config_paths": ["a.yaml"], "group_size": 2, "group_delay": 1.5, "name_style": "fixed", "name_base": "n"},
    ),
    *((name, {}) for name in ("swarm_pause", "swarm_resume", "swarm_kill_all", "swarm_clear", "swarm_prune")),
    ("swarm_set_desired", {"count": 3}),
    ("agent_list", {}),
    ("agent_list", {"state": "running"}),
    *(
        (f"agent_{action}", {"agent_id": agent_id})
        for action in ("status", "kill", "pause", "resume", "restart", "events")
        for agent_id in ("agent_000", "../swarm/kill-all?x=#y")
    ),
]


async def _tool_requests() -> list[dict[str, Any]]:
    """What each tool sends to a manager that wants a token."""
    tools: dict[str, Any] = {}
    app = SimpleNamespace(tool=lambda: lambda function: tools.setdefault(function.__name__, function))
    register_manager_tools(app, base_url="http://manager.example", token="operator")  # noqa: S106
    rows = []
    for name, args in CALLS:
        with patch.object(_http, "send_checked", AsyncMock(return_value=_http.Answer(200, b"{}"))) as send:
            await tools[name](**args)
        (method, url), more = send.await_args.args, send.await_args.kwargs
        request = httpx2.Request(method, url, params=more.get("params"))
        rows.append(
            {
                "tool": name,
                "args": args,
                "method": method,
                "target": request.url.raw_path.decode(),
                "body": more.get("json"),
                "authorization": more["headers"]["Authorization"],
            }
        )
    return rows


async def _corpus() -> dict[str, Any]:
    scenarios = []
    for name, config, env, state, steps in SCENARIOS:
        row: dict[str, Any] = {"name": name, "config": config, "env": env}
        if state is not None:
            row["state"] = state
        scenarios.append({**row, "steps": await _gone_through(config, env, state, steps)})
    return {
        "generated_by": "testdata/gen_manager_golden.py",
        "workers": WORKERS,
        "configs": CONFIGS,
        "links": LINKS,
        "host": HERE,
        "scenarios": scenarios,
        "tools": await _tool_requests(),
    }


def main() -> None:
    with patch.object(spawn_routes, "RESTART_POLL_S", 0.01):
        corpus = asyncio.run(_corpus())
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n")
    print(f"wrote {OUT} ({len(corpus['scenarios'])} scenarios)")


if __name__ == "__main__":
    main()
