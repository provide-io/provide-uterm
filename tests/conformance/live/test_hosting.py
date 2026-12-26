#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session of every connector type, on every server.

What is proved here is that a cell is red when it ought to be: a server that
says ``running`` and shows nothing, one that hosts less than the contract says,
and one that hosts more.
"""

from __future__ import annotations

import contextlib
import json
import os
from typing import TYPE_CHECKING, Any

import asyncssh
import httpx2
import pytest
from harness.drivers import DriverError, DriverSpec, start_server
from harness.expectations import check_all
from harness.hosting import CONTRACT, SERVER_TIMEOUT_S, Hosting, judge, load_contract, run_hosting
from harness.matrix import ERROR, FAIL, PASS, UNSUPPORTED
from harness.otherside import ANSWER, GREETING, LETTERS, LOGGED_IN, OTHER_SIDES
from harness.registry import LANGUAGES, REPO_ROOT, available

if TYPE_CHECKING:
    from collections.abc import Iterator
    from pathlib import Path

ENDED = "the session's program or peer ended"
#: What is seen of a session whose other side came, answered and went.
GOOD: dict[str, dict[str, Any]] = {
    "created": {"status": 200, "lifecycle_state": "starting", "connected": False, "last_error": None},
    "greeted": {"seen": True},
    "quiet": {"lifecycle_state": "running", "connected": True, "last_error": None, "told": False},
    "answered": {"seen": True},
    "late": {"seen": True},
    "letters": {"heard": LETTERS.encode().hex(), "whole": LETTERS, "split": LETTERS},
    "letters_late": {"heard": LETTERS.encode().hex(), "whole": LETTERS, "split": LETTERS},
    "letters_recorded": {"heard": LETTERS.encode().hex(), "whole": LETTERS, "split": LETTERS, "typed": True},
    "ended": {"seen": True, "lifecycle_state": "stopped", "connected": False, "last_error": ENDED},
    "again": {"started": 200, "greeted": True, "answered": True},
    "deleted": {"status": 200, "told": True},
    "gone": {"status": 404},
}
REFUSED = {"created": {"status": 422, "lifecycle_state": None, "connected": None, "last_error": None}}
NOT_STARTED = {
    "created": {"status": 200, "lifecycle_state": "stopped", "connected": False, "last_error": "no programs here"}
}


def _telnet(**not_hosted: str) -> Hosting:
    return Hosting("telnet", greets_with=GREETING, answers_with=ANSWER, ends="stopped", not_hosted=not_hosted)


def _spec(language: str) -> DriverSpec:
    return DriverSpec(language=language, command=("true",))


class TestTheContract:
    def test_has_another_side_for_every_type(self) -> None:
        assert [hosting.name for hosting in load_contract()] == list(OTHER_SIDES)

    @pytest.mark.slow
    def test_names_every_type_that_the_reference_has(self) -> None:
        # A new one is in here, or every server is green without having it.
        (reference,) = available(REPO_ROOT, only=["python"]).servers
        with start_server(reference, auth="dev_token", timeout_s=SERVER_TIMEOUT_S) as running:
            answer = httpx2.post(
                f"{running.base_url}/api/sessions",
                json={"session_id": "one", "connector_type": "fax"},
                headers={"Authorization": f"Bearer {running.token}"},
            )
        types = {hosting.connector_type for hosting in load_contract()}
        assert str(sorted(types)) in answer.json()["detail"]

    def test_excuses_no_reference_and_nobody_without_a_reason(self) -> None:
        for hosting in load_contract():
            assert set(hosting.not_hosted) <= set(LANGUAGES) - {"python"}
            assert all(hosting.not_hosted.values())

    @pytest.mark.parametrize(
        "changes",
        [
            {"telnet": {"not_hosted": {"csharp": ""}}},
            {"telnet": {"not_hosted": {"python": "why not"}}},
            {"telnet": {"not_hosted": {"cobol": "nobody wrote it"}}},
            {"telnet": {"ends": "sometime"}},
            {"telnet": {"hears": "é"}},
            {"telnet": {"greets": "a slip"}},
            {"fax": {}},
        ],
    )
    def test_is_refused_when_it_would_mean_nothing(self, tmp_path: Path, changes: dict[str, Any]) -> None:
        path = tmp_path / "hosting.json"
        path.write_text(json.dumps({**json.loads(CONTRACT.read_text()), **changes}))
        with pytest.raises(ValueError, match="does not match the hosting schema"):
            load_contract(path)

    def test_is_refused_without_one_of_the_types(self, tmp_path: Path) -> None:
        path = tmp_path / "hosting.json"
        path.write_text(json.dumps({**json.loads(CONTRACT.read_text()), "ssh": None}).replace('"ssh": null, ', ""))
        with pytest.raises(ValueError, match="'ssh' is a required property"):
            load_contract(path)

    def test_says_what_code_page_437_makes_of_the_letters(self) -> None:
        contract = {hosting.name: hosting for hosting in load_contract()}
        assert contract["telnet"].shows == contract["ssh_cp437"].shows == LETTERS.encode().decode("cp437")
        assert contract["ssh"].shows == LETTERS
        assert contract["ssh_cp437"].hears == contract["telnet"].hears
        assert bytes.fromhex(contract["telnet"].hears) == LETTERS.encode("cp437", errors="replace")
        assert contract["ssh"].hears == contract["pty"].hears == LETTERS.encode().hex()


class TestTheVerdict:
    def test_is_good_when_all_was_seen(self) -> None:
        cell = judge(_telnet(), "go", GOOD, "")
        assert (cell.scenario_id, cell.server, cell.client, cell.status) == ("hosting_telnet", "go", "browser", PASS)

    @pytest.mark.parametrize("hosting", [one for one in load_contract() if one.refuses is None], ids=lambda one: one.id)
    def test_asks_of_every_type_for_each_step(self, hosting: Hosting) -> None:
        # Of a session that nothing was seen of, each step is told, not only the first.
        failures = check_all(hosting.expectations, {step: {} for step in GOOD})
        ends = {"ended", "again"} if hosting.ends is not None else set()
        assert {failure.expectation.step for failure in failures} == set(GOOD) - {"ended", "again"} | ends

    def test_is_red_when_a_server_only_says_that_it_runs(self) -> None:
        steps = {
            "created": GOOD["created"],
            "greeted": {"seen": False},
            "deleted": {"status": 200, "told": False},
            "gone": {"status": 404},
        }
        cell = judge(_telnet(), "csharp", steps, "")
        assert cell.status == FAIL
        assert [failure.expectation.step for failure in cell.failures] == ["greeted", "deleted"]
        assert str(cell.detail).endswith("the browser last saw ''")

    @pytest.mark.parametrize(
        ("step", "path", "value"),
        [
            ("quiet", "lifecycle_state", "stopped"),
            ("quiet", "connected", False),
            ("quiet", "told", True),
            ("answered", "seen", False),
            ("late", "seen", False),
            ("letters", "heard", "e93f3f"),
            ("letters", "whole", None),
            ("letters", "split", "\ufffd\ufffd界🙂"),
            ("letters_late", "split", "Ã©ç\x95\x8c"),
            ("letters_recorded", "whole", "e?"),
            ("letters_recorded", "typed", False),
            ("ended", "seen", False),
            ("ended", "lifecycle_state", "running"),
            ("ended", "connected", True),
            ("ended", "last_error", None),
            ("again", "started", 404),
            ("again", "greeted", False),
            ("again", "answered", False),
            ("deleted", "status", 500),
            ("deleted", "told", False),
            ("gone", "status", 200),
        ],
    )
    def test_is_red_for_each_thing_that_is_otherwise(self, step: str, path: str, value: Any) -> None:
        cell = judge(_telnet(), "go", {**GOOD, step: {**GOOD[step], path: value}}, "half a wo")
        assert cell.status == FAIL
        assert [(one.expectation.step, one.expectation.path) for one in cell.failures] == [(step, path)]
        assert "half a wo" in str(cell.detail)

    @pytest.mark.parametrize("steps", [REFUSED, NOT_STARTED])
    def test_is_red_when_a_server_hosts_less_than_the_contract_says(self, steps: dict[str, Any]) -> None:
        # The second was answered 200, and then there was nothing to look at.
        cell = judge(_telnet(), "rust", steps, "")
        assert cell.status == FAIL

    @pytest.mark.parametrize("steps", [REFUSED, NOT_STARTED])
    def test_is_the_reason_where_the_contract_has_one(self, steps: dict[str, Any]) -> None:
        cell = judge(_telnet(rust="no wires"), "rust", steps, "")
        assert (cell.status, cell.detail, cell.counts_against_the_run) == (UNSUPPORTED, "no wires", False)

    def test_is_red_when_a_server_hosts_what_it_is_excused_from(self) -> None:
        cell = judge(_telnet(rust="no wires"), "rust", GOOD, "")
        assert cell.status == FAIL
        assert "did not refuse it" in str(cell.detail)


class TestAnOtherSideThatIsNotTrusted:
    HOSTING = Hosting("ssh", GREETING, ANSWER, ends=None, not_hosted={}, refuses="revoked", name="ssh_revoked")
    REFUSES: dict[str, dict[str, Any]] = {
        "created": GOOD["created"],
        "refused": {"why": True, "connected": False, "logged_in": False},
        "deleted": {"status": 200},
        "gone": {"status": 404},
    }

    def test_is_good_when_no_session_comes_of_it(self) -> None:
        cell = judge(self.HOSTING, "go", self.REFUSES, "")
        assert (cell.scenario_id, cell.status) == ("hosting_ssh_revoked", PASS)

    @pytest.mark.parametrize(("path", "value"), [("why", False), ("connected", True), ("logged_in", True)])
    def test_is_red_for_each_thing_that_is_otherwise(self, path: str, value: bool) -> None:
        steps = {**self.REFUSES, "refused": {**self.REFUSES["refused"], path: value}}
        cell = judge(self.HOSTING, "go", steps, "")
        assert cell.status == FAIL
        assert [one.expectation.path for one in cell.failures] == [path]

    @pytest.mark.parametrize("name", ["ssh", "ssh_cp437", "ssh_revoked"])
    async def test_whoever_trusts_it_and_logs_in_is_noticed(self, tmp_path: Path, name: str) -> None:
        # Or nobody would ever be seen to, whatever a server does.
        async with OTHER_SIDES[name](tmp_path) as config:
            assert ("@revoked * " in (tmp_path / "known_hosts").read_text()) is (name == "ssh_revoked")
            assert not (tmp_path / LOGGED_IN).exists()
            login = {key: config[key] for key in ("host", "port", "username", "password")}
            async with asyncssh.connect(**login, known_hosts=None, config=[], client_keys=None, agent_path=None):
                assert (tmp_path / LOGGED_IN).exists()


class TestTheRun:
    def test_a_server_that_does_not_start_is_an_error_for_every_type(self) -> None:
        @contextlib.contextmanager
        def nothing(_spec: DriverSpec, **_kwargs: Any) -> Iterator[None]:
            raise DriverError("it did not start")
            yield

        cells = run_hosting(load_contract(), [_spec("go"), _spec("rust")], start_server=nothing)
        assert [cell.scenario_id for cell in cells[:4]] == [
            "hosting_shell",
            "hosting_shell",
            "hosting_ushell",
            "hosting_ushell",
        ]
        assert len(cells) == 2 * len(load_contract())
        assert {(cell.status, cell.detail) for cell in cells} == {(ERROR, "it did not start")}

    def test_no_server_is_started_for_nothing(self) -> None:
        def never(_spec: DriverSpec, **_kwargs: Any) -> Any:
            pytest.fail("nothing was asked of it")

        assert run_hosting([], [_spec("go")], start_server=never) == ()


@pytest.mark.slow
def test_a_server_hosts_what_the_contract_says() -> None:
    servers = available(REPO_ROOT, only=[os.environ.get("SERVER_IMPL", "python")]).servers
    assert servers
    red = [cell for cell in run_hosting(load_contract(), servers) if cell.counts_against_the_run]
    assert red == []
