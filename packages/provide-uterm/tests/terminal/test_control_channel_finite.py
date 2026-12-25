#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A control frame holding a number JSON cannot carry is refused, not passed on.

``1e999`` is legal JSON that decodes to infinity, and ``json`` also reads the bare
words ``NaN`` and ``Infinity``. Any of them encodes to a bare word that is not
JSON, so a peer could have the hub send every other one a frame it cannot parse.
"""

from __future__ import annotations

import pytest

from provide.uterm.control_channel import (
    ControlChunk,
    ControlFrameDecoder,
    ControlFrameProtocolError,
    DataChunk,
)


def _frame(payload: str) -> str:
    return f"\x10\x02{len(payload):08x}:{payload}"


@pytest.mark.parametrize("number", ["1e999", "-1e999", "NaN", "Infinity", "-Infinity"])
@pytest.mark.parametrize("payload", ['{"n":%s}', '{"a":{"b":[1,%s]}}'])
def test_a_number_that_is_not_finite_is_refused(number: str, payload: str) -> None:
    errors: list[str] = []
    decoder = ControlFrameDecoder(on_error=errors.append)
    with pytest.raises(ControlFrameProtocolError, match="^invalid control json$"):
        decoder.feed(_frame(payload % number))
    assert errors == ["control_frame_protocol_error"]
    # Refused whole: what follows is read as a new stream.
    assert decoder.feed("ok") == [DataChunk("ok")]


def test_the_largest_finite_numbers_are_read() -> None:
    payload = '{"n":[1.7976931348623157e308,-1e308,0.0,1e-999,1267650600228229401496703205376]}'
    [chunk] = ControlFrameDecoder().feed(_frame(payload))
    assert chunk == ControlChunk({"n": [1.7976931348623157e308, -1e308, 0.0, 0.0, 2**100]})
