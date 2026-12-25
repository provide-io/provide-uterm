#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the program of a ``pty`` session learns of the server's environment: no secrets."""

from __future__ import annotations

import asyncio
import os
import shutil
from typing import Any
from unittest.mock import patch

import pytest

from provide.uterm.pty.environment import child_environment
from provide.uterm.pty.uid_map import ResolvedUser
from tests.pty._connector_helpers import make_connector

_SECRETS = {
    "UTERM_WORKER_BEARER_TOKEN": "of-the-server",
    "UTERM_LC_ALL": "of-the-server",
    "AWS_SECRET_ACCESS_KEY": "of-the-server",  # pragma: allowlist secret
    "OPENAI_API_KEY": "of-the-server",  # pragma: allowlist secret
    "DATABASE_URL": "of-the-server",
    "SSH_AUTH_SOCK": "of-the-server",
    "PYTHONPATH": "of-the-server",
    "LD_PRELOAD": "of-the-server",
}
_SERVER = {
    "PATH": "/usr/bin:/bin",
    "LANG": "en_US.UTF-8",
    "LC_TIME": "C",
    "TZ": "UTC",
    "TERM": "xterm",
    "HOME": "/home/server",
    "SHELL": "/bin/server-shell",
    "USER": "server",
    "LOGNAME": "server",
}


async def _printed_environment(**config: Any) -> dict[str, str]:
    env = shutil.which("env")
    assert env is not None
    connector = make_connector(env, **config)
    screen = ""
    with patch.dict(os.environ, {**_SERVER, **_SECRETS}, clear=True):
        await connector.start()
    try:
        for _ in range(200):
            for message in await connector.poll_messages():
                screen = message["screen"]
            if not connector.is_connected():
                break
            await asyncio.sleep(0.02)
    finally:
        await connector.stop()
    lines = [line.partition("=") for line in screen.splitlines()]
    return {name: value for name, _, value in lines}


async def test_a_program_gets_the_basics_and_no_secret() -> None:
    assert await _printed_environment() == _SERVER


async def test_a_program_gets_what_its_session_is_configured_with() -> None:
    env = {"UTERM_WORKER_BEARER_TOKEN": "of-the-session", "TZ": "CET", "HOME": "/elsewhere"}
    assert await _printed_environment(env=env) == {**_SERVER, **env}


async def test_a_program_of_another_user_gets_the_home_of_that_user() -> None:
    other = ResolvedUser(uid=os.getuid(), gid=os.getgid(), home="/home/ada", shell="/bin/ada-shell", name="ada")
    with (
        patch("provide.uterm.pty.connector.UidMap.resolve", return_value=other),
        patch("provide.uterm.pty.connector.os.initgroups"),
        patch("provide.uterm.pty.connector.os.setgid"),
        patch("provide.uterm.pty.connector.os.setuid"),
    ):
        environment = await _printed_environment(run_as="ada")
    ada = {"HOME": "/home/ada", "SHELL": "/bin/ada-shell", "USER": "ada", "LOGNAME": "ada"}
    assert environment == {**_SERVER, **ada}


@pytest.mark.parametrize("name", ["UTERM_CAPTURE_SOCKET", "LD_PRELOAD", "DYLD_INSERT_LIBRARIES"])
async def test_the_capture_of_the_server_is_not_that_of_the_session(name: str) -> None:
    with patch.dict(_SECRETS, {name: "of-the-server"}):
        assert name not in await _printed_environment()


_ADA = ResolvedUser(uid=1001, gid=1001, home="/home/ada", shell="/bin/ada-shell", name="ada")
_HOME_OF_ADA = {"HOME": "/home/ada", "SHELL": "/bin/ada-shell", "USER": "ada", "LOGNAME": "ada"}
_HOME_OF_THE_SERVER = {"HOME": "/srv", "SHELL": "/bin/sh", "USER": "uterm", "LOGNAME": "uterm"}
_PASSED_ON = [
    *("PATH", "LANG", "LC_ALL", "LC_TIME", "TZ", "TMPDIR", "TMP", "TEMP", "TERM"),
    *("SYSTEMROOT", "SYSTEMDRIVE", "COMSPEC", "WINDIR", "APPDATA", "LOCALAPPDATA", "USERPROFILE"),
]


def _environment(server: dict[str, str], **changes: Any) -> dict[str, str]:
    nothing: dict[str, Any] = {"pam": {}, "user": None, "configured": {}, "platform": "linux"}
    capture = {"capture_socket": None, "capture_library": None}
    return child_environment(server, **{**nothing, **capture, **changes})


@pytest.mark.parametrize("name", _PASSED_ON)
def test_a_name_that_is_passed_on(name: str) -> None:
    assert _environment({name: "1"}) == {name: "1"}


@pytest.mark.parametrize("name", [*_SECRETS, "path", "XLC_ALL", "LC", "TERMINFO", "UTERM_CAPTURE_SOCKET"])
def test_a_name_that_is_not_passed_on(name: str) -> None:
    assert _environment({name: "1"}) == {}


def test_the_home_is_that_of_the_user_it_runs_as() -> None:
    assert _environment(_HOME_OF_THE_SERVER) == _HOME_OF_THE_SERVER
    assert _environment({"HOME": "/srv"}) == {"HOME": "/srv"}
    assert _environment(_HOME_OF_THE_SERVER, user=_ADA) == _HOME_OF_ADA
    assert _environment({}, user=_ADA) == _HOME_OF_ADA


def test_what_comes_later_wins() -> None:
    server = {"PATH": "server", "TZ": "server", "LANG": "server"}
    pam = {"TZ": "pam", "LANG": "pam", "HOME": "pam", "KRB5CCNAME": "pam"}
    configured = {"LANG": "session", "SHELL": "session", "UTERM_CAPTURE_SOCKET": "session"}
    assert _environment(server, pam=pam, user=_ADA, configured=configured, capture_socket="/cap") == {
        "PATH": "server",
        "TZ": "pam",
        "KRB5CCNAME": "pam",
        "LANG": "session",
        **_HOME_OF_ADA,
        "SHELL": "session",
        "UTERM_CAPTURE_SOCKET": "/cap",
    }
    assert _environment({"HOME": "server"}, pam=pam)["HOME"] == "server"


def test_the_capture_library_goes_with_the_socket() -> None:
    socket = {"UTERM_CAPTURE_SOCKET": "/cap"}
    both = {"capture_socket": "/cap", "capture_library": "/lib"}
    darwin = {"DYLD_INSERT_LIBRARIES": "/lib", "DYLD_FORCE_FLAT_NAMESPACE": "1"}
    assert _environment({}, capture_socket="/cap") == socket
    assert _environment({}, capture_library="/lib") == {}
    assert _environment({}, **both) == {**socket, "LD_PRELOAD": "/lib"}
    assert _environment({}, **both, platform="darwin") == {**socket, **darwin}
    assert _environment({}, capture_socket="/cap", platform="darwin") == socket
