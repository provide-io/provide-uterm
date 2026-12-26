#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm ssh-key`` — the keys you log in with through an SSH gateway.

Example::

    uterm ssh-key add ~/.ssh/id_ed25519.pub --server https://uterm.example.com
    uterm ssh-key list
    uterm ssh-key remove SHA256:...
"""

from __future__ import annotations

import asyncio
import sys
from datetime import UTC, datetime
from pathlib import Path
from typing import TYPE_CHECKING, Any, NoReturn
from urllib.parse import quote, urlsplit

from provide.uterm.cli.share import _read_token
from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server.ssh_key_text import (
    MAX_KEY_LINE_BYTES,
    SshKeyTextError,
    clean_name,
    parse_public_key,
    without_controls,
)

if TYPE_CHECKING:
    import argparse

_DAY_S = 86_400
_DEFAULT_SERVER = f"http://{TerminalDefaults.SERVER_HOST}:{TerminalDefaults.SERVER_PORT}"


def _fail(message: object) -> NoReturn:
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def _ask(args: argparse.Namespace, method: str, path: str = "", **body: Any) -> Any:
    """What the server answers; an answer that is a refusal ends the command."""
    try:
        from provide.uterm.gateway.server_client import NoAnswerError, ask, http_client, tls_context
        from provide.uterm.server.gateway_pass import is_safe_origin, pass_audience
    except ImportError as exc:
        _fail(f"{exc}\npip install 'provide-uterm-server[gateway]'")

    token = _read_token(args)
    if not token:
        _fail("sign in first: give --token or --token-file")
    try:
        origin = pass_audience(args.server)
        if not is_safe_origin(origin):
            raise ValueError("the server's address must be https, unless its host is loopback")
        url = f"{origin}{urlsplit(args.server).path.rstrip('/')}/api/ssh-keys{path}"
        tls = tls_context(args.ca)
    except (OSError, ValueError) as exc:
        _fail(exc)

    async def once() -> tuple[int, Any]:
        async with http_client(tls) as http:
            return await ask(http, method, url, f"Bearer {token}", **body)

    try:
        status, answer = asyncio.run(once())
    except NoAnswerError:
        _fail(f"{origin} does not answer")
    if status != 200:
        detail = answer.get("detail") if isinstance(answer, dict) else None
        if status == 404 and method != "DELETE":
            detail = "this server has no SSH gateway"
        _fail(without_controls(str(detail or f"the server answers {status}")))
    return answer


def _read_key(path: Path) -> str:
    """The line in *path*, once it is known to be a public key: a private one never leaves this machine."""
    try:
        with path.expanduser().open("rb") as file:
            line = file.read(MAX_KEY_LINE_BYTES + 1).decode("utf-8", "replace")
        parse_public_key(line)
    except OSError as exc:
        _fail(exc)
    except SshKeyTextError as exc:
        _fail(f"{path}: {exc}")
    return line


def _cmd_add(args: argparse.Namespace) -> None:
    line = _read_key(args.file)
    comment = line.split(maxsplit=2)[2:]
    body: dict[str, Any] = {
        "public_key": parse_public_key(line).text,
        "name": args.name or clean_name("".join(comment).strip()) or args.file.stem,
    }
    given = (args.subject, args.role, args.days)
    if any(value is not None for value in given):
        if None in given:
            _fail("a key for somebody else needs --subject, --role and --days")
        body |= {"subject": args.subject, "role": args.role, "expires_in_s": args.days * _DAY_S}
    _show([_ask(args, "POST", json=body)])


def _cmd_list(args: argparse.Namespace) -> None:
    _show(_ask(args, "GET", "?all=true" if args.all else ""))


def _cmd_remove(args: argparse.Namespace) -> None:
    fingerprint = args.key
    if not fingerprint.startswith("SHA256:"):
        fingerprint = parse_public_key(_read_key(Path(fingerprint))).fingerprint
    _ask(args, "DELETE", f"/{quote(fingerprint, safe='')}")
    print(f"removed {fingerprint}")


def _show(keys: list[dict[str, Any]]) -> None:
    if not keys:
        print("no keys")
    for key in keys:
        print(without_controls(f"{key['fingerprint']}  {key['name']}"))
        until = f", until {_day(key['expires_at'])}" if key["expires_at"] is not None else ""
        why = {None: "", "idle_key": "; NOT GOOD until its holder signs in", "expired_key": "; EXPIRED"}
        refused = why.get(key["refused"], f"; {key['refused']}")
        tenant = f" of {key['tenant_id']}" if key["tenant_id"] is not None else ""
        print(without_controls(f"    {key['subject_id']}{tenant} ({key['role']}){until}{refused}"))


def _day(seconds: float) -> str:
    return datetime.fromtimestamp(seconds, UTC).strftime("%Y-%m-%d")


def add_ssh_key_subcommand(sub: Any) -> None:
    """Register ``ssh-key`` with ``add``, ``list`` and ``remove``."""
    key_p = sub.add_parser("ssh-key", help="the keys you log in with through an SSH gateway")
    action = key_p.add_subparsers(dest="ssh_key_command", metavar="ACTION")
    action.required = True

    add_p = action.add_parser("add", help="register a public key")
    add_p.add_argument("file", metavar="FILE", type=Path, help="the public key, as in ~/.ssh/id_ed25519.pub")
    add_p.add_argument("--name", metavar="NAME", help="what to call it (default: the key's comment)")
    add_p.add_argument("--subject", metavar="SUBJECT", help="for an admin: the person or program the key is for")
    add_p.add_argument("--role", choices=["viewer", "operator", "admin"], help="for an admin: what the key may do")
    add_p.add_argument("--days", metavar="DAYS", type=int, help="for an admin: how long the key is good")
    add_p.set_defaults(func=_cmd_add)

    list_p = action.add_parser("list", help="show your keys")
    list_p.add_argument(
        "--all", action="store_true", help="for an admin: those of the tenant or, without one, everybody's"
    )
    list_p.set_defaults(func=_cmd_list)

    remove_p = action.add_parser("remove", help="remove a key and end its connections")
    remove_p.add_argument("key", metavar="KEY", help="its fingerprint, SHA256:..., or the file of the public key")
    remove_p.set_defaults(func=_cmd_remove)

    for parser in (add_p, list_p, remove_p):
        parser.add_argument(
            "--server", "-s", metavar="URL", default=_DEFAULT_SERVER, help=f"the server (default: {_DEFAULT_SERVER})"
        )
        parser.add_argument("--ca", metavar="FILE", type=Path, help="the authority of its certificate, if private")
        parser.add_argument("--token", metavar="TOKEN", help="your token")
        parser.add_argument(
            "--token-file", metavar="FILE", help="the file of your token (default: where uterm keeps it)"
        )
