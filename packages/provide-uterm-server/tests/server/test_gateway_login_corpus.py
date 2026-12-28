#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the corpus ``gatewaylogin`` promises, whoever generates it next.

It is made by the server itself, so agreeing with it says little here. These are
the promises that no new version of it may break unnoticed.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

CORPUS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "gatewaylogin_golden.json").read_text("utf-8")
)
SCENARIOS: dict[str, dict[str, Any]] = {scenario["name"]: scenario for scenario in CORPUS["scenarios"]}
STEPS = [step for scenario in SCENARIOS.values() for step in scenario["steps"] if "answer" in step and "path" in step]


def _passed(step: dict[str, Any]) -> bool:
    return any(value.startswith("UtermGateway ") for value in step.get("authorization", []))


def test_a_pass_opens_the_three_doors_and_nothing_else() -> None:
    good = [step for step in STEPS if _passed(step) and step["answer"].get("status") == 200]
    assert {(step["method"], step["path"]) for step in good} == {
        ("POST", "/api/gateway/key"),
        ("GET", "/api/gateway/sessions"),
    }
    for step in STEPS:
        if step["path"].startswith("/api/gateway/") and not _passed(step):
            assert step["answer"]["status"] == 401, step["what"]


def test_every_refused_pass_gets_the_same_answer_but_for_one_from_before_the_start() -> None:
    answers: dict[int, set[str]] = {401: set(), 503: set()}
    for step in STEPS:
        answer = step["answer"] if _passed(step) else {}
        status = answer.get("refused") or answer.get("status", 200)
        # Without a gateway nothing is a pass, and whoever brings one is nobody.
        # A session that is not for them is no fault of the pass.
        if status in (200, 403, 404) or step in SCENARIOS["a server without gateways"]["steps"]:
            continue
        [event] = step["audit"]
        assert event["action"] == "gateway.refused", step["what"]
        answers[status].add(event["detail"]["reason"])
        if "refused" not in answer:
            assert answer["body"] == {
                "detail": "authentication required"
                if status == 401
                else "the server has just started: try again in a moment"
            }
    assert answers[503] == {"before_start"}
    assert answers[401] == {
        "audience", "credentials", "door", "expired", "expired_key", "gateway", "idle_key", "no_door", "session",
        "signature", "unknown_key", "used",
    }  # fmt: skip


def test_only_the_gateway_that_may_brings_admins() -> None:
    steps = SCENARIOS["every role through every gateway"]["steps"]
    roles = {step["what"]: step["answer"]["role"] for step in steps if step["answer"].get("role")}
    assert {what for what, role in roles.items() if role == "admin"} == {
        f"admin opens {session} through branch" for session in ("public", "operators", "nobodys")
    }


@pytest.mark.parametrize("name", ["a person who stays away", "a key that an admin gave a program"])
def test_a_key_that_sleeps_or_has_expired_opens_nothing(name: str) -> None:
    reasons = [event["detail"].get("reason") for step in SCENARIOS[name]["steps"] for event in step["audit"]]
    assert len([reason for reason in reasons if reason in ("idle_key", "expired_key")]) >= 3


def test_every_connection_ends_once_and_is_not_to_come_back() -> None:
    steps = SCENARIOS["connections end with what let them in"]["steps"]
    kept = [step["keep"] for step in steps if "keep" in step]
    closed = [entry for step in steps for entry in step["closed"]]
    assert sorted(entry["socket"] for entry in closed) == sorted(kept)
    assert {entry["code"] for entry in closed} == {4403}
    assert sum(event["action"] == "gateway.closed" for step in steps for event in step["audit"]) == len(kept)


def test_no_terminal_is_taken_to_be_larger_than_one_can_be() -> None:
    assert max(row["rows"] for row in CORPUS["terminals"]) == 2**32 - 1
    for row in CORPUS["terminals"]:
        assert row["taken"] == {side: min(row[side], 1000) for side in ("columns", "rows")}
        assert row["scrolled"] == row["taken"]["rows"]


def test_a_connection_ends_with_the_variable_that_is_too_much() -> None:
    assert {row["ends"] for row in CORPUS["environments"]} == {True, False}
    for row in CORPUS["environments"]:
        sizes = [len(sent["name"]) + sent["value_bytes"] for sent in row["variables"]]
        fits = [number for number in range(len(sizes) + 1) if number <= 32 and sum(sizes[:number]) <= 1024]
        assert (row["taken"], row["ends"]) == (max(fits), max(fits) < len(sizes)), row["name"]


def test_late_variables_leave_room_for_the_next_shell() -> None:
    assert CORPUS["environment_timing"] == [
        {"first": 31, "late_name": "COLORTERM", "late_value": "truecolor", "accepted": False, "next": 1}
    ]
