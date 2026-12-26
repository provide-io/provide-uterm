#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever has a terminal or a lease is asked again whether they may, by the corpus ``withdrawn``."""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, Socket
from cf_withdrawal import (
    CORPUS,
    LINKS_LAST_S,
    SIGNED_IN_S,
    Clock,
    change_links,
    come,
    ending,
    fates,
    is_held,
    links,
    ring_in_time,
    session,
    shown,
)
from provide.uterm.cloudflare.auth import visitor
from provide.uterm.cloudflare.state.registry import KV_REFRESH_S

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.tunnel.token_hash import hash_token

LINK_ENDED, CHANGED = ending("link"), ending("changed")
# Who the Worker does not know, and what never changes there. How a session ends is another test's.
_ELSEWHERE = ("API key", "a guest", "viewers", "deleted")
CHANGES = [row for row in CORPUS["judged"] if not any(word in row["change"] for word in _ELSEWHERE)]


@pytest.fixture
def clock(monkeypatch: pytest.MonkeyPatch) -> Clock:
    return Clock(monkeypatch)


async def _change(edge: Edge, clock: Clock, change: dict[str, Any]) -> None:
    """Have happen to a session what the corpus says, all at once."""
    if change.get("sign_in") == "expired":
        clock.wait(SIGNED_IN_S)
    elif change.get("links") == "expired":
        clock.wait(LINKS_LAST_S + 1)
    entry = edge.registry.entry("s1") or {}
    new = {"revoked": links(share_token_hash=None, control_token_hash=None)}
    new["rotated"] = {"share_token_hash": hash_token("a"), "control_token_hash": hash_token("b")}
    edge.registry.say("s1", **{**entry, **new.get(change.get("links", ""), {})})
    edge.runtime.meta |= change.get("session", {})
    edge.runtime._entry_due_at = 0.0
    await edge.runtime.alarm()


@pytest.mark.parametrize("row", CHANGES, ids=lambda row: f"{row['session']}, {row['change']}")
@pytest.mark.parametrize("sleeps", [False, True])
async def test_who_goes_and_who_stays(row: dict[str, Any], sleeps: bool, clock: Clock) -> None:
    change = CORPUS["changes"][row["change"]]
    # With the sign-in alone the links go on, and with both they end together.
    lasts = SIGNED_IN_S - 1 if "sign_in" in change else LINKS_LAST_S
    until = {} if "sign_in" in change and "links" not in change else {"expires_at": clock.now + lasts}
    edge = session(clock, row["session"], **({"expires_at": None} | until))
    here = [
        opened
        for opened in CORPUS["opened"]
        if (opened["session"], opened["door"]) == (row["session"], "terminal")
        and not any(word in opened["who"] for word in _ELSEWHERE)
    ]
    assert len(here) > 5
    sockets = {str(opened["id"]): await come(edge, clock, opened["who"], opened["link"]) for opened in here}
    if sleeps:
        edge.wake()
        await edge.runtime._ensure_entry()
    await _change(edge, clock, change)
    ended = {str(end["id"]): ending(end["as"]) for end in row["ended"]}
    assert fates(sockets) == {name: ended.get(name, "stays") for name in sockets}


async def _everybody(edge: Edge, clock: Clock) -> dict[str, Socket]:
    return {
        "a guest who watches": await come(edge, clock, "nobody", "watch"),
        "a guest who drives": await come(edge, clock, "alice of another tenant", "drive"),
        "bob, with a link to watch": await come(edge, clock, "bob", "watch"),
        "bob, with a link to drive": await come(edge, clock, "bob", "drive"),
        "alice": await come(edge, clock, "alice"),
    }


WITHOUT_LINKS = {
    "a guest who watches": LINK_ENDED,
    "a guest who drives": LINK_ENDED,
    "bob, with a link to watch": "stays",
    "bob, with a link to drive": CHANGED,
    "alice": "stays",
}


@pytest.mark.parametrize("sleeps", [False, True])
async def test_a_terminal_ends_when_the_links_are_changed(sleeps: bool, clock: Clock) -> None:
    edge = session(clock)
    sockets = await _everybody(edge, clock)
    if sleeps:
        edge.wake()
    await change_links(edge, clock)
    assert fates(sockets) == WITHOUT_LINKS
    # Whoever has a right of their own comes back with that.
    assert (await come(edge, clock, "bob")).take()[0]["role"] == "operator"


@pytest.mark.parametrize("sleeps", [False, True])
async def test_a_terminal_ends_when_its_link_expires(sleeps: bool, clock: Clock) -> None:
    edge = session(clock)
    sockets = await _everybody(edge, clock)
    if sleeps:
        edge.wake()
        # That the registry does not answer says nothing of a link whose end is known.
        edge.registry.fails = True
    clock.wait(LINKS_LAST_S)
    await edge.runtime.alarm()
    # At that moment it is still good, as at the door.
    assert set(fates(sockets).values()) == {"stays"}
    await ring_in_time(edge, clock)
    assert fates(sockets) == WITHOUT_LINKS
    assert clock.now - clock.started < LINKS_LAST_S + 0.01


async def test_a_terminal_ends_soon_when_the_object_was_not_told(clock: Clock) -> None:
    edge = session(clock, expires_at=None)
    await edge.worker()
    sockets = await _everybody(edge, clock)
    edge.registry.say("s1", **CORPUS["sessions"]["of the operators"])
    await ring_in_time(edge, clock)
    assert clock.now - clock.started <= KV_REFRESH_S
    assert fates(sockets) == WITHOUT_LINKS


async def test_a_terminal_stays_while_the_registry_does_not_answer(clock: Clock) -> None:
    edge = session(clock, expires_at=None)
    await edge.worker()
    sockets = await _everybody(edge, clock)
    edge.wake()
    edge.registry.fails = True
    await ring_in_time(edge, clock)
    assert set(fates(sockets).values()) == {"stays"}


async def test_a_terminal_ends_when_the_session_is_shown_to_fewer(clock: Clock) -> None:
    edge = session(clock, "public")
    sockets = await _everybody(edge, clock)
    sockets["one of another tenant"] = await come(edge, clock, "alice of another tenant")

    async def show(visibility: str) -> None:
        body, headers = {"visibility": visibility}, shown(clock, "the system's admin")
        assert (await edge.ask("/api/sessions/s1", method="PATCH", body=body, headers=headers))[0] == 200

    await show("operator")
    left = {**dict.fromkeys(sockets, "stays"), "one of another tenant": CHANGED}
    assert fates(sockets) == left
    await show("private")
    # With the link to watch he typed by his own right, and that is gone.
    assert fates(sockets) == {**left, "bob, with a link to watch": CHANGED}


@pytest.mark.parametrize("attachment", [None, "browser:operator:s1", 'uterm-v2:{"role":"browser"}'])
async def test_a_terminal_whose_opener_is_not_known_ends_when_anything_changes(attachment: Any, clock: Clock) -> None:
    edge = session(clock)
    socket = await come(edge, clock, "alice")
    socket.attachment = attachment
    edge.wake()
    await change_links(edge, clock)
    assert socket.closed == CHANGED


async def test_who_goes_is_not_told_of_the_others(clock: Clock) -> None:
    edge = session(clock)
    edge.runtime.meta["presence"] = True
    guests = [await come(edge, clock, "nobody", link) for link in ("watch", "drive")]
    alice = await come(edge, clock, "alice")
    edge.runtime.meta["presence"] = True
    for socket in [*guests, alice]:
        socket.take()
    await change_links(edge, clock)
    assert [(guest.sent, guest.refused_sends) for guest in guests] == [([], 0), ([], 0)]
    # Those who stay hear it once, though the runtime tells the object of the closed sockets too.
    for guest in guests:
        await edge.runtime.webSocketClose(guest, 4410, "")
    assert [frame["type"] for frame in alice.take()] == ["presence_leave"] * 2


async def test_a_terminal_gives_back_its_hijack(clock: Clock) -> None:
    edge = session(clock)
    worker, guest, alice = await edge.worker(), await come(edge, clock, "nobody", "drive"), None
    alice = await come(edge, clock, "alice")
    before = json.loads(guest.attachment.partition(":")[2])
    await edge.say(guest, {"type": "hijack_request"})
    after = json.loads(guest.attachment.partition(":")[2])
    assert after["hijack_id"]
    assert after | {"hijack_id": None} == before
    worker.take()
    alice.take()
    await change_links(edge, clock)
    assert [(frame["type"], frame.get("action")) for frame in worker.take()] == [("control", "resume")]
    assert "hijack_state" in [frame["type"] for frame in alice.take()]


async def test_a_terminal_does_nothing_more_once_it_is_closed(clock: Clock) -> None:
    edge = session(clock)
    worker, guest = await edge.worker(), await come(edge, clock, "nobody", "drive")
    await change_links(edge, clock)
    worker.take()
    await edge.say(guest, {"type": "hijack_request"})
    assert worker.take() == []
    assert not await is_held(edge, clock)


async def test_what_came_with_the_message_that_closed_it_counts_no_more(
    clock: Clock, monkeypatch: pytest.MonkeyPatch
) -> None:
    edge = session(clock)
    worker, guest = await edge.worker(), await come(edge, clock, "nobody", "drive")
    worker.take()
    push, told = edge.runtime.push_worker_control, []

    async def closing(action: str, **about: Any) -> bool:
        told.append(action)
        guest.close(*LINK_ENDED)
        return await push(action, **about)

    monkeypatch.setattr(edge.runtime, "push_worker_control", closing)
    await edge.runtime.webSocketMessage(
        guest,
        "".join(encode_control_frame({"type": "hijack_request"}) for _ in range(2)),
    )
    # The hijack went with the terminal, and was not taken again.
    assert told == ["pause", "resume"]


async def test_a_terminal_is_not_opened_with_what_ended_while_the_door_was_held(
    clock: Clock, monkeypatch: pytest.MonkeyPatch
) -> None:
    from provide.uterm.cloudflare.do.session_runtime import auth

    decode = auth.decode_jwt

    async def meanwhile(what: str, status: int, who: str, link: str | None) -> None:
        edge = session(clock)
        asked, looks = shown(clock, who, link), []

        async def slow(*args: Any) -> Any:
            principal = await decode(*args)
            looks.append(principal)
            # Whoever has no link is asked for a sign-in first.
            if len(looks) == (1 if link else 2):
                if what == "the links":
                    await change_links(edge, clock)
                elif what == "the sign-in":
                    clock.wait(SIGNED_IN_S)
                else:
                    edge.runtime.meta["visibility"] = "private"
            return principal

        monkeypatch.setattr(auth, "decode_jwt", slow)
        got, _ = await edge.knock("/ws/browser/s1/term", asked)
        assert (what, got, edge.sockets) == (what, status, [])

    await meanwhile("the links", 404, "alice of another tenant", "drive")
    await meanwhile("the sign-in", 401, "alice", None)
    await meanwhile("the visibility", 403, "bob", None)


async def test_nobody_who_has_no_link_has_the_registry_asked(clock: Clock) -> None:
    edge = session(clock, expires_at=None)
    await edge.worker()
    alice = await come(edge, clock, "alice")

    async def reads() -> int:
        before = edge.registry.reads
        clock.wait(KV_REFRESH_S)
        await edge.runtime.alarm()
        return edge.registry.reads - before

    without = await reads()
    await come(edge, clock, "nobody", "watch")
    assert await reads() == without + 1
    assert alice.closed is None


async def _acquire(edge: Edge, clock: Clock, who: str, link: str | None) -> str:
    status, answer = await edge.ask(
        "/worker/s1/hijack/acquire", method="POST", body={"lease_s": 600}, headers=shown(clock, who, link)
    )
    assert status == 200
    return str(answer["hijack_id"])


@pytest.mark.parametrize("sleeps", [False, True])
@pytest.mark.parametrize(
    ("who", "link", "stays"),
    [
        ("nobody", "drive", False),
        ("bob", "drive", False),
        ("an admin of the tenant", "drive", True),
        ("an admin of the tenant", None, True),
    ],
)
async def test_a_lease_ends_with_the_link_that_it_was_taken_with(
    who: str, link: str | None, stays: bool, sleeps: bool, clock: Clock
) -> None:
    edge = session(clock)
    worker, watcher = await edge.worker(), await come(edge, clock, "alice")
    await _acquire(edge, clock, who, link)
    if sleeps:
        edge.wake()
    worker.take()
    watcher.take()
    await change_links(edge, clock)
    assert await is_held(edge, clock) is stays
    told = [(frame["action"], frame["owner"]) for frame in worker.take()]
    assert told == ([] if stays else [("resume", "access_withdrawn")])
    assert [frame["hijacked"] for frame in watcher.take()] == ([] if stays else [False])


async def test_a_lease_ends_when_its_link_expires(clock: Clock) -> None:
    edge = session(clock)
    await edge.worker()
    await _acquire(edge, clock, "nobody", "drive")
    assert edge.alarm == int((clock.now + LINKS_LAST_S + 0.0015) * 1000)
    clock.wait(LINKS_LAST_S - 1)
    await edge.runtime.alarm()
    assert await is_held(edge, clock)
    await ring_in_time(edge, clock)
    assert not await is_held(edge, clock)


async def test_a_lease_is_not_ended_for_one_that_somebody_else_had(clock: Clock) -> None:
    edge = session(clock)
    await edge.worker()
    lease = await _acquire(edge, clock, "nobody", "drive")
    path, headers = f"/worker/s1/hijack/{lease}/release", shown(clock, "nobody", "drive")
    assert (await edge.ask(path, method="POST", headers=headers))[0] == 200
    await _acquire(edge, clock, "an admin of the tenant", None)
    await change_links(edge, clock)
    assert await is_held(edge, clock)


@pytest.mark.parametrize(
    ("what", "answer"),
    [("the links", (403, {"error": "forbidden"})), ("the sign-in", (401, {"error": "authentication required"}))],
)
async def test_a_lease_is_not_granted_by_what_ended_meanwhile(
    what: str, answer: tuple[int, Any], clock: Clock, monkeypatch: pytest.MonkeyPatch
) -> None:
    edge = session(clock)
    worker = await edge.worker()
    worker.take()
    read = edge.runtime.request_json

    async def slow(request: Any) -> dict[str, Any]:
        payload = await read(request)
        if what == "the links":
            await change_links(edge, clock)
        else:
            clock.wait(SIGNED_IN_S)
        return payload

    monkeypatch.setattr(edge.runtime, "request_json", slow)
    who, link = ("nobody", "drive") if what == "the links" else ("the system's admin", None)
    asked = shown(clock, who, link)
    assert await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=asked) == answer
    assert worker.take() == []


async def test_the_alarm_is_set_for_what_ends_first(clock: Clock) -> None:
    """There is one, and whoever takes a long lease must not put off what comes sooner."""
    edge = Edge(registry=Registry({"s1": CORPUS["sessions"]["of the operators"] | links()}))
    await edge.worker()
    await ring_in_time(edge, clock) if edge.alarm else await edge.runtime.alarm()
    soon = edge.alarm
    assert soon == int((clock.now + KV_REFRESH_S) * 1000)
    for sleeps in (False, True):
        if sleeps:
            edge.wake()
        await _acquire(edge, clock, "an admin of the tenant", None)
        assert edge.alarm == soon
    # One that did not go off in all that time is not counted on.
    clock.wait(3 * KV_REFRESH_S)
    await _acquire(edge, clock, "an admin of the tenant", None)
    assert edge.alarm == int((clock.now + 600) * 1000)


def test_how_it_is_said_is_as_in_the_corpus() -> None:
    ends = (visitor.LINK_ENDED, visitor.CHANGED, visitor.SIGNED_OUT, visitor.TUNNEL_ENDED)
    assert [(end.code, end.reason) for end in ends] == [
        ending(name) for name in ("link", "changed", "signed out", "tunnel")
    ]
