#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for whose authority a process gets.

* ``uid_map``: the OS account a request resolves to, against the ``passwd``
  table recorded beside it. Ids are u32 with ``(uid_t)-1`` excluded, and an
  account whose own group is root's is refused unless the caller names another
  group or root is allowed.
* ``pty_spawn``: what the PTY connector does with the same settings. ``user``
  is the account the child drops to, ``error`` refuses the start, and both null
  means the child runs as the server's own user — the outcome reserved for a
  config that names nobody, and never the reading of a falsy value.
* ``agent_ids``: whether the manager will spawn under an id. The id names a log
  file and is an argument to the worker, so only a plain word is taken.
* ``agent_stop``: which process a kill signals first. ``spawned_pid`` is the
  child the manager started (null after a restart, or if it never started one)
  and ``reported_pid`` the number the worker posted about itself, which is
  never signalled.
* ``spawn_policy``: whether the manager spawns an agent after its policy webhook
  answered with ``status``, ``headers`` and ``body``, followed by spaces up to
  ``padded_to`` bytes. ``requests`` counts what was sent.
* ``spawn_policy_signed``: the same with a ``secret``, at the clock ``now``. The
  answer has to carry a fresh signature over its own bytes.
* ``login_records``: whether a server that runs as uid 1000 adopts the login of
  ``uterm-cap-4242.login``. ``directory`` and ``record`` are the owner and mode
  (octal) of the capture directory and of the record, a ``kind`` of file padded
  with spaces to ``size`` bytes unless that is 0. Its content is an open event of
  a login that still runs, with ``pid`` as its pid.

# uv-package: provide-uterm-platform

Usage (from the repository root)::

    uv run --package provide-uterm-platform python \\
        packages/provide-uterm-ts/testdata/gen_security_platform_golden.py
"""

from __future__ import annotations

import asyncio
import json
import os
import signal
import stat
import tempfile
from pathlib import Path
from typing import Any
from unittest import mock

import httpx2

from provide.uterm.manager.config import ManagerConfig
from provide.uterm.manager.core import AgentManager
from provide.uterm.manager.ext import WebhookAgentSpawnPolicyGate
from provide.uterm.manager.models import AgentStatusBase
from provide.uterm.manager.process_impl import AgentProcessManager
from provide.uterm.pty import uid_map
from provide.uterm.pty.connector import PTYConnector
from provide.uterm.server import _http, pam_integration
from provide.uterm.server.capture_adopt import scan_login_records
from provide.uterm.server.config_schema import PamConfig
from provide.uterm.server.webhook_signing import build_webhook_signature

OUT = Path(__file__).with_name("security_platform_golden.json")

# name -> (uid, gid)
PASSWD: dict[str, tuple[int, int]] = {
    "root": (0, 0),
    "ada": (1000, 1000),
    # An ordinary uid whose primary group is root's, as several Linux
    # distributions ship it.
    "operator": (11, 0),
}

# (name, resolve() arguments beyond an empty username, allow_root)
UID_CASES: list[tuple[str, dict[str, Any], bool]] = [
    ("a uid", {"run_as_uid": 1000}, False),
    ("the largest id", {"run_as_uid": 4294967294}, False),
    ("minus one as a u32", {"run_as_uid": 4294967295}, False),
    ("minus one as a u32, root allowed", {"run_as_uid": 4294967295}, True),
    ("one past u32", {"run_as_uid": 4294967296}, False),
    ("minus one", {"run_as_uid": -1}, False),
    ("a boolean", {"run_as_uid": True}, False),
    ("a string", {"run_as_uid": "1000"}, False),
    ("a gid of minus one as a u32", {"run_as_uid": 1000, "run_as_gid": 4294967295}, False),
    ("a gid of minus one", {"run_as_uid": 1000, "run_as_gid": -1}, False),
    ("a spec with minus one as a u32", {"run_as": "4294967295"}, False),
    ("a spec with a group of minus one as a u32", {"run_as": "1000:4294967295"}, False),
    ("a named user with a group out of range", {"run_as": "ada", "run_as_gid": 4294967295}, False),
    ("a uid whose primary group is root", {"run_as_uid": 11}, False),
    ("a uid whose primary group is root, root allowed", {"run_as_uid": 11}, True),
    ("a uid whose primary group is root, given another", {"run_as_uid": 11, "run_as_gid": 100}, False),
    ("a spec naming a uid whose primary group is root", {"run_as": "11"}, False),
    ("a name whose primary group is root", {"run_as": "operator"}, False),
    ("a run-as of integer zero", {"run_as": 0}, False),
    ("a run-as of the string zero", {"run_as": "0"}, False),
    ("a run-as of an integer uid", {"run_as": 1000}, False),
]

SPAWN_CASES: list[tuple[str, dict[str, Any]]] = [
    ("nobody named", {}),
    ("everything null", {"run_as": None, "run_as_uid": None}),
    ("a run-as name", {"run_as": "ada"}),
    ("a run-as of integer zero", {"run_as": 0}),
    ("a run-as of the string zero", {"run_as": "0"}),
    ("an empty run-as", {"run_as": ""}),
    ("a run-as uid of zero", {"run_as_uid": 0}),
]

AGENT_IDS: list[str] = [
    "agent_001",
    "worker-a",
    "_",
    "7",
    "A",
    "",
    "..",
    "../escape",
    "a/b",
    "a\\b",
    "/abs",
    " agent_001",
    "agent_001\n",
    "agent.001",
    "-agent",
    "--config",
    "a\x00b",
    "agent\u00e9",
    "agent_\u0661",
]

# (name, the pid the manager spawned, the pid the worker reported)
STOP_CASES: list[tuple[str, int | None, int]] = [
    ("both agree", 77, 77),
    ("the worker reports another process", 77, 4242),
    ("the worker reports nothing", 77, 0),
    ("nothing spawned, a pid reported", None, 4242),
    ("nothing spawned, nothing reported", None, 0),
]


class _Entry:
    def __init__(self, name: str) -> None:
        self.pw_name = name
        self.pw_uid, self.pw_gid = PASSWD[name]
        self.pw_dir = f"/home/{name}"
        self.pw_shell = "/bin/sh"


def _getpwnam(name: str) -> _Entry:
    return _Entry(name)


def _getpwuid(uid: int) -> _Entry:
    for name, (entry_uid, _gid) in PASSWD.items():
        if entry_uid == uid:
            return _Entry(name)
    raise KeyError(uid)


def _user(resolved: uid_map.ResolvedUser) -> dict[str, Any]:
    return {"uid": resolved.uid, "gid": resolved.gid, "name": resolved.name}


def _uid_case(name: str, arguments: dict[str, Any], allow_root: bool) -> dict[str, Any]:
    record: dict[str, Any] = {"name": name, "arguments": arguments, "allow_root": allow_root}
    try:
        resolved = uid_map.UidMap(allow_root=allow_root).resolve("", **arguments)
    except uid_map.UidMapError as exc:
        return {**record, "error": str(exc), "user": None}
    return {**record, "error": None, "user": _user(resolved)}


class _ReachedForkError(Exception):
    """The connector got as far as starting a child."""


async def _spawn_case(name: str, config: dict[str, Any]) -> dict[str, Any]:
    connector = PTYConnector("s", "S", {"command": "/bin/sh", **config})
    resolved: list[uid_map.ResolvedUser] = []
    resolve = connector._uid_map.resolve

    def recording(*args: Any, **kwargs: Any) -> uid_map.ResolvedUser:
        resolved.append(resolve(*args, **kwargs))
        return resolved[-1]

    record: dict[str, Any] = {"name": name, "config": config, "error": None, "user": None}
    with (
        mock.patch.object(connector._uid_map, "resolve", recording),
        mock.patch.object(os, "fork", side_effect=_ReachedForkError),
    ):
        try:
            await connector.start()
        except uid_map.UidMapError as exc:
            record["error"] = str(exc)
        except _ReachedForkError:
            record["user"] = _user(resolved[0]) if resolved else None
    return record


async def _agent_id_case(agent_id: str) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as directory:
        config = Path(directory) / "agent.yaml"
        config.write_text("worker_type: default\n", encoding="utf-8")
        manager = AgentManager(ManagerConfig(state_file=""))
        worker = mock.Mock(worker_module="worker")
        processes = AgentProcessManager(manager, worker_registry={"default": worker}, log_dir=directory)
        with mock.patch.object(processes, "_spawn_process", return_value=mock.Mock(pid=77)):
            try:
                await processes.spawn_agent(str(config), agent_id)
            except RuntimeError:
                return {"id": agent_id, "accepted": False}
    return {"id": agent_id, "accepted": True}


async def _stop_case(name: str, spawned: int | None, reported: int) -> dict[str, Any]:
    manager = AgentManager(ManagerConfig(state_file=""))
    processes = AgentProcessManager(manager)
    manager.agents["agent_001"] = AgentStatusBase(agent_id="agent_001", pid=reported, state="running")
    if spawned is not None:
        manager.processes["agent_001"] = mock.Mock(pid=spawned)
    signalled: list[dict[str, Any]] = []

    def killpg(pid: int, sent: int) -> None:
        # The group ends at the first signal: there is nobody left to find.
        if sent == 0:
            raise ProcessLookupError
        signalled.append({"pid": pid, "signal": signal.Signals(sent).name})

    with (
        mock.patch.object(os, "getpgid", side_effect=lambda pid: pid),
        mock.patch.object(os, "killpg", killpg),
    ):
        await processes.kill_agent("agent_001")
    return {
        "name": name,
        "spawned_pid": spawned,
        "reported_pid": reported,
        "signalled": signalled,
        "state": manager.agents["agent_001"].state,
    }


async def _spawn_policy_case(status: int, headers: dict[str, str], body: str, padded_to: int = 0) -> dict[str, Any]:
    requests: list[httpx2.Request] = []

    async def answer(_transport: Any, request: httpx2.Request) -> httpx2.Response:
        requests.append(request)
        return httpx2.Response(status, headers=headers, content=body.encode().ljust(padded_to))

    with mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", answer):
        gate = WebhookAgentSpawnPolicyGate("https://10.0.0.1/spawn")
        allowed = await gate.intercept_spawn("a1", "agent.yaml", {})
    row = {"status": status, "headers": headers, "body": body, "padded_to": padded_to}
    return {**row, "requests": len(requests), "allowed": allowed}


async def _signed_spawn_policy_case(
    name: str, signer: str | None, signed_body: str | None, age: float
) -> dict[str, Any]:
    headers = {}
    if signer is not None:
        timestamp = str(POLICY_NOW - age)
        signature = build_webhook_signature(signer, (signed_body or ALLOW).encode(), timestamp)
        headers = {"X-Uterm-Timestamp": timestamp, "X-Uterm-Signature": signature}
    response = httpx2.Response(200, headers=headers, content=ALLOW.encode())
    with (
        mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", mock.AsyncMock(return_value=response)),
        mock.patch("provide.uterm.server.webhook_signing.time.time", return_value=POLICY_NOW),
    ):
        gate = WebhookAgentSpawnPolicyGate("https://10.0.0.1/spawn", POLICY_SECRET)
        allowed = await gate.intercept_spawn("a1", "agent.yaml", {})
    return {"name": name, "headers": headers, "body": ALLOW, "allowed": allowed}


SERVER_UID = 1000


async def _login_record_case(
    name: str,
    directory: tuple[int, int] = (0, 0o755),
    record: tuple[int, int] = (0, 0o640),
    kind: str = "file",
    size: int = 0,
    pid: int = 4242,
) -> dict[str, Any]:
    opened: list[str] = []
    real_fstat = os.fstat

    def fstat(fd: int) -> os.stat_result:
        fields = list(real_fstat(fd))
        owner, mode = directory if stat.S_ISDIR(fields[0]) and fields[1] == inode else record
        fields[0], fields[4] = stat.S_IFMT(fields[0]) | mode, owner
        return os.stat_result(fields)

    async def on_open(event: Any, *_args: Any, **_options: Any) -> bool:
        opened.append(event.username)
        return True

    with tempfile.TemporaryDirectory() as made:
        path = Path(made).resolve()
        inode = path.stat().st_ino
        socket_path = str(path / "uterm-cap-4242.sock")
        event = {"event": "open", "mode": "capture", "username": "ada", "tty": "pts/1", "pid": pid}
        line = json.dumps({**event, "start_ticks": 7, "capture_socket": socket_path})
        entry = path / "uterm-cap-4242.login"
        target = path / "target" if kind == "symlink" else entry
        if kind == "directory":
            target.mkdir()
        elif kind == "fifo":
            os.mkfifo(target)
        else:
            target.write_text(line.ljust(size), encoding="utf-8")
        if kind == "symlink":
            entry.symlink_to(target)
        registry = mock.Mock(get_definition=mock.AsyncMock(return_value=None))
        with (
            mock.patch.object(os, "fstat", fstat),
            mock.patch.object(os, "geteuid", return_value=SERVER_UID),
            mock.patch.object(pam_integration, "_process_start_ticks", return_value=7),
            mock.patch.object(pam_integration, "_on_open", on_open),
        ):
            config = PamConfig(mode="capture", capture_socket_dir=str(path))
            adopted, _skipped = await scan_login_records(config, registry)
    assert adopted == len(opened)
    return {
        "name": name,
        "directory": {"uid": directory[0], "mode": f"{directory[1]:04o}"},
        "record": {"uid": record[0], "mode": f"{record[1]:04o}", "kind": kind, "size": size, "pid": pid},
        "adopted": adopted == 1,
    }


LOGIN_RECORDS: list[dict[str, Any]] = [
    {"name": "as pam_uterm leaves it"},
    {"name": "the server owns the directory", "directory": (SERVER_UID, 0o2770)},
    {"name": "the group may write the directory", "directory": (0, 0o3770)},
    {"name": "another user owns the directory", "directory": (1001, 0o755)},
    {"name": "everybody may write the directory", "directory": (0, 0o777)},
    {"name": "everybody may write the sticky directory", "directory": (0, 0o1777)},
    {"name": "the server owns the record", "record": (SERVER_UID, 0o640)},
    {"name": "another user owns the record", "record": (1001, 0o640)},
    {"name": "the group may write the record", "record": (0, 0o660)},
    {"name": "everybody may write the record", "record": (0, 0o642)},
    {"name": "everybody may read the record", "record": (0, 0o644)},
    {"name": "a symlink to a good record", "kind": "symlink"},
    {"name": "a directory", "kind": "directory"},
    {"name": "a fifo", "kind": "fifo"},
    {"name": "as long as may be", "size": 16 * 1024},
    {"name": "one byte longer", "size": 16 * 1024 + 1},
    {"name": "the pid of another login", "pid": 4243},
]

ALLOW = '{"allow": true}'
SPAWN_POLICY_ANSWERS: list[tuple[Any, ...]] = [
    (200, {}, ALLOW),
    (200, {}, '{"allow": false}'),
    (200, {}, '{"allow": "true"}'),
    (200, {}, '{"allow": 1}'),
    (200, {}, "{}"),
    (200, {}, "[]"),
    (200, {}, ""),
    (201, {}, ALLOW),
    (302, {"Location": "https://10.0.0.1/elsewhere"}, ALLOW),
    (307, {"Location": "https://10.0.0.1/elsewhere"}, ALLOW),
    (500, {}, ALLOW),
    (200, {}, ALLOW, _http.MAX_ANSWER_BYTES),
    (200, {}, ALLOW, _http.MAX_ANSWER_BYTES + 1),
]

POLICY_NOW = 1_700_000_000.0
POLICY_SECRET = "spawn-policy-secret-of-the-corpus"  # noqa: S105  # pragma: allowlist secret
# (name, secret that signed it, body it signed or None for the one sent, seconds
# before now it was signed).
SIGNED_SPAWN_POLICY_ANSWERS: list[tuple[str, str | None, str | None, float]] = [
    ("signed", POLICY_SECRET, None, 0),
    ("unsigned", None, None, 0),
    ("signed under another secret", "not-the-secret", None, 0),
    ("a signature over another body", POLICY_SECRET, '{"allow": false}', 0),
    ("signed too long ago", POLICY_SECRET, None, 301),
]


def main() -> None:
    with (
        mock.patch.object(uid_map.pwd, "getpwnam", _getpwnam),
        mock.patch.object(uid_map.pwd, "getpwuid", _getpwuid),
    ):
        corpus = {
            "passwd": {name: {"uid": uid, "gid": gid} for name, (uid, gid) in PASSWD.items()},
            "uid_map": [_uid_case(*case) for case in UID_CASES],
            "pty_spawn": [asyncio.run(_spawn_case(*case)) for case in SPAWN_CASES],
            "agent_ids": [asyncio.run(_agent_id_case(agent_id)) for agent_id in AGENT_IDS],
            "spawn_policy": [asyncio.run(_spawn_policy_case(*case)) for case in SPAWN_POLICY_ANSWERS],
            "spawn_policy_signed": {
                "now": POLICY_NOW,
                "secret": POLICY_SECRET,
                "cases": [asyncio.run(_signed_spawn_policy_case(*case)) for case in SIGNED_SPAWN_POLICY_ANSWERS],
            },
            "login_records": [asyncio.run(_login_record_case(**case)) for case in LOGIN_RECORDS],
            "agent_stop": [asyncio.run(_stop_case(*case)) for case in STOP_CASES],
        }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
