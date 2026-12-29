#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the corpus ``withdrawn`` promises, whoever generates it next.

It is made by the server itself, so agreeing with it says little here. These are
the promises that no new version of it may break unnoticed.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

CORPUS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "withdrawn_golden.json").read_text("utf-8")
)
OPENED: dict[int, dict[str, Any]] = {row["id"]: row for row in CORPUS["opened"]}
ROLES = ("viewer", "operator", "admin")


def _ended(session: str, change: str) -> dict[int, dict[str, Any]]:
    [row] = [row for row in CORPUS["judged"] if (row["session"], row["change"]) == (session, change)]
    return {end["id"]: end for end in row["ended"]}


def _without_link(row: dict[str, Any]) -> dict[str, Any] | None:
    """What the same person is let in as who comes to the same door without a link."""
    same = [
        other
        for other in OPENED.values()
        if other["link"] is None and all(other[name] == row[name] for name in ("session", "door", "who"))
    ]
    return same[0] if same else None


@pytest.mark.parametrize("session", CORPUS["sessions"])
def test_where_nothing_changes_nobody_goes(session: str) -> None:
    assert _ended(session, "nothing") == _ended(session, "the session is deleted") == {}


@pytest.mark.parametrize("session", CORPUS["sessions"])
@pytest.mark.parametrize("change", ["the links are revoked", "the links are rotated", "the links expire"])
def test_without_the_link_everybody_has_what_they_would_be_let_in_with(session: str, change: str) -> None:
    ended = _ended(session, change)
    for row in OPENED.values():
        if row["session"] != session:
            continue
        end, left = ended.get(row["id"]), _without_link(row)
        if left is None:
            # Not one is left, and no browser comes back.
            assert end is not None, row
            assert end["as"] == "link", row
        elif ROLES.index(left.get("role", "viewer")) < ROLES.index(row.get("role", "viewer")) or (
            left.get("only_watch") and not row.get("only_watch")
        ):
            assert end is not None, row
            assert end["as"] == "changed", row
        else:
            assert end is None, row


@pytest.mark.parametrize("session", CORPUS["sessions"])
@pytest.mark.parametrize("change", ["the API key is revoked", "the API key expires"])
def test_an_api_key_ends_only_what_it_opened(session: str, change: str) -> None:
    ended = _ended(session, change)
    for row in OPENED.values():
        if row["session"] == session and row["who"] == "an API key" and row["link"] is None:
            assert ended.pop(row["id"]) | {"id": 0} == {
                "id": 0,
                "as": "changed",
                "status": 401,
                "detail": "authentication required",
            }
    assert {OPENED[number]["who"] for number in ended} <= {"an API key"}


@pytest.mark.parametrize("session", CORPUS["sessions"])
@pytest.mark.parametrize("change", [name for name, change in CORPUS["changes"].items() if "sign_in" in change])
def test_nothing_outlives_the_sign_in_that_opened_it(session: str, change: str) -> None:
    ended = _ended(session, change)
    for row in OPENED.values():
        if row["session"] != session or row["who"] in ("nobody", "an API key"):
            continue
        # Whoever was revoked as well does not come back with another sign-in. That is of the
        # guests who have nothing but their token.
        guest = row["who"] == "a guest whose token is old" and row["link"] is None
        revoked = guest and "viewers" in CORPUS["changes"][change]
        assert ended[row["id"]]["as"] == ("link" if revoked else "signed out"), row


def test_who_is_left_after_a_session_moves_is_let_in_there() -> None:
    """Of another tenant nobody stays by their name but whoever administers everything."""
    for session, about in CORPUS["sessions"].items():
        if about["tenant_id"] is None:
            continue
        ended = _ended(session, "moved to another tenant")
        stay = {row["who"] for row in OPENED.values() if row["session"] == session and row["id"] not in ended}
        named = {
            row["who"]
            for row in OPENED.values()
            if row["session"] == session
            and row["id"] not in ended
            and row["link"] is None
            and row["door"] != "terminal"
        }
        assert "the system's admin" in stay
        assert not named & {"alice", "bob", "carol, who only views", "an admin of the tenant", "an API key"}, session


def test_silence_ends_nothing_that_is_not_gone() -> None:
    for row in CORPUS["engine"]:
        if row["change"] == "the sign-in ends" and row["open"]["who"] == "bob":
            # Whatever the engine says.
            assert row["end"]["as"] == "signed out", row
            continue
        silent = row["otherwise"] is None and not row["answers"]
        if silent and row["change"] == "nothing":
            assert row["end"] == "no answer", row
        if row["otherwise"] == {"allow": False} and not row["answers"]:
            assert row["end"]["as"] in ("changed", "link"), row
        if row["change"] == "nothing":
            assert row["end"] in (None, "no answer") or row["end"]["as"] == "changed", row


def test_it_is_borne_for_five_minutes_and_no_longer() -> None:
    [silence] = [case["steps"] for case in CORPUS["patience"] if case["name"] == "silence"]
    assert sum(step["again_in_s"] for step in silence[:-1]) == silence[-1]["at"] == 300
    assert silence[-1]["again_in_s"] is None
    assert max(step["again_in_s"] for step in silence[:-1]) <= CORPUS["every_s"] == 60


def test_whoever_is_closed_is_told_a_reason_of_the_corpus() -> None:
    ends = {(end["code"], end["reason"]) for end in CORPUS["ends"].values()}
    events = [end["event"] for end in CORPUS["ends"].values() if "event" in end]
    seen = [end for scenario in CORPUS["scenarios"] for step in scenario["steps"] for end in step["ended"].values()]
    assert len(seen) > 20
    for end in seen:
        if "code" in end:
            assert (end["code"], end["reason"]) in ends
        elif "event" in end:
            assert end["event"] in events
        elif end:
            assert end["status"] in (401, 403, 404)


def test_an_agent_ends_only_when_its_token_is_taken_back() -> None:
    rows = CORPUS["agents"]
    assert {row["as"] for row in rows} == {None, "tunnel"}
    for row in rows:
        gone = row["tokens"] is None or row["tokens"]["worker"] != "run"
        if row["came_with"] == "every worker":
            assert (row["let_in"], row["as"]) == (True, None), row
        else:
            assert row["as"] == ("tunnel" if gone else None), row
            assert not (gone and row["let_in"]), row
    [ended] = [row for row in rows if (row["came_with"], row["change"]) == ("tunnel", "it ends")]
    assert not ended["let_in"]


def test_no_token_is_forgotten_that_could_still_be_taken_back_from_an_agent() -> None:
    assert not any(row["forgotten"] for row in CORPUS["forgotten"] if row["agent"] == "tunnel")
    assert any(row["forgotten"] for row in CORPUS["forgotten"])


USES = ("heartbeat", "send", "step", "gui/click", "gui/type", "gui/key", "gui/drag")


def test_a_lease_lasts_as_long_as_the_newest_sign_in_of_whoever_took_it() -> None:
    for row in CORPUS["newer_sign_ins"]:
        old, new = row["before"], row["newer"]
        if row["carries"]:
            assert old | {"good_until": 0} == new | {"good_until": 0}, row
            assert new["good_until"] > old["good_until"], row
    assert {step["how"] for lease in CORPUS["leases"] for step in lease["steps"]} > {*USES, "events"}
    for lease in CORPUS["leases"]:
        [took, *steps] = lease["steps"]
        lasts = took["by"]["ends_in_s"]
        for step in steps:
            who = step["by"] or {}
            same = all(who.get(name) == took["by"][name] for name in ("subject", "tenant"))
            if same and step["how"] in USES and step["status"] == 200:
                lasts = max(lasts, who["ends_in_s"])
            assert step["lasts_s"] in (lasts, None), lease["name"]
            assert step["lasts_s"] is not None or step["by"] is None, lease["name"]
