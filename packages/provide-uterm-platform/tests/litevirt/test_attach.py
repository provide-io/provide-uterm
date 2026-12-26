#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A graphical session of the server over the console of a litevirt host."""

from __future__ import annotations

import struct
import time

import pytest
from provide.uterm.server.graphical_targets import GraphicalTargetDefinition
from provide.uterm.server.rfb_session import HandshakeError, RfbGraphicalSession
from provide.uterm.server.vnc_upstream import checked_addresses, dial_config_from_target

from provide.uterm.litevirt import _decode, _encode

from ._litevirt_host import WAIT_S, LitevirtHost

HERE = ("127.0.0.1",)
READY = b"RFB 003.008\n" + bytes([1, 1]) + struct.pack(">I", 0) + struct.pack(">HH", 2, 1) + bytes(20)
PICTURE = struct.pack(">BxHHHHHi", 0, 1, 0, 0, 2, 1, 0) + bytes([1, 2, 3, 0, 4, 5, 6, 0])


async def _attach(host: LitevirtHost, limit: float = WAIT_S) -> RfbGraphicalSession:
    config = {"vm_name": "vm1", "insecure_no_tls": True}
    target = GraphicalTargetDefinition(
        target_id="t", protocol="litevirt", endpoint=f"127.0.0.1:{host.port}", config=config
    )
    dial = dial_config_from_target(target)
    assert dial is not None
    assert await checked_addresses(dial, block_private=False) == HERE
    return RfbGraphicalSession.connect(dial, HERE, time.monotonic() + limit)


async def test_a_session_shows_the_screen_and_takes_keys() -> None:
    greeting = _encode(READY)
    with LitevirtHost(greeting=greeting) as host:
        session = await _attach(host)
        call = host.call()
        assert call.metadata["x-vm-name"] == "vm1"
        call.say(_encode(PICTURE))
        until = time.monotonic() + WAIT_S
        while bytes(session.screenshot().pixels) != bytes([3, 2, 1, 255, 6, 5, 4, 255]):
            assert time.monotonic() < until
            time.sleep(0.01)
        session.inject_key(0x61, True)
        heard = b""
        while not heard.endswith(bytes([4, 1, 0, 0, 0, 0, 0, 0x61])):
            message = call.heard()
            assert message is not None
            heard += _decode(message)
        session.close()
        assert call.over.wait(WAIT_S)


async def test_a_console_that_says_nothing_is_let_go() -> None:
    with LitevirtHost() as host:
        with pytest.raises(HandshakeError):
            await _attach(host, 0.3)
        assert host.call().over.wait(WAIT_S)
