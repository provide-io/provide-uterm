#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The pass of an SSH gateway: what it opens, and every way to spoil one.

The corpus ``gatewaypass_golden.json`` is what the ports are held to. It is
replayed here also, so that what it records was meant and not only recorded.
"""

from __future__ import annotations

import base64
import json
from dataclasses import asdict
from pathlib import Path
from typing import Any

import pytest
from cryptography.hazmat.primitives.serialization import load_pem_private_key
from hypothesis import assume, given
from hypothesis import strategies as st

from provide.uterm.server import gateway_pass as gp

CORPUS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "gatewaypass_golden.json").read_text("utf-8")
)
SERVER = CORPUS["server"]
NOW = CORPUS["passes"][0]["now"]
GOOD = CORPUS["passes"][0]["authorization"][0]
FINGERPRINT = CORPUS["passes"][0]["pass"]["fingerprint"]


def private_key(name: str = "office") -> Any:
    return load_pem_private_key(CORPUS["keys"][name]["private_pem"].encode(), None)


def verifier(settings: dict[str, Any] | None = None, **kwargs: Any) -> gp.PassVerifier:
    server = SERVER | (settings or {})
    kwargs.setdefault("allow", lambda _gateway: True)
    return gp.PassVerifier(
        {name: gp.load_gateway_key(CORPUS["keys"][name]["public_pem"]) for name in server["gateways"]},
        server["audience"],
        clock_skew_s=server["clock_skew_seconds"],
        started_at=server["started_at"],
        **kwargs,
    )


def ask(judge: gp.PassVerifier, request: dict[str, Any]) -> dict[str, Any]:
    try:
        said = judge.verify(
            request["authorization"],
            other_credentials=request["other_credentials"],
            act=request["act"],
            session_id=request["session_id"],
            now=request["now"],
        )
    except gp.PassRefusedError as exc:
        assert str(exc) == exc.reason
        return {"refused": exc.reason, "proved": exc.refused is not None}
    return {"pass": asdict(said)}


def make(**changes: Any) -> str:
    said: dict[str, Any] = {
        "gateway": "office",
        "audience": SERVER["audience"],
        "act": gp.ACT_KEY,
        "fingerprint": FINGERPRINT,
        "address": "192.0.2.7",
        "now": NOW,
    }
    return gp.make_pass(private_key(), **(said | changes))


@pytest.mark.parametrize("row", CORPUS["passes"], ids=lambda row: row["name"])
def test_a_pass_is_judged_as_recorded(row: dict[str, Any]) -> None:
    expected = {key: row[key] for key in ("pass", "refused", "proved") if key in row}
    assert ask(verifier(row["server"]), row) == expected


@pytest.mark.parametrize("told", CORPUS["histories"], ids=lambda told: told["name"])
def test_a_pass_is_good_once(told: dict[str, Any]) -> None:
    used = gp.UsedPasses(told["limit"])
    allowed: list[bool] = []
    judge = verifier(used=used, allow=lambda _gateway: allowed[-1])
    for step in told["steps"]:
        allowed.append(step["allowed"])
        expected = {key: step[key] for key in ("pass", "refused", "proved") if key in step}
        assert ask(judge, step) == expected
        assert len(used) == step["remembered"]


@pytest.mark.parametrize("row", CORPUS["carries"], ids=str)
def test_what_is_meant_to_be_a_pass(row: dict[str, Any]) -> None:
    assert gp.carries_pass(row["authorization"]) is row["carries"]


@pytest.mark.parametrize("row", CORPUS["audiences"], ids=lambda row: repr(row["url"]))
def test_the_origin_of_a_server(row: dict[str, Any]) -> None:
    if row["audience"] is None:
        with pytest.raises(ValueError, match="must be|holds") as refused:
            gp.pass_audience(row["url"])
        assert "secret" not in str(refused.value)
        return
    assert gp.pass_audience(row["url"]) == row["audience"]
    assert gp.is_safe_origin(row["audience"]) is row["safe"]


def test_what_ends_in_the_name_of_this_machine_is_not_this_machine() -> None:
    assert not gp.is_safe_origin("http://example.com://localhost")


@pytest.mark.parametrize("row", CORPUS["gateway_ids"], ids=lambda row: repr(row["id"]))
def test_what_may_name_a_gateway(row: dict[str, Any]) -> None:
    assert gp.is_gateway_id(row["id"]) is row["valid"]


@pytest.mark.parametrize("row", CORPUS["public_keys"], ids=lambda row: row["name"])
def test_what_may_be_the_key_of_a_gateway(row: dict[str, Any]) -> None:
    if row["error"] is None:
        assert gp.load_gateway_key(row["pem"]).curve.name == "secp256r1"
        return
    with pytest.raises(ValueError, match=row["error"]) as refused:
        gp.load_gateway_key(row["pem"])
    assert str(refused.value) == row["error"]
    # A private key pasted by mistake is not repeated by whatever prints the error.
    assert refused.value.__cause__ is None
    assert refused.value.__context__ is None or refused.value.__suppress_context__


@pytest.mark.parametrize("row", CORPUS["made"], ids=lambda row: row["act"])
def test_a_gateway_makes_what_a_server_takes(row: dict[str, Any]) -> None:
    made = make(act=row["act"], session_id=row["session_id"], now=row["now"])

    header, claims = (
        json.loads(base64.urlsafe_b64decode(part + "==")) for part in made.removeprefix("UtermGateway ").split(".")[:2]
    )
    assert header == row["header"]
    assert claims.pop("jti")
    assert claims == row["claims"]
    request = {"authorization": [made], "other_credentials": False, **row}
    assert ask(verifier(), request)["pass"]["act"] == row["act"]


def test_a_pass_is_as_short_as_json_can_be() -> None:
    header, claims = (
        base64.urlsafe_b64decode(part + "==").decode() for part in make().removeprefix("UtermGateway ").split(".")[:2]
    )
    assert header == json.dumps(json.loads(header), separators=(",", ":"))
    assert claims == json.dumps(json.loads(claims), separators=(",", ":"))


def test_every_pass_is_another() -> None:
    assert make() != make()


def test_the_table_of_used_passes_has_the_size_that_was_decided() -> None:
    used = gp.UsedPasses()
    assert gp.MAX_USED_PASSES == CORPUS["limits"]["max_used"] == 100_000
    for index in range(gp.MAX_USED_PASSES):
        assert used.use(str(index), until=2, now=1) is None
    assert used.use("one more", until=2, now=1) == "full"
    assert used.use("one more", until=3, now=2) is None
    assert len(used) == 1


def test_passes_are_forgotten_as_each_is_over_whatever_their_order() -> None:
    used = gp.UsedPasses()
    for name, until in (("late", 30), ("early", 10), ("middle", 20)):
        assert used.use(name, until=until, now=0) is None
    assert used.use("late", until=30, now=20) == "used"
    assert len(used) == 1


def test_the_limits_are_those_recorded() -> None:
    assert CORPUS["limits"] == {
        "scheme": "UtermGateway",
        "lifetime_s": 30,
        "max_lifetime_s": 60,
        "max_skew_s": 15,
        "max_ahead_s": 3,
        "max_used": 100_000,
        "max_chars": 4096,
    }


def test_the_limit_of_a_gateway_is_asked_by_its_name() -> None:
    asked: list[str] = []

    def allow(gateway: str) -> bool:
        asked.append(gateway)
        return False

    with pytest.raises(gp.PassRateError) as refused:
        verifier(allow=allow).verify([make()], other_credentials=False, act="key", session_id=None, now=NOW)
    assert asked == ["office"]
    assert refused.value.refused is not None
    assert refused.value.refused.gateway == "office"


def test_a_bad_pass_does_not_count_against_the_gateway_it_names() -> None:
    def allow(_gateway: str) -> bool:
        raise AssertionError("asked for a pass that is not the gateway's")

    judge = verifier(allow=allow)
    for spoiled in (make()[:-4] + "AAAA", "UtermGateway x"):
        with pytest.raises(gp.PassRefusedError):
            judge.verify([spoiled], other_credentials=False, act="key", session_id=None, now=NOW)


@given(st.one_of(st.text(), st.binary().map(lambda raw: raw.decode("latin-1"))), st.integers(0, 2))
def test_nothing_that_is_sent_is_an_error(junk: str, place: int) -> None:
    parts = GOOD.removeprefix("UtermGateway ").split(".")
    parts[place] = base64.urlsafe_b64encode(junk.encode("utf-8", "surrogatepass")).rstrip(b"=").decode()
    judge = verifier()
    for value in (junk, f"UtermGateway {junk}", f"UtermGateway {'.'.join(parts)}"):
        with pytest.raises(gp.PassRefusedError):
            judge.verify([value], other_credentials=False, act="key", session_id=None, now=NOW)


@given(st.integers(len("UtermGateway "), len(GOOD) - 1), st.sampled_from("ABCXYZabcxyz0189-_.="))
def test_no_single_change_to_a_pass_leaves_it_good(at: int, char: str) -> None:
    assume(char != GOOD[at])
    with pytest.raises(gp.PassRefusedError):
        verifier().verify(
            [GOOD[:at] + char + GOOD[at + 1 :]], other_credentials=False, act="key", session_id=None, now=NOW
        )


# As close together as clocks may differ: far apart, the pass would have expired anyway.
@given(
    made_ms=st.integers(-5_000, 5_000),
    used_ms=st.integers(-5_000, 5_000),
    until_restart_ms=st.integers(1, 5_000),
    until_asked_ms=st.integers(0, 5_000),
    skew=st.integers(0, 15),
)
def test_a_pass_that_was_used_before_a_restart_is_not_good_after_it(
    made_ms: int, used_ms: int, until_restart_ms: int, until_asked_ms: int, skew: int
) -> None:
    restarted_ms = used_ms + until_restart_ms
    used_at, restarted_at, asked_at = (NOW + ms / 1000 for ms in (used_ms, restarted_ms, restarted_ms + until_asked_ms))
    used = make(now=NOW + made_ms / 1000)

    def takes(started_at: float, now: float) -> bool:
        judge = verifier({"started_at": started_at, "clock_skew_seconds": skew})
        answer = ask(judge, CORPUS["passes"][0] | {"authorization": [used], "now": now})
        return "pass" in answer

    assert not (takes(NOW - 1000, used_at) and takes(restarted_at, asked_at))


def test_the_lowest_explicit_port_is_preserved() -> None:
    assert gp.pass_audience("https://example.test:1/page") == "https://example.test:1"


@pytest.mark.parametrize(
    ("url", "message"),
    [
        ("example.test", "must be an http(s) URL without a user, a query or a fragment"),
        ("https://[1234]", "holds an IPv6 address that is none"),
        ("https://example.test:0", "holds a port that is none"),
    ],
)
def test_origin_errors_explain_the_invalid_part(url: str, message: str) -> None:
    with pytest.raises(ValueError, match="must be|holds") as error:
        gp.pass_audience(url)
    assert str(error.value) == message
