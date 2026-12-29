#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the DeckMux presence service.

This is the part several browsers talk to at once, so what it broadcasts — and
what it declines to broadcast — is what everybody else sees.

**An anonymous identity is minted, not derived from the object.** The
reference is explicit that ``id(ws)`` is unsafe: CPython reuses an address
after collection, so a browser connecting now can be handed the presence and
the ownership of one that disconnected a moment ago. A ``uuid4`` stashed on
the connection avoids that. The corpus drives a deterministic uuid source so
the sequence is reproducible while keeping the identities distinct.

**A malformed presence update is dropped, not fatal.** The oversized
``selection`` or ``pin`` a browser can send raises inside the store; the
service swallows it, mutates nothing and broadcasts nothing, so a session
survives being poked at rather than tearing down.

**Control requests are a three-way decision.** Nobody holding control grants
it; the holder asking again releases it; anybody else asking is ignored. The
last is the one that matters — without it any viewer could take the terminal
from whoever is typing.

**The first browser is told, the rest are told about each other.** A sync goes
back to the joiner always, and out to everybody only once there is somebody
else to tell.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_deckmux_service_golden.py
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import time
import uuid
from pathlib import Path
from typing import Any

from provide.uterm.control_channel import ControlFrameDecoder, ControlFrameProtocolError, encode_control_frame
from provide.uterm.deckmux import _names as names_module
from provide.uterm.deckmux._service import DeckMuxPresence

OUT = Path(__file__).with_name("deckmux_service_golden.json")


class _Hub:
    """A hub that records what it was asked to broadcast."""

    def __init__(self) -> None:
        self.sent: list[dict[str, Any]] = []

    async def broadcast(self, worker_id: str, msg: dict[str, Any]) -> None:
        self.sent.append({"worker_id": worker_id, "msg": msg})


class _Socket:
    """A browser connection the service can stash an identity on."""


class _Principal:
    """An authenticated principal, as the hub hands them over."""

    def __init__(self, subject_id: str, display_name: str | None = None, tenant_id: str | None = "acme") -> None:
        self.subject_id = subject_id
        self.tenant_id = tenant_id
        if display_name is not None:
            self.display_name = display_name


class _Hex:
    """Just enough of a UUID for the code under test."""

    def __init__(self, value: str) -> None:
        self.hex = value


_COUNTER = 0


def _reset_uuids() -> None:
    """Start the identity counter again.

    Per scenario rather than per run, so each one replays on its own — a
    single global counter would make every scenario's identities depend on
    how many connections the ones before it happened to make.
    """
    global _COUNTER
    _COUNTER = 0


def _deterministic_uuids() -> None:
    """Replace uuid4 with a counter so the corpus is reproducible."""

    def _next() -> Any:
        global _COUNTER
        _COUNTER += 1
        return _Hex(f"{_COUNTER:032x}")

    uuid.uuid4 = _next  # type: ignore[assignment]


def _wire(hub: _Hub) -> list[dict[str, Any]]:
    """The broadcasts recorded so far, then forgotten."""
    sent = list(hub.sent)
    hub.sent.clear()
    return sent


async def _scenario_joining() -> dict[str, Any]:
    """Who is told what when browsers arrive and leave."""
    hub = _Hub()
    service = DeckMuxPresence(hub)
    first, second = _Socket(), _Socket()

    first_sync = await service.on_browser_connect("w1", first, "operator")
    after_first = _wire(hub)
    second_sync = await service.on_browser_connect("w1", second, "viewer")
    after_second = _wire(hub)

    await service.on_browser_disconnect("w1", second)
    after_leave = _wire(hub)
    # Leaving twice: the second has nobody to remove and so tells nobody.
    await service.on_browser_disconnect("w1", second)
    after_second_leave = _wire(hub)

    return {
        "first_sync": first_sync,
        "broadcast_after_first": after_first,
        "second_sync": second_sync,
        "broadcast_after_second": after_second,
        "broadcast_after_leave": after_leave,
        "broadcast_after_leaving_twice": after_second_leave,
    }


async def _scenario_identity() -> dict[str, Any]:
    """How a participant is named."""
    hub = _Hub()
    service = DeckMuxPresence(hub)

    anonymous = await service.on_browser_connect("w1", _Socket(), "viewer")
    named = await service.on_browser_connect("w2", _Socket(), "viewer", _Principal("sre:alice", "Alice"))
    unnamed = await service.on_browser_connect("w3", _Socket(), "viewer", _Principal("sre:bob"))
    blank = await service.on_browser_connect("w4", _Socket(), "viewer", _Principal("sre:carol", ""))
    _wire(hub)

    return {
        "anonymous": anonymous,
        "named": named,
        "unnamed_principal": unnamed,
        "blank_display_name": blank,
    }


async def _scenario_stable_identity() -> dict[str, Any]:
    """One connection object keeps its identity across calls.

    An identity that changed between connect and update would leave the update
    unable to find the participant the connect had added.
    """
    service = DeckMuxPresence(_Hub())
    stable = _Socket()
    first = await service.on_browser_connect("w1", stable, "viewer")
    await service.on_browser_disconnect("w1", stable)
    again = await service.on_browser_connect("w1", stable, "viewer")
    return {"first": first, "again": again}


async def _scenario_updates() -> dict[str, Any]:
    """What a presence update does, and what a bad one does not."""
    hub = _Hub()
    service = DeckMuxPresence(hub)
    ws = _Socket()
    await service.on_browser_connect("w1", ws, "operator")
    _wire(hub)

    await service.handle_message("w1", ws, {"type": "presence_update", "scroll_line": 5, "typing": True})
    good = _wire(hub)

    await service.handle_message("w1", ws, {"type": "presence_update", "scroll_line": 99, "pin": {"a": "x" * 4000}})
    oversized = _wire(hub)

    await service.handle_message("w1", ws, {"type": "presence_update", "nonsense": 1})
    unknown_field = _wire(hub)

    await service.handle_message("w1", _Socket(), {"type": "presence_update", "scroll_line": 1})
    stranger = _wire(hub)

    await service.handle_message("w1", ws, {"type": "nonsense"})
    unknown_type = _wire(hub)

    store = service.get_presence_store("w1")
    user = store.get(next(iter(p.user_id for p in store.get_all())))

    return {
        "broadcast_on_update": good,
        "broadcast_on_oversized_pin": oversized,
        "state_after_oversized_pin": user.to_dict() if user else None,
        "broadcast_on_unknown_field": unknown_field,
        "broadcast_from_a_stranger": stranger,
        "broadcast_on_unknown_type": unknown_type,
    }


# Fields of an owner's presence_update, as wire text. The reference stores each
# value as sent and broadcasts it back; it checks the shape of selection and pin
# only, and refuses the whole update for any number that is not finite.
UPDATE_FIELDS = [
    '"scroll_line": 3.7',
    '"scroll_line": "abc"',
    '"scroll_line": null',
    '"total_lines": [1, "a"]',
    '"cols": true',
    '"rows": {"a": 1}',
    '"typing": 1',
    '"typing": 0',
    '"typing": "yes"',
    '"typing": ""',
    '"typing": null',
    '"typing": []',
    '"typing": {}',
    '"typing": [0]',
    '"typing": {"a": 1}',
    '"typing": true',
    '"scroll_range": [1, 2]',
    '"scroll_range": []',
    '"scroll_range": "a\\u00e9\\ud834\\udd1e"',
    '"scroll_range": {"b": 1, "a": 2}',
    '"scroll_range": null',
    '"scroll_range": 5',
    '"scroll_range": 1.5',
    '"scroll_range": true',
    '"selection": [1]',
    '"selection": {}',
]


async def _join_owner(service: DeckMuxPresence, ws: _Socket) -> _Principal:
    who = _Principal("u1", "Alice")
    sync = await service.on_browser_connect("w1", ws, "operator", who)
    store = service.get_presence_store("w1")
    store.set_owner(sync["your_id"])
    owner = store.get_owner()
    if owner is None or owner.user_id != sync["your_id"]:
        raise AssertionError("The connected operator must own the session")
    return who


async def _record_update_wire(fields: str) -> dict[str, Any]:
    """The broadcast for one update, and whether it cleared the warning."""
    hub = _Hub()
    service = DeckMuxPresence(hub)
    ws = _Socket()
    who = await _join_owner(service, ws)
    _wire(hub)
    transfer = service.get_transfer_manager("w1")
    warned, _ = transfer.check_auto_transfer(25.0, ["u2"])
    if not warned:
        raise AssertionError("Missing initial idle warning")
    raw = f'{{"type": "presence_update", {fields}}}'
    await service.handle_message("w1", ws, json.loads(raw), who)
    warns_again, _ = transfer.check_auto_transfer(25.0, ["u2"])
    return {"raw": raw, "broadcast": _wire(hub), "warning_reset": warns_again}


#: Number literals whose text a port with one number type would change. The
#: last four selections measure 2048 and 2049 in turn, a float's point included.
UPDATE_NUMBERS = [
    *(
        f'"scroll_line": {literal}'
        for literal in ("3", "3.0", "-0.0", "-0", "0.0", "1e2", "1E22", "2.5", "9007199254740993", "1e400", "-1e400")
    ),
    '"scroll_range": [1.0, 2, 1e400]',
    '"typing": 0.0',
    '"typing": -0.0',
    '"typing": 1.0',
    '"typing": 1e400',
    '"typing": 18446744073709551616',
    '"selection": {"a": {"b": [1.0, 12345678901234567890, 1e400, null]}}',
    '"selection": 3.0',
    '"pin": 1e400',
    '"pin": 9007199254740993',
    '"selection": {"a": [' + ", ".join(["3.0"] * 407) + ', "xx"]}',
    '"selection": {"a": [' + ", ".join(["3.0"] * 407) + ', "xxx"]}',
    '"selection": {"a": [' + ", ".join(["1e400"] * 203) + ', "xxxxxxx"]}',
    '"selection": {"a": [' + ", ".join(["1e400"] * 203) + ', "xxxxxxxx"]}',
]


async def _record_update_numbers(fields: str) -> dict[str, Any]:
    """The text one update goes back out as, from the frame to the frame."""
    hub = _Hub()
    service = DeckMuxPresence(hub)
    ws = _Socket()
    who = await _join_owner(service, ws)
    _wire(hub)
    transfer = service.get_transfer_manager("w1")
    warned, _ = transfer.check_auto_transfer(25.0, ["u2"])
    if not warned:
        raise AssertionError("Missing initial idle warning")
    raw = f'{{"type": "presence_update", {fields}}}'
    # A frame holding a number that is not finite never gets as far as the service.
    with contextlib.suppress(ControlFrameProtocolError):
        for event in ControlFrameDecoder().feed(f"\x10\x02{len(raw):08x}:{raw}"):
            await service.handle_message("w1", ws, dict(event.control), who)
    warns_again, _ = transfer.check_auto_transfer(25.0, ["u2"])
    sent = [encode_control_frame(record["msg"]) for record in _wire(hub)]
    return {"raw": raw, "sent": sent, "warning_reset": warns_again}


async def _scenario_queue() -> dict[str, Any]:
    """Keystrokes from somebody who cannot type yet."""
    hub = _Hub()
    service = DeckMuxPresence(hub)
    ws = _Socket()
    await service.on_browser_connect("w1", ws, "viewer")
    _wire(hub)

    await service.handle_message("w1", ws, {"type": "queued_input", "keys": "ls"})
    queued = _wire(hub)
    await service.handle_message("w1", ws, {"type": "queued_input", "keys": "\x1b[A"})
    queued_arrow = _wire(hub)
    await service.handle_message("w1", ws, {"type": "queued_input"})
    queued_nothing = _wire(hub)
    await service.handle_message("w1", _Socket(), {"type": "queued_input", "keys": "rm"})
    queued_stranger = _wire(hub)
    # What is no text is no keystroke: it is dropped, and nothing said of it.
    queued_no_text = []
    for keys in (None, 5, 1.5, True, [], ["ls"], {}, {"a": "ls"}):
        await service.handle_message("w1", ws, {"type": "queued_input", "keys": keys})
        queued_no_text.append({"keys": keys, "broadcast": _wire(hub)})
    await service.handle_message("w1", ws, {"type": "queued_input", "keys": "!"})

    return {
        "broadcast_on_queue": queued,
        "broadcast_on_arrow": queued_arrow,
        "broadcast_on_no_keys": queued_nothing,
        "broadcast_on_no_text": queued_no_text,
        "broadcast_after_no_text": _wire(hub),
        "broadcast_from_a_stranger": queued_stranger,
    }


async def _scenario_control() -> dict[str, Any]:
    """Who gets the terminal."""
    hub = _Hub()
    service = DeckMuxPresence(hub)
    first, second = _Socket(), _Socket()
    await service.on_browser_connect("w1", first, "operator")
    await service.on_browser_connect("w1", second, "viewer")
    _wire(hub)

    await service.handle_message("w1", first, {"type": "control_request"})
    granted = _wire(hub)
    owner_after_grant = service.get_presence_store("w1").get_owner()

    # Somebody else asking while it is held is ignored — otherwise any viewer
    # could take the terminal from whoever is typing.
    await service.handle_message("w1", second, {"type": "control_request"})
    refused = _wire(hub)
    owner_after_refusal = service.get_presence_store("w1").get_owner()

    await service.handle_message("w1", first, {"type": "control_request"})
    released = _wire(hub)
    owner_after_release = service.get_presence_store("w1").get_owner()

    # With control free, the one who was refused can now have it, and their
    # queued keystrokes travel with it.
    await service.handle_message("w1", second, {"type": "queued_input", "keys": "ls"})
    _wire(hub)
    await service.handle_message("w1", second, {"type": "control_request"})
    granted_with_queue = _wire(hub)

    return {
        "broadcast_on_grant": granted,
        "owner_after_grant": owner_after_grant.user_id if owner_after_grant else None,
        "broadcast_on_refusal": refused,
        "owner_after_refusal": owner_after_refusal.user_id if owner_after_refusal else None,
        "broadcast_on_release": released,
        "owner_after_release": owner_after_release.user_id if owner_after_release else None,
        "broadcast_on_grant_with_a_queue": granted_with_queue,
    }


async def _scenario_guards() -> dict[str, Any]:
    """What a browser is not allowed to say about itself.

    The field set is an allow-list, so a browser cannot promote itself to
    owner, hand itself a colour, or write its own queue display — each of
    which is a claim only the server gets to make.
    """
    hub = _Hub()
    service = DeckMuxPresence(hub)
    first, second = _Socket(), _Socket()
    await service.on_browser_connect("w1", first, "operator")
    await service.on_browser_connect("w1", second, "viewer")
    _wire(hub)

    await service.handle_message("w1", second, {"type": "presence_update", "is_owner": True})
    claimed_ownership = _wire(hub)
    owner_after_claim = service.get_presence_store("w1").get_owner()

    await service.handle_message("w1", second, {"type": "presence_update", "color": "#000000", "name": "Administrator"})
    claimed_identity = _wire(hub)

    await service.handle_message("w1", second, {"type": "presence_update", "queued_keys": "rm -rf /"})
    claimed_queue = _wire(hub)

    selection = {"start": {"row": 1, "col": 2}, "end": {"row": 3, "col": 4}}
    await service.handle_message("w1", second, {"type": "presence_update", "selection": selection})
    sent_selection = _wire(hub)

    return {
        "broadcast_on_claimed_ownership": claimed_ownership,
        "owner_after_claim": owner_after_claim.user_id if owner_after_claim else None,
        "broadcast_on_claimed_identity": claimed_identity,
        "broadcast_on_claimed_queue": claimed_queue,
        "broadcast_on_selection": sent_selection,
    }


async def _scenario_colors() -> dict[str, Any]:
    """Every participant in a session is a different colour.

    Two people rendered identically cannot be told apart in a shared
    terminal, so the walk has to see what the store already holds.
    """
    hub = _Hub()
    service = DeckMuxPresence(hub)
    # As many browsers as there are colours, so the walk has to run: with a
    # smaller room the natural picks may happen not to collide at all.
    for _ in range(len(names_module._COLORS)):
        await service.on_browser_connect("w1", _Socket(), "viewer")
    _wire(hub)
    users = service.get_presence_store("w1").get_all()
    return {
        "colors": [user.color for user in users],
        "all_distinct": len({user.color for user in users}) == len(users),
    }


async def _scenario_idle() -> dict[str, Any]:
    """Who only watches stays on the list, however long they sit still.

    A connection that dropped is taken off by its own end, not by the clock.
    """
    service = DeckMuxPresence(_Hub())
    await service.on_browser_connect("w1", _Socket(), "viewer")
    watcher = service.get_presence_store("w1").get_all()[0]
    watcher.last_activity_at = time.time() - 3600
    return {"joiner_sync": await service.on_browser_connect("w1", _Socket(), "viewer")}


async def _scenario_tabs() -> dict[str, Any]:
    """One person's second tab, and each of the two closed.

    The second takes nothing from the first: the control it has, where it looks
    and its colour stay, only the role is the newest one's. Nobody has left until
    the last of them is closed. A connection that never joined takes nobody away,
    though it is that same person's.
    """
    hub = _Hub()
    service = DeckMuxPresence(hub)
    alice = _Principal("sre:alice", "Alice")
    other, first, second = _Socket(), _Socket(), _Socket()
    await service.on_browser_connect("w1", other, "viewer")
    await service.on_browser_connect("w1", first, "viewer", alice)
    await service.handle_message("w1", first, {"type": "control_request"}, alice)
    await service.handle_message("w1", first, {"type": "presence_update", "scroll_line": 7}, alice)
    _wire(hub)
    second_sync = await service.on_browser_connect("w1", second, "operator", alice)
    after_second = _wire(hub)
    closed = {}
    for name, tab in (("never_joined", _Socket()), ("first", first), ("first_again", first), ("second", second)):
        await service.on_browser_disconnect("w1", tab)
        closed[name] = {
            "broadcast": _wire(hub),
            "users": [user.user_id for user in service.get_presence_store("w1").get_all()],
        }
    return {"second_sync": second_sync, "broadcast_after_second": after_second, "closed": closed}


async def _scenario_namesakes() -> dict[str, Any]:
    """People of one name who are of two tenants, or of none, are not each other.

    The ``user_id`` is the tenant, a slash and the name; the tenant is empty for
    whoever has none. The name that is shown stays the name.
    """
    hub = _Hub()
    service = DeckMuxPresence(hub)
    people = [_Principal("alice", tenant_id=tenant) for tenant in ("acme", "globex", None)]
    people.append(_Principal("acme/alice", tenant_id=None))
    tabs = [_Socket() for _ in people]
    syncs = [
        await service.on_browser_connect("w1", tab, "viewer", person) for tab, person in zip(tabs, people, strict=True)
    ]
    _wire(hub)
    steps = {}
    for name, index, message in (
        ("asks", 0, {"type": "control_request"}),
        # Somebody else holds it: nothing happens.
        ("a_namesake_asks", 1, {"type": "control_request"}),
        ("one_without_a_tenant_asks", 2, {"type": "control_request"}),
        ("a_namesake_moves", 1, {"type": "presence_update", "scroll_line": 7}),
        ("types", 2, {"type": "queued_input", "keys": "ls"}),
        ("gives_it_back", 0, {"type": "control_request"}),
    ):
        await service.handle_message("w1", tabs[index], message, people[index])
        steps[name] = _wire(hub)
    await service.on_browser_disconnect("w1", tabs[2])
    return {"last_sync": syncs[-1], "steps": steps, "broadcast_on_leave": _wire(hub)}


async def _scenario_last_one_out() -> dict[str, Any]:
    """Nothing of a session is kept once nobody is in it.

    Not even what they had typed: whoever comes next under the id asks for
    control and must not get the keys of the last one.
    """
    hub = _Hub()
    service = DeckMuxPresence(hub)
    alice = _Principal("sre:alice", "Alice")
    first = _Socket()
    await service.on_browser_connect("w1", first, "viewer", alice)
    await service.handle_message("w1", first, {"type": "queued_input", "keys": "ls"}, alice)
    _wire(hub)
    await service.on_browser_disconnect("w1", first)
    left = _wire(hub)
    kept = sorted({*service.presence_stores, *service.transfer_managers})
    again = _Socket()
    sync = await service.on_browser_connect("w1", again, "viewer", alice)
    await service.handle_message("w1", again, {"type": "control_request"}, alice)
    return {"broadcast_on_leave": left, "kept": kept, "sync_again": sync, "broadcast_on_grant": _wire(hub)}


async def _scenario_containers() -> dict[str, Any]:
    """Per-worker containers."""
    service = DeckMuxPresence(_Hub())

    store_a = service.get_presence_store("w1")
    store_b = service.get_presence_store("w2")
    same_store = service.get_presence_store("w1") is store_a

    default_tm = service.get_transfer_manager("w1")
    configured_tm = service.get_transfer_manager("w2", {"auto_transfer_idle_s": 5, "keystroke_queue": "replay"})
    # Config only applies at creation; asking again with different settings
    # returns the manager that already exists.
    ignored_config = service.get_transfer_manager("w2", {"auto_transfer_idle_s": 999})

    return {
        "separate_stores": store_a is not store_b,
        "same_store_when_asked_twice": same_store,
        "default_idle_s": default_tm._auto_idle_s,
        "default_queue_mode": default_tm.queue_mode,
        "configured_idle_s": configured_tm._auto_idle_s,
        "configured_queue_mode": configured_tm.queue_mode,
        "config_ignored_on_second_call": ignored_config._auto_idle_s,
    }


async def _build() -> dict[str, Any]:
    """Run every scenario in order under the deterministic uuid source."""
    scenarios = {
        "joining": _scenario_joining,
        "identity": _scenario_identity,
        "stable_identity": _scenario_stable_identity,
        "updates": _scenario_updates,
        "queue": _scenario_queue,
        "control": _scenario_control,
        "guards": _scenario_guards,
        "colors": _scenario_colors,
        "idle": _scenario_idle,
        "tabs": _scenario_tabs,
        "last_one_out": _scenario_last_one_out,
        "namesakes": _scenario_namesakes,
        "containers": _scenario_containers,
    }
    recorded: dict[str, Any] = {}
    for name, scenario in scenarios.items():
        _reset_uuids()
        recorded[name] = await scenario()
    recorded["update_wire"] = [await _record_update_wire(fields) for fields in UPDATE_FIELDS]
    recorded["update_numbers"] = [await _record_update_numbers(fields) for fields in UPDATE_NUMBERS]
    return recorded


def main() -> int:
    """Write the golden corpus and report the scenario count."""
    _deterministic_uuids()
    corpus = asyncio.run(_build())
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(corpus)} scenarios)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
