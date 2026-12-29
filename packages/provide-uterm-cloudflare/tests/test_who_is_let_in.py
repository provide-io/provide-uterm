#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who gets into a session and as what, by who they are and by a link that they hold.

``withdrawn_golden.json`` has it under ``opened``, as the hosted server says.
Whoever it does not list there is turned away.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, signed_in

from provide.uterm.tunnel.token_hash import hash_token

CORPUS: dict[str, Any] = json.loads(
    (Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "withdrawn_golden.json").read_text("utf-8")
)
# The edge knows no API keys, and nobody by a token whose name is that of a guest.
PEOPLE = {
    name: person
    for name, person in CORPUS["people"].items()
    if person["subject"] != "apikey" and not person["subject"].startswith("share:")
}
LINKS = {None: {}, **{kind: {"cookie": f"uterm_tunnel_s1={kind}"} for kind in ("watch", "drive")}}
OPENED = {(row["door"], row["session"], row["who"], row["link"]): row for row in CORPUS["opened"]}


def _edge(session: str) -> Edge:
    tokens = {"share_token_hash": hash_token("watch"), "control_token_hash": hash_token("drive")}
    return Edge(registry=Registry({"s1": CORPUS["sessions"][session] | tokens}))


def _headers(who: str, link: str | None) -> dict[str, str]:
    person = PEOPLE[who]
    own = {} if person["subject"] == "anonymous" else signed_in(person["role"], person["subject"], person["tenant"])
    return {**LINKS[link], **own}


@pytest.mark.parametrize("who", PEOPLE)
@pytest.mark.parametrize("session", CORPUS["sessions"])
async def test_everybody_is_at_the_terminal_what_the_hosted_server_makes_of_them(session: str, who: str) -> None:
    got, wanted = {}, {}
    for link in LINKS:
        status, browser = await _edge(session).knock("/ws/browser/s1/term", _headers(who, link))
        got[link] = browser.take()[0]["role"] if status == 101 else None
        row = OPENED.get(("terminal", session, who, link))
        wanted[link] = row and row["role"]
    assert got == wanted


@pytest.mark.parametrize("who", PEOPLE)
@pytest.mark.parametrize("session", CORPUS["sessions"])
async def test_everybody_reads_and_takes_control_as_on_the_hosted_server(session: str, who: str) -> None:
    owned, person = CORPUS["sessions"][session], PEOPLE[who]
    of_the_owner = (owned.get("owner"), owned.get("tenant_id")) == (person["subject"], person["tenant"])
    # The input mode is an owner's too, unless they are a viewer, who only watches.
    drives = of_the_owner and person["role"] != "viewer"
    for link in LINKS:
        edge, headers = _edge(session), _headers(who, link)
        await edge.worker()
        read, _ = await edge.ask("/api/sessions/s1/snapshot", headers=headers)
        assert (read == 200) == (("reader", session, who, link) in OPENED), link
        for path, body in (("hijack/acquire", {}), ("input_mode", {"input_mode": "open"})):
            took, _ = await edge.ask(f"/worker/s1/{path}", method="POST", body=body, headers=headers)
            may = ("lease", session, who, link) in OPENED or (drives and path == "input_mode")
            assert (took == 200) == may, (link, path)
            edge = _edge(session)
            await edge.worker()


@pytest.mark.parametrize(("session", "typed"), [("private", False), ("of the operators", True)])
async def test_a_link_to_watch_lets_nobody_type_who_could_not_without_it(session: str, typed: bool) -> None:
    edge = _edge(session)
    worker = await edge.worker()
    await edge.ask("/worker/s1/input_mode", method="POST", body={"input_mode": "open"}, headers=LINKS["drive"])
    browser = await edge.join("/ws/browser/s1/term", _headers("bob", "watch"))
    worker.take()
    await edge.runtime.webSocketMessage(browser, "ls\r")
    assert any("ls" in json.dumps(frame) for frame in worker.take()) == typed
