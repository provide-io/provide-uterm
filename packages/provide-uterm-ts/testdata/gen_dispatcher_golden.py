#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the shell's command dispatcher.

The dispatcher is what a line typed at `ushell` becomes. Only the routing is
recorded here — where a line goes and what a line that goes nowhere is told —
because that is the part that is the same on every runtime.

* **A command is the first word, lowercased**, and everything after it is one
  argument rather than a list, so a command taking a sentence gets the
  sentence.
* **An empty line is a prompt, not an error.** So is a bare interrupt, which
  has already been echoed.
* **A line that names nothing says so**, and says where to look — an
  unrecognised command silently doing nothing is the worst answer of the
  three.
* **`sessions kill` is a subcommand, not a command**, and `kill` on its own
  is the same subcommand with nothing to kill. It says whether there was a
  session that ended, under ``kills``, or why it could not be ended.
* **`kv get` shows an entry without what its tunnel is opened with**, under
  ``registry``. What a shell shows is recorded. An entry is written anew,
  compact and in its own order, and what is no entry is shown as it is.

* **What others wrote does not steer the terminal**: ``sessions``, ``kv list``
  and ``kv get`` show U+FFFD for each control character, under ``listings``.

The commands that reach out — a fetch, a key-value store, a Durable Object —
are driven with those replaced, so what is recorded is the routing rather
than somebody's network.

# uv-package: provide-uterm

Usage (from the repository root)::

    uv run --package provide-uterm python \\
        packages/provide-uterm-ts/testdata/gen_dispatcher_golden.py
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any

from provide.uterm.shell._output import PROMPT
from provide.uterm.shell.commands import dispatcher as dispatcher_module
from provide.uterm.shell.commands.help import _COMMAND_HELP, _HELP

OUT = Path(__file__).resolve().parent / "dispatcher_golden.json"

# Every line whose answer does not depend on anything outside the dispatcher.
LINES: list[tuple[str, str]] = [
    ("nothing at all", ""),
    ("only spaces", "   "),
    ("an interrupt", "\x03"),
    ("leaving", "exit"),
    ("leaving the other way", "quit"),
    ("an end-of-file", "\x04"),
    ("leaving, shouted", "EXIT"),
    ("leaving with something after it", "exit now"),
    ("asking for help", "help"),
    ("asking about a command", "help render"),
    ("asking about a command, shouted", "help RENDER"),
    ("asking about something that is not a command", "help sideways"),
    ("clearing the screen", "clear"),
    ("clearing with something after it", "clear all"),
    ("a command nobody defined", "sideways"),
    ("a command nobody defined, with an argument", "sideways and then some"),
    ("code, which nothing evaluates", "py 1 + 1"),
    ("asking about evaluating code", "help py"),
    ("a command with leading spaces", "   help   "),
    ("a command in mixed case", "HeLp"),
]


GETS = ("kv get s1", "KV Get session:s1", "kv get s2")
# What is stored, and is shown by ``kv get``.
STORED: dict[str, str] = {
    "a session": '{"session_id": "s1", "display_name": "a name", "connected": true, "tags": ["b", "a"]}',
    "a tunnel": json.dumps(
        {"session_id": "s1", "worker_token_hash": "d1", "share_token_hash": "d2", "control_token_hash": "d3"}
        | {"share_invite_hash": "d4", "share_invite_token": "sealed 1", "share_invite_expires_at": 1700000000.5}
        | {"control_invite_hash": "d5", "control_invite_token": "sealed 2", "token_expires_at": 1700003600.5}
    ),
    "a tunnel with its tokens as they are": json.dumps(
        {"worker_token": "one", "share_token": "two", "control_token": "three", "connector_type": "tunnel"}
    ),
    "a tunnel that was ended": '{"session_id": "s1", "worker_token_hash": null, "share_token_hash": null}',
    "a name like a secret's in another place": '{"meta": {"share_token": "of something else"}, "Share_Token": 1}',
    "nothing but secrets": '{"share_token": "two"}',
    "text that is no ASCII": '{"display_name": "\\u00e9 <&> \\ud83d\\ude00 \\u001b[2J"}',
    "no entry but text": "two  words",
    "no entry but a list": '["share_token", 1]',
    "half an entry": '{"session_id": "s1"',
    "what a terminal would obey": "\x1b]0;x\x07 a\tb\r\nc\x7f\x9b2J",
    "an entry with what a terminal would obey": '{"display_name": "\x7f\x9b2J"}',
}


class Registry:
    """The registry of a deployment, with one session in it."""

    def __init__(self, stored: str) -> None:
        self.entries = {"session:s1": stored}

    async def get(self, key: str) -> str | None:
        return self.entries.get(key)


class FakeEnv:
    """Stands in for the Worker's bindings."""

    SESSIONS = object()
    KV = object()
    _private = object()


async def _run(name: str, line: str, ctx: dict[str, Any]) -> dict[str, Any]:
    """Send one line through the real dispatcher."""
    dispatcher = dispatcher_module.CommandDispatcher(ctx)
    output = await dispatcher.dispatch(line)
    return {"name": name, "line": line, "output": output if isinstance(output, list) else None}


async def _env_cases() -> list[dict[str, Any]]:
    """What `env` shows, which depends on what the shell was handed."""
    cases: list[dict[str, Any]] = []
    for name, ctx in (
        ("bindings to show", {"env": FakeEnv()}),
        ("no bindings, but a context", {"storage": object(), "list_kv_sessions": object()}),
        ("nothing at all", {}),
        ("a context with a private key", {"_hidden": 1, "shown": 2}),
    ):
        dispatcher = dispatcher_module.CommandDispatcher(dict(ctx))
        cases.append({"name": name, "keys": sorted(str(k) for k in ctx), "output": await dispatcher.dispatch("env")})
    return cases


async def _registry_cases() -> list[dict[str, Any]]:
    """What is said of an entry, by the lines that ask for it."""
    cases: list[dict[str, Any]] = []
    for name, stored in STORED.items():
        ctx = {"env": SimpleNamespace(SESSION_REGISTRY=Registry(stored))}
        cases += [{"stored": stored} | await _run(f"{name}, by {line}", line, ctx) for line in GETS]
    return cases


# What others wrote does not steer the terminal of whoever looks at it.
OBEYED = "\x1b]0;x\x07\x9b2J"


class Listing:
    """What a registry says of its keys."""

    def __init__(self, names: list[str]) -> None:
        self.keys = [SimpleNamespace(name=name) for name in names]

    async def list(self, prefix: str) -> Listing:
        return self


async def _listing_cases() -> list[dict[str, Any]]:
    """What `sessions` and `kv list` show."""
    cases: list[dict[str, Any]] = []
    for name, sessions in (
        ("no session", []),
        (
            "two sessions",
            [
                {"session_id": "s1", "lifecycle_state": "running", "connector_type": "tunnel", "connected": True},
                {"session_id": "s2"},
            ],
        ),
        ("what a terminal would obey", [{"session_id": OBEYED, "lifecycle_state": "a\nb", "connector_type": "\t"}]),
    ):

        async def list_kv_sessions(sessions: list[dict[str, Any]] = sessions) -> list[dict[str, Any]]:
            return sessions

        cases.append({"sessions": sessions} | await _run(name, "sessions", {"list_kv_sessions": list_kv_sessions}))
        keys = [f"session:{session['session_id']}" for session in sessions]
        ctx = {"env": SimpleNamespace(SESSION_REGISTRY=Listing(keys))}
        cases.append({"keys": keys} | await _run(f"{name}, by key", "kv list", ctx))
    return cases


# What came of ending a session: whether there was one, or why it did not work.
KILLS: tuple[tuple[str, bool | str], ...] = (
    ("sessions kill s1", True),
    ("sessions kill s1", False),
    ("sessions kill s1", "s1 answered 503"),
    ("sessions kill   s1  ", True),
    ("sessions kill", True),
    ("sessions kill a/b", True),
    ("sessions kill s1 s2", True),
    ("Sessions kill s\u00e9ance-1_b", True),
)


async def _kill_cases() -> list[dict[str, Any]]:
    """What is said of a session that somebody ends. ``ended`` is what came of it, and not whether it was asked for."""

    async def end_session(_session_id: str, came_of_it: bool | str) -> bool:
        if isinstance(came_of_it, str):
            raise RuntimeError(came_of_it)
        return came_of_it

    cases: list[dict[str, Any]] = []
    for line, ended in KILLS:
        asked: list[str] = []

        async def end(session_id: str, ended: bool | str = ended, asked: list[str] = asked) -> bool:
            asked.append(session_id)
            return await end_session(session_id, ended)

        said = await _run(f"{line!r}, {ended}", line, {"end_session": end})
        cases.append({"ended": ended, "asked": asked} | said)
    return cases


async def main_async() -> None:
    corpus = {
        "prompt": PROMPT,
        "help": _HELP,
        "command_help": dict(sorted(_COMMAND_HELP.items())),
        "lines": [await _run(name, line, {}) for name, line in LINES],
        "env": await _env_cases(),
        "registry": await _registry_cases(),
        "kills": await _kill_cases(),
        "listings": await _listing_cases(),
    }
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n")
    print(f"wrote {OUT} ({len(corpus['lines'])} lines)")


def main() -> None:
    asyncio.run(main_async())


if __name__ == "__main__":
    main()
