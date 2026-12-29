#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm gateway`` — let people log in to a server with ``ssh``.

Example::

    uterm gateway init /etc/uterm/gateway
    uterm gateway run --server https://uterm.example.com --id office --keys /etc/uterm/gateway
"""

from __future__ import annotations

import asyncio
import sys
from pathlib import Path
from typing import TYPE_CHECKING, Any

from provide.uterm.defaults import TerminalDefaults

if TYPE_CHECKING:
    import argparse

    from provide.uterm.gateway.key_files import GatewayKeys
    from provide.uterm.gateway.server_client import ServerClient

_DEFAULT_ID = "gateway"


def _fail(message: object) -> None:
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def _cmd_init(args: argparse.Namespace) -> None:
    """Make both keys, and say what the server and the clients have to know."""
    from provide.uterm.gateway.key_files import create_keys
    from provide.uterm.server.gateway_pass import is_gateway_id

    directory: Path = args.directory
    try:
        keys = create_keys(directory)
    except FileExistsError as exc:
        _fail(f"{exc.filename} is there already, and stays as it is")
    except OSError as exc:
        _fail(exc)
    else:
        name = directory.resolve().name
        gateway_id = name if is_gateway_id(name) else _DEFAULT_ID
        print(f"The keys are in {directory}. Keep them where nobody else can read them.\n")
        print("Lines for the configuration of the server:\n")
        print(f'[[auth.gateways]]\nid = "{gateway_id}"\npublic_key = """\n{keys.public_pem}"""\n')
        print(f"The fingerprint of the host key, for people who connect: {keys.host_key_fingerprint}")
        print(f"The same for a known_hosts, after the name of the host:\n{keys.host_key_line}")


def _cmd_run(args: argparse.Namespace) -> None:
    """Serve SSH until told to stop."""
    from provide.uterm.gateway.key_files import load_keys

    try:
        from provide.uterm.gateway.server_client import ServerClient

        keys = load_keys(args.keys)
        server = ServerClient(args.server, args.id, keys.pass_key, ca_file=args.ca)
        asyncio.run(_serve(server, keys, args.bind, args.port))
    except ImportError as exc:
        _fail(f"{exc}\npip install 'provide-uterm-server[gateway]'")
    except (OSError, ValueError) as exc:
        _fail(exc)
    except KeyboardInterrupt:
        pass


async def _serve(server: ServerClient, keys: GatewayKeys, bind: str, port: int) -> None:
    from provide.uterm.gateway.ssh_server import listen

    try:
        await _need_ssh_login(server, keys)
        acceptor = await listen(server, keys, bind, port)
        print(f"uterm gateway  ssh://{bind}:{acceptor.get_port()}  ->  {server.url}", flush=True)
        print(f"host key  {keys.host_key_fingerprint}", flush=True)
        try:
            await acceptor.wait_closed()
        finally:
            acceptor.close()
    finally:
        await server.aclose()


async def _need_ssh_login(server: ServerClient, keys: GatewayKeys) -> None:
    """Ask the server once about a key that nobody has registered, to learn whether it has the doors."""
    from provide.uterm.gateway.server_client import NoAnswerError, NoSshLoginError, Visitor

    try:
        await server.is_known(Visitor(keys.host_key_fingerprint, TerminalDefaults.SERVER_HOST))
    except NoSshLoginError:
        raise ValueError(f"{server.url} has no SSH login") from None
    except NoAnswerError:
        # It may answer later: the gateway may well be up before its server.
        pass


def add_gateway_subcommand(sub: Any) -> None:
    """Register ``gateway`` with ``init`` and ``run``."""
    gateway_p = sub.add_parser("gateway", help="let people log in to a server with ssh")
    action = gateway_p.add_subparsers(dest="gateway_command", metavar="ACTION")
    action.required = True

    init_p = action.add_parser(
        "init",
        help="make the gateway's two keys",
        description="Make the key that signs the gateway's passes and its SSH host key. Never overwrites a file.",
    )
    init_p.add_argument("directory", metavar="DIR", type=Path, help="where the keys go")
    init_p.set_defaults(func=_cmd_init)

    run_p = action.add_parser(
        "run",
        help="serve SSH in front of a server",
        description="Let people in whose key is registered at the server, and open their sessions.",
    )
    run_p.add_argument("--server", metavar="URL", required=True, help="the server; https, or http to this machine")
    run_p.add_argument("--id", metavar="ID", required=True, help="the id of this gateway in the server's configuration")
    run_p.add_argument("--keys", metavar="DIR", type=Path, required=True, help="the directory made by 'init'")
    run_p.add_argument("--ca", metavar="FILE", type=Path, help="the authority of the server's certificate, if private")
    run_p.add_argument(
        "--bind",
        metavar="ADDR",
        default=TerminalDefaults.BIND_ALL,  # nosec B104
        help=f"address to listen at (default: {TerminalDefaults.BIND_ALL})",
    )
    run_p.add_argument(
        "--port",
        metavar="PORT",
        type=int,
        default=TerminalDefaults.GATEWAY_SSH_PORT,
        help=f"port to listen at (default: {TerminalDefaults.GATEWAY_SSH_PORT})",
    )
    run_p.set_defaults(func=_cmd_run)
