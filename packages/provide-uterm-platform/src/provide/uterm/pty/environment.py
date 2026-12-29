#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The environment of a program that the server starts for a session.

Whoever may type in the session can read all of it. The server's own holds
signing keys, bearer tokens and API keys, so of it a program gets only what is
named here. No rule may let a ``UTERM_*`` name through.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Mapping

    from provide.uterm.pty.uid_map import ResolvedUser

_FROM_THE_SERVER = frozenset(
    {
        "PATH",
        "LANG",
        "TZ",
        "TMPDIR",
        "TMP",
        "TEMP",
        "TERM",
        # Windows: a program may not start, or not find its libraries, without.
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "COMSPEC",
        "WINDIR",
        "APPDATA",
        "LOCALAPPDATA",
        "USERPROFILE",
    }
)
_OF_THE_USER = frozenset({"HOME", "SHELL", "USER", "LOGNAME"})


def child_environment(
    server: Mapping[str, str],
    *,
    pam: Mapping[str, str],
    user: ResolvedUser | None,
    configured: Mapping[str, str],
    capture_socket: str | None,
    capture_library: str | None,
    platform: str,
) -> dict[str, str]:
    """Return the environment of a session's program; what comes later wins.

    *user* is whom the program runs as if that is not the server's own user.
    *configured* is the ``env`` of the session's ``connector_config``.
    """
    env = {name: value for name, value in server.items() if name in _FROM_THE_SERVER or name.startswith("LC_")}
    env.update(pam)
    if user is None:
        env.update({name: value for name, value in server.items() if name in _OF_THE_USER})
    else:
        env.update({"HOME": user.home, "SHELL": user.shell, "USER": user.name, "LOGNAME": user.name})
    env.update(configured)
    if capture_socket is not None:
        env["UTERM_CAPTURE_SOCKET"] = capture_socket
        if capture_library is not None and platform == "darwin":
            env.update({"DYLD_INSERT_LIBRARIES": capture_library, "DYLD_FORCE_FLAT_NAMESPACE": "1"})
        elif capture_library is not None:
            env["LD_PRELOAD"] = capture_library
    return env
