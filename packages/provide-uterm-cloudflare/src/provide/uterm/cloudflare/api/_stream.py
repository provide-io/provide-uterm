#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A response body that is made while it is read."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Iterator


def stream_of(pieces: Iterator[str]) -> Any:
    """A ``ReadableStream`` of *pieces*. The next one is made when the reader has room for it."""
    from js import Object, ReadableStream, TextEncoder  # type: ignore[import-not-found]  # ty:ignore[unresolved-import]
    from pyodide.ffi import create_proxy, to_js

    encoder = TextEncoder.new()
    # JavaScript holds these for as long as somebody reads. Whoever comes to the
    # end of the stream, or gives it up, lets go of them.
    held: list[Any] = []

    def let_go(_reason: object = None) -> None:
        while held:
            held.pop().destroy()

    def pull(controller: Any) -> None:
        piece = next(pieces, None)
        if piece is None:
            controller.close()
            let_go()
        else:
            controller.enqueue(encoder.encode(piece))

    held += [create_proxy(pull), create_proxy(let_go)]
    source = to_js({"pull": held[0], "cancel": held[1]}, dict_converter=Object.fromEntries)
    return ReadableStream.new(source)
