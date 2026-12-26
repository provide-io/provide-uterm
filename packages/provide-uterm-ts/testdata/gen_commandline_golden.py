#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the list of what every command of `uterm` takes.

Each port has a parser of its own, and a test that holds it to this list: an
option that is added here, renamed or dropped is missed by nobody.

`commands` holds them in the order of `uterm --help`, with their positionals
and options. An argument `takes` one `value`, `nothing`, or the `rest` of the
line. Its `default` is the text that says the same; there is none where the
command looks for a value itself, as it does for the file of the token, which is
in the home of whoever asks. `choices` are the words it takes, if they are few.

`differences` holds what ports have besides, and why. A port that has more, or
that lacks something, fails its test until it is written down here.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_commandline_golden.py
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import Any

from provide.uterm.cli import _build_parser

OUT = Path(__file__).resolve().parent / "commandline_golden.json"

FRONTEND = "the reference has the built frontend in its package; a port is told where it is"

DIFFERENCES: list[dict[str, Any]] = [
    {"ports": ["csharp", "go", "rust", "ts"], "command": "proxy", "name": "--frontend-dir", "why": FRONTEND},
    {"ports": ["csharp", "go", "rust", "ts"], "command": "server", "name": "--frontend-dir", "why": FRONTEND},
    {
        "ports": ["csharp", "go", "rust"],
        "command": "",
        "name": "--version",
        "why": "a single program has no package manager to ask for its version",
    },
    {
        "ports": ["go"],
        "command": "help",
        "name": None,
        "why": "the parser of the Go port brings it: it is another way to say --help",
    },
    {
        "ports": ["ts"],
        "command": "manager",
        "name": None,
        "why": "the package has one program; elsewhere the manager is a program of its own, uterm-manager",
    },
]


def argument(action: argparse.Action) -> dict[str, Any]:
    """What one argument is called and takes."""
    long = [name for name in action.option_strings if name.startswith("--")]
    short = [name for name in action.option_strings if not name.startswith("--")]
    takes = "nothing" if action.nargs == 0 else "rest" if action.nargs == "*" else "value"
    looks_itself = takes == "nothing" or action.default is None or action.dest == "token_file"
    default = f"{action.default:g}" if isinstance(action.default, float) else str(action.default)
    return {
        "name": long[0] if long else action.metavar,
        "short": short[0] if short else None,
        "takes": takes,
        "required": action.required,
        "default": None if looks_itself else default,
        "choices": None if action.choices is None else list(action.choices),
    }


def commands(parser: argparse.ArgumentParser, path: tuple[str, ...] = ()) -> list[dict[str, Any]]:
    """This command and those below it."""
    arguments: list[dict[str, Any]] = []
    below: list[dict[str, Any]] = []
    for action in parser._actions:
        if isinstance(action, argparse._SubParsersAction):
            for name, own in action.choices.items():
                below += commands(own, (*path, name))
        elif not isinstance(action, argparse._HelpAction):
            arguments.append(argument(action))
    return [{"command": " ".join(path), "arguments": arguments}, *below]


def main() -> None:
    corpus = {"commands": commands(_build_parser()), "differences": DIFFERENCES}
    OUT.write_text(json.dumps(corpus, indent=2) + "\n")


if __name__ == "__main__":
    main()
