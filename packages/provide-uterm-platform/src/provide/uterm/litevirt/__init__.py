#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The console of a machine on a litevirt host, as the two streams of an RFB connection.

Its host has no port for it. What it has is ``litevirt.v1.LiteVirt/ProxyVNC``, a
gRPC call that carries RFB both ways, one piece to a message: the slice of
``litevirt/v1/vnc.proto`` that is held with the Go port.

The gRPC library is the extra ``provide-uterm-platform[litevirt]``. Python has no
HTTP/2 of its own, and nothing else that a server is installed with has one. Its
one message has one field, which is written and read here: no code is generated,
and protobuf is not needed.
"""

from __future__ import annotations

import contextlib
import socket
import ssl
import threading
import time
from typing import TYPE_CHECKING, BinaryIO, cast

try:
    import grpc
except ImportError as _e:
    raise ImportError("a litevirt console needs grpcio: pip install 'provide-uterm-platform[litevirt]'") from _e

from provide.telemetry import get_logger

if TYPE_CHECKING:
    from collections.abc import Iterator

__all__ = ["open_console"]

logger = get_logger(__name__)

_PROXY_VNC = "/litevirt.v1.LiteVirt/ProxyVNC"
_VM_NAME = "x-vm-name"
#: The tag of ``VNCData.data``: the first field, with a length in front of it.
_DATA_TAG = 0x0A
_CHUNK = 65_536
#: The most of a host's own words that is repeated.
_MAX_REASON = 500
#: How long the host may take to end the call once nothing more is said to it.
_END_S = 1.0

_OPTIONS = (
    # The connection goes to the addresses that were checked, or nowhere.
    ("grpc.enable_http_proxy", 0),
    # One console, one connection: it ends with the call.
    ("grpc.use_local_subchannel_pool", 1),
)


def _encode(data: bytes) -> bytes:
    """*data* as the one message that carries it."""
    size, rest = bytearray(), len(data)
    while rest > 0x7F:
        size.append(rest & 0x7F | 0x80)
        rest >>= 7
    size.append(rest)
    return bytes([_DATA_TAG, *size]) + data


def _number(message: bytes, at: int) -> tuple[int, int]:
    """The number at *at*, and where the next thing begins."""
    value = 0
    for place, byte in enumerate(message[at : at + 10]):
        value |= (byte & 0x7F) << 7 * place
        if byte < 0x80:
            return value, at + place + 1
    raise ValueError("litevirt sent a number that does not end")


def _decode(message: bytes) -> bytes:
    """What *message* carries. A field that came with a later version is passed over."""
    data, at = b"", 0
    while at < len(message):
        tag, at = _number(message, at)
        kind = tag & 7
        if kind == 0:
            _, at = _number(message, at)
            continue
        if kind == 2:
            size, at = _number(message, at)
        elif kind in (1, 5):
            size = 8 if kind == 1 else 4
        else:
            raise ValueError("litevirt sent a message that is none of its own")
        field = message[at : at + size]
        if len(field) != size:
            raise ValueError("litevirt sent a message that is cut off")
        at += size
        if tag == _DATA_TAG:
            data = field
    return data


def _root_certificates() -> bytes | None:
    """The authorities this machine trusts; gRPC goes by a list of its own unless it is given one."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.load_default_certs()
    trusted = context.get_ca_certs(binary_form=True)
    return "".join(map(ssl.DER_cert_to_PEM_cert, trusted)).encode() or None


def _address(address: str, port: int) -> str:
    # In one form, as gRPC takes no two kinds of address at once.
    return f"[{address if ':' in address else f'::ffff:{address}'}]:{port}"


def _channel(host: str, port: int, addresses: tuple[str, ...], *, plain: bool) -> grpc.Channel:
    """A channel to *addresses* that calls them *host*, which is whose certificate it wants."""
    target = "ipv6:" + ",".join(_address(address, port) for address in addresses)
    options = (*_OPTIONS, ("grpc.default_authority", f"[{host}]:{port}" if ":" in host else f"{host}:{port}"))
    if plain:
        return grpc.insecure_channel(target, options)
    return grpc.secure_channel(target, grpc.ssl_channel_credentials(_root_certificates()), options)


class _Call:
    """An open call, and the socket whose other end is the console's."""

    def __init__(self, channel: grpc.Channel, console: socket.socket, vm_name: str) -> None:
        self._channel = channel
        self._console = console
        start = channel.stream_stream(_PROXY_VNC, _encode, _decode)
        self.call = start(self._said(), metadata=((_VM_NAME, vm_name),))

    def _said(self) -> Iterator[bytes]:
        """What the console is told, until nobody is there any more."""
        with contextlib.suppress(OSError):
            while data := self._console.recv(_CHUNK):
                yield data
        # The host may finish drawing, to nobody, and end the call. If it does not:
        timer = threading.Timer(_END_S, self._channel.close)
        timer.daemon = True
        timer.start()

    def show(self) -> None:
        """Pass on what the console says, for as long as somebody takes it."""
        try:
            for data in self.call:
                self._console.sendall(data)
            logger.info("litevirt_console_ended")
        except (grpc.RpcError, OSError) as exc:
            logger.info("litevirt_console_lost error=%s", self.refusal() or exc)
        finally:
            self.close()

    def refusal(self) -> str | None:
        """Why the host ended the call, or ``None`` while it has not."""
        if self.call.is_active():
            return None
        return f"litevirt ended the call with status {self.call.code().name}: {self.call.details()[:_MAX_REASON]}"

    def close(self) -> None:
        self._channel.close()
        # Closing a socket does not wake a thread that reads from it.
        with contextlib.suppress(OSError):
            self._console.shutdown(socket.SHUT_RDWR)
        self._console.close()


def open_console(
    host: str, port: int, addresses: tuple[str, ...], vm_name: str, *, plain: bool, deadline: float
) -> tuple[BinaryIO, BinaryIO]:
    """Ask *host* for the console of *vm_name* and return ``(reader, writer)``, or raise.

    Only *addresses* are dialled. The certificate has to be one for *host* by an
    authority that this machine trusts; *plain* is without TLS, which is for the
    caller to allow. The host has until *deadline*, on the monotonic clock, to
    take the call.
    """
    ours, console = socket.socketpair()
    with ours:
        call = _Call(_channel(host, port, addresses, plain=plain), console, vm_name)
        timer = threading.Timer(deadline - time.monotonic(), call.close)
        timer.daemon = True
        timer.start()
        call.call.initial_metadata()  # comes with the call's end at the latest
        timer.cancel()
        # Read after the timer is cancelled: if it is not too late now, it never fired.
        if time.monotonic() >= deadline:
            raise TimeoutError("timed out asking litevirt for the console")
        refusal = call.refusal()
        if refusal is not None:
            call.close()
            raise ConnectionError(refusal)
        threading.Thread(target=call.show, name="litevirt-console", daemon=True).start()
        # Unbuffered: a console waits for an answer to each part of its greeting.
        # They keep the socket open, and the last one closes it.
        return (
            cast("BinaryIO", ours.makefile("rb", buffering=0)),
            cast("BinaryIO", ours.makefile("wb", buffering=0)),
        )
