#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm listen``: telnet clients to a WebSocket server."""

from __future__ import annotations

from typing import Any

import pytest

from provide.uterm import gateway
from provide.uterm.cli import _build_parser

URL = "ws://user:word@localhost/ws"  # pragma: allowlist secret


class _Listener:
    closed = False

    async def serve_forever(self) -> None:
        assert not self.closed

    def close(self) -> None:
        self.closed = True


class _Gateway:
    """Stands in for the gateway, and remembers what it was asked."""

    made: list[_Gateway]

    def __init__(self, url: str, **options: Any) -> None:
        self.url, self.options = url, options
        self.listener = _Listener()
        self.made.append(self)

    async def start(self, host: str, port: int) -> _Listener:
        self.address = (host, port)
        return self.listener


@pytest.fixture
def made(monkeypatch: pytest.MonkeyPatch) -> list[_Gateway]:
    _Gateway.made = []
    monkeypatch.setattr(gateway, "TelnetWsGateway", _Gateway)
    return _Gateway.made


def _listen(*options: str) -> None:
    args = _build_parser().parse_args(["listen", URL, *options])
    args.func(args)


def test_it_listens_until_it_is_stopped(made: list[_Gateway], capsys: pytest.CaptureFixture[str]) -> None:
    _listen()
    (one,) = made
    assert (one.url, one.address, one.listener.closed) == (URL, ("0.0.0.0", 2112), True)
    assert one.options == {
        "color_mode": "passthrough",
        "iac_negotiate": True,
        "allow_unauthenticated": False,
        "text_encoding": "latin-1",
    }
    said = capsys.readouterr().out
    assert said.startswith("uterm listen  telnet://0.0.0.0:2112  ->  ws://")
    assert "word" not in said


def test_it_passes_on_what_it_is_told(made: list[_Gateway]) -> None:
    _listen(
        *("--port", "2323", "--bind", "127.0.0.1", "--color-mode", "16", "--text-encoding", "cp437"),
        *("--no-iac-negotiate", "--allow-unauthenticated-telnet"),
    )
    (one,) = made
    assert one.address == ("127.0.0.1", 2323)
    assert one.options == {
        "color_mode": "16",
        "iac_negotiate": False,
        "allow_unauthenticated": True,
        "text_encoding": "cp437",
    }


def test_it_needs_a_port(made: list[_Gateway], capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as stopped:
        _listen("--port", "0")
    assert (stopped.value.code, made) == (1, [])
    assert capsys.readouterr().err == "error: --port must be non-zero\n"


@pytest.mark.parametrize(
    "option",
    [
        ("--ssh-port", "2222"),
        ("--server-key", "host_key"),
        ("--authorized-keys", "keys"),
        ("--require-authorized-keys",),
        ("--allow-unauthenticated-ssh",),
    ],
)
def test_it_takes_no_ssh_clients(option: tuple[str, ...], capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as stopped:
        _listen(*option)
    assert stopped.value.code == 2
    assert f"unrecognized arguments: {option[0]}" in capsys.readouterr().err
