#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The console of a machine on a litevirt host: how it is asked for, and what comes over the call."""

from __future__ import annotations

import builtins
import importlib
import socket
import sys
import threading
import time
from pathlib import Path
from typing import TYPE_CHECKING, Any, BinaryIO

import grpc
import pytest

from provide.uterm import litevirt
from provide.uterm.litevirt import _decode, _encode, open_console

from ._litevirt_host import WAIT_S, LitevirtHost, certificate_for

if TYPE_CHECKING:
    from collections.abc import Iterator

HERE = ("127.0.0.1",)
NAME = "virt.example"
SOON_S = 0.3


@pytest.fixture(scope="module")
def certificate() -> tuple[bytes, bytes]:
    return certificate_for(NAME)


@pytest.fixture
def host() -> Iterator[LitevirtHost]:
    with LitevirtHost() as running:
        yield running


def _dial(host: LitevirtHost, name: str = "localhost", **options: Any) -> tuple[BinaryIO, BinaryIO]:
    given = {"addresses": HERE, "vm_name": "vm1", "plain": True, "deadline": time.monotonic() + WAIT_S, **options}
    return open_console(name, host.port, **given)


def _read(reader: BinaryIO, count: int) -> bytes:
    data = bytearray()
    while len(data) < count and (piece := reader.read(count - len(data))):
        data += piece
    return bytes(data)


def _within(seconds: float, what: Any) -> bool:
    until = time.monotonic() + seconds
    while not what():
        if time.monotonic() > until:
            return False
        time.sleep(0.01)
    return True


def _consoles() -> list[threading.Thread]:
    return [thread for thread in threading.enumerate() if thread.name == "litevirt-console"]


# The message that carries a console.


@pytest.mark.parametrize("size", [0, 1, 127, 128, 16_383, 16_384, 70_000])
def test_a_message_holds_any_number_of_bytes(size: int) -> None:
    assert _decode(_encode(b"\x07" * size)) == b"\x07" * size


def test_a_message_is_what_others_make_of_it() -> None:
    # ``protoc --encode`` of the vendored ``vnc.proto``.
    assert _encode(b"RFB").hex() == "0a03524642"
    assert _encode(bytes(300))[:3].hex() == "0aac02"
    assert _decode(b"") == b""


def test_a_message_may_have_fields_that_nobody_knows_yet() -> None:
    others = (
        b"\x10" + b"\xff" * 9 + b"\x01"  # field 2: a number of 64 bits
        b"\x19\x01\x02\x03\x04\x05\x06\x07\x08"  # field 3: eight bytes
        b"\x22\x02\x0a\x0a"  # field 4: bytes
        b"\x2d\x01\x02\x03\x04"  # field 5: four bytes
    )
    assert _decode(others + b"\x0a\x02hi" + others) == b"hi"


@pytest.mark.parametrize(
    ("message", "reason"),
    [
        (b"\x0a\x05\x01", "cut off"),
        (b"\x0a", "does not end"),
        (b"\x19\x01", "cut off"),
        (b"\x2d\x01", "cut off"),
        (b"\x0b", "none of its own"),
        (b"\x80" * 12, "does not end"),
    ],
)
def test_a_message_that_is_none_is_refused(message: bytes, reason: str) -> None:
    with pytest.raises(ValueError, match=reason):
        _decode(message)


# A call for a console.


def test_a_call_names_the_machine_and_takes_rfb_both_ways(host: LitevirtHost) -> None:
    reader, writer = _dial(host)
    with reader, writer:
        call = host.call()
        assert call.method == "/litevirt.v1.LiteVirt/ProxyVNC"
        assert call.metadata["x-vm-name"] == "vm1"
        for said in (b"RFB 003.008\n", b"", b"x" * 200_000):
            call.say(_encode(said))
        assert _read(reader, 200_012) == b"RFB 003.008\n" + b"x" * 200_000
        writer.write(b"first")
        assert call.heard() == _encode(b"first")


def test_what_a_console_says_last_is_still_read(host: LitevirtHost) -> None:
    """The relay tells it that nobody types any more, and lets it finish."""
    reader, writer = _dial(host)
    call = host.call()
    with reader, writer:
        with socket.socket(fileno=writer.fileno()) as same:
            same.shutdown(socket.SHUT_WR)
            same.detach()
        assert call.heard() is None
        call.say(_encode(b"bye"))
        call.end()
        assert _read(reader, 100) == b"bye"
    assert _within(WAIT_S, lambda: not _consoles())


def test_a_host_that_does_not_end_the_call_is_hung_up_on(host: LitevirtHost, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(litevirt, "_END_S", SOON_S)
    reader, writer = _dial(host)
    call = host.call()
    began = time.monotonic()
    reader.close()
    writer.close()
    assert call.over.wait(WAIT_S)
    assert SOON_S <= time.monotonic() - began < WAIT_S / 2
    assert _within(WAIT_S, lambda: not _consoles())


def test_a_console_whose_picture_nobody_takes_is_over(host: LitevirtHost) -> None:
    reader, writer = _dial(host)
    call = host.call()
    reader.close()
    writer.close()
    call.say(_encode(b"picture"))
    assert call.over.wait(litevirt._END_S / 2)


def test_a_call_that_is_broken_off_is_the_end_of_the_console(certificate: Any) -> None:
    host = LitevirtHost()
    with host:
        reader, writer = _dial(host)
        host.call()
    with reader, writer:
        assert _read(reader, 1) == b""


def test_a_console_is_not_taken_faster_than_it_is_looked_at(host: LitevirtHost) -> None:
    reader, writer = _dial(host)
    call = host.call()
    piece = b"\x07" * 1_000_000
    with reader, writer:
        for _ in range(32):
            call.say(_encode(piece))
        time.sleep(SOON_S)
        assert not call._says.empty()
        assert _read(reader, 32 * len(piece)) == piece * 32


# A host that has no console to give.


def _refuse(code: grpc.StatusCode, reason: str) -> Any:
    return lambda context: context.abort(code, reason)


@pytest.mark.parametrize(
    ("reason", "said"),
    [("no such vm", "no such vm"), ("x" * 1000, "x" * 500)],
)
def test_a_refusal_says_why(reason: str, said: str) -> None:
    with LitevirtHost(answer=_refuse(grpc.StatusCode.NOT_FOUND, reason)) as host:
        with pytest.raises(ConnectionError, match=rf"^litevirt ended the call with status NOT_FOUND: {said}$"):
            _dial(host)
    assert not _consoles()


def test_a_host_that_does_not_take_the_call_in_time_is_let_go() -> None:
    taken = threading.Event()
    with LitevirtHost(answer=lambda _context: taken.wait(WAIT_S)) as host:
        began = time.monotonic()
        with pytest.raises(TimeoutError, match="^timed out asking litevirt for the console$"):
            _dial(host, deadline=began + SOON_S)
        assert SOON_S <= time.monotonic() - began < WAIT_S / 2
        taken.set()
    assert not _consoles()


def test_nobody_there_is_a_refusal() -> None:
    with socket.create_server(("127.0.0.1", 0)) as listening:
        port = listening.getsockname()[1]
    with pytest.raises(ConnectionError, match="status UNAVAILABLE"):
        open_console("localhost", port, HERE, "vm1", plain=True, deadline=time.monotonic() + WAIT_S)


# The way to the host.


def test_the_way_is_over_tls_with_whoever_has_the_name(
    certificate: tuple[bytes, bytes], monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    with LitevirtHost(certificate) as host:
        with pytest.raises(ConnectionError, match="CERTIFICATE_VERIFY_FAILED"):
            _dial(host, NAME, plain=False)
        trusted = tmp_path / "ca.pem"
        trusted.write_bytes(certificate[1])
        monkeypatch.setenv("SSL_CERT_FILE", str(trusted))
        with pytest.raises(ConnectionError, match="Hostname Verification Check failed"):
            _dial(host, "other.example", plain=False)
        assert not host.was_called
        reader, writer = _dial(host, NAME, plain=False)
        with reader, writer:
            host.call().say(_encode(b"RFB"))
            assert _read(reader, 3) == b"RFB"


def test_a_machine_that_trusts_nobody_goes_by_the_list_of_grpc(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setenv("SSL_CERT_FILE", str(tmp_path / "none.pem"))
    monkeypatch.setenv("SSL_CERT_DIR", str(tmp_path))
    if sys.platform != "win32":
        assert litevirt._root_certificates() is None


def test_the_next_address_is_tried_whichever_kind_it_is(host: LitevirtHost) -> None:
    reader, writer = _dial(host, addresses=("::1", "127.0.0.1"))
    with reader, writer:
        assert "127.0.0.1" in host.call().peer


def test_no_proxy_is_asked(host: LitevirtHost, monkeypatch: pytest.MonkeyPatch) -> None:
    with socket.create_server(("127.0.0.1", 0)) as closed:
        nowhere = f"http://127.0.0.1:{closed.getsockname()[1]}"
    for name in ("http_proxy", "https_proxy", "grpc_proxy"):
        monkeypatch.setenv(name, nowhere)
    monkeypatch.delenv("no_proxy", raising=False)
    monkeypatch.delenv("NO_PROXY", raising=False)
    reader, writer = _dial(host, "console.example")
    with reader, writer:
        assert host.call()


@pytest.mark.parametrize(("name", "authority"), [("console.example", "console.example:{}"), ("::1", "[::1]:{}")])
def test_the_host_is_called_by_its_name(monkeypatch: pytest.MonkeyPatch, name: str, authority: str) -> None:
    given: list[Any] = []
    monkeypatch.setattr(litevirt.grpc, "insecure_channel", lambda *what: given.append(what))
    litevirt._channel(name, 9443, ("192.0.2.1", "2001:db8::1"), plain=True)
    ((target, options),) = given
    assert target == "ipv6:[::ffff:192.0.2.1]:9443,[2001:db8::1]:9443"
    assert dict(options) == {
        "grpc.default_authority": authority.format(9443),
        "grpc.enable_http_proxy": 0,
        "grpc.use_local_subchannel_pool": 1,
    }


def test_without_the_library_it_says_what_to_install(monkeypatch: pytest.MonkeyPatch) -> None:
    real = builtins.__import__

    def without(name: str, *rest: Any, **options: Any) -> Any:
        if name == "grpc":
            raise ImportError("No module named 'grpc'")
        return real(name, *rest, **options)

    monkeypatch.setattr(builtins, "__import__", without)
    with pytest.raises(ImportError, match=r"pip install 'provide-uterm-platform\[litevirt\]'"):
        importlib.reload(litevirt)
