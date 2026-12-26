#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A litevirt host, as far as the consoles of its machines go: gRPC, spoken for real."""

from __future__ import annotations

import datetime as dt
import queue
import threading
from concurrent import futures
from typing import TYPE_CHECKING, Any

import grpc
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

if TYPE_CHECKING:
    from collections.abc import Iterator

WAIT_S = 10.0


def certificate_for(name: str) -> tuple[bytes, bytes]:
    """A key, and a certificate for *name* that it has signed itself."""
    key = ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, name)])
    now = dt.datetime.now(dt.UTC)
    signed = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - dt.timedelta(days=1))
        .not_valid_after(now + dt.timedelta(days=1))
        .add_extension(x509.SubjectAlternativeName([x509.DNSName(name)]), critical=False)
        .add_extension(x509.BasicConstraints(ca=True, path_length=None), critical=True)
        .sign(key, hashes.SHA256())
    )
    pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption())
    return pem, signed.public_bytes(serialization.Encoding.PEM)


class ConsoleCall:
    """One call for a console, as the host sees it. It ends with :meth:`end`."""

    def __init__(self, details: grpc.HandlerCallDetails) -> None:
        self.method: str = details.method
        self.metadata: dict[str, Any] = dict(details.invocation_metadata)
        self.peer = ""
        self.over = threading.Event()  # nothing more passes, either way
        self._heard: queue.SimpleQueue[bytes | None] = queue.SimpleQueue()
        self._says: queue.SimpleQueue[bytes | None] = queue.SimpleQueue()

    def say(self, message: bytes) -> None:
        """Send *message*, which is one of the protocol's and not only what it carries."""
        self._says.put(message)

    def end(self) -> None:
        self._says.put(None)

    def heard(self) -> bytes | None:
        """The next message, or ``None`` when there are no more."""
        return self._heard.get(timeout=WAIT_S)

    def serve(self, messages: Iterator[bytes], context: grpc.ServicerContext) -> Iterator[bytes]:
        self.peer = context.peer()
        if not context.add_callback(self._end):
            self._end()
        threading.Thread(target=self._listen, args=(messages,), daemon=True).start()
        while (message := self._says.get()) is not None:
            yield message

    def _end(self) -> None:
        self.over.set()
        self.end()

    def _listen(self, messages: Iterator[bytes]) -> None:
        try:
            for message in messages:
                self._heard.put(message)
        except Exception:
            return
        self._heard.put(None)


class LitevirtHost(grpc.GenericRpcHandler):
    """Takes each call at once, or does with it what *answer* does, and says *greeting* first."""

    def __init__(
        self, certificate: tuple[bytes, bytes] | None = None, *, answer: Any = None, greeting: bytes | None = None
    ) -> None:
        self._answer = answer
        self._greeting = greeting
        self._calls: queue.SimpleQueue[ConsoleCall] = queue.SimpleQueue()
        self._server = grpc.server(futures.ThreadPoolExecutor(8))
        self._server.add_generic_rpc_handlers((self,))
        if certificate is None:
            self.port = self._server.add_insecure_port("127.0.0.1:0")
        else:
            self.port = self._server.add_secure_port("127.0.0.1:0", grpc.ssl_server_credentials([certificate]))

    def __enter__(self) -> LitevirtHost:
        self._server.start()
        return self

    def __exit__(self, *_exc: object) -> None:
        self._server.stop(None).wait(WAIT_S)

    def call(self) -> ConsoleCall:
        return self._calls.get(timeout=WAIT_S)

    @property
    def was_called(self) -> bool:
        return not self._calls.empty()

    def service(self, details: grpc.HandlerCallDetails) -> grpc.RpcMethodHandler:
        call = ConsoleCall(details)
        if self._greeting is not None:
            call.say(self._greeting)

        def serve(messages: Iterator[bytes], context: grpc.ServicerContext) -> Iterator[bytes]:
            self._calls.put(call)
            if self._answer is not None:
                self._answer(context)
            context.send_initial_metadata(())
            yield from call.serve(messages, context)

        return grpc.stream_stream_rpc_method_handler(serve)
