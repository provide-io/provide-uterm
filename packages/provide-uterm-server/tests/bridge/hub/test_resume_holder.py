#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who a resume token is given to: the person, or the link of somebody who did not sign in."""

from __future__ import annotations

from types import SimpleNamespace

from provide.uterm.server.app.factory_tunnel_auth import with_link
from provide.uterm.server.bridge.hub.resume import InMemoryResumeStore, holder_of
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.tunnel.token_hash import hash_token


def _holder(principal: Principal | None, share_token: str = "") -> str | None:
    return holder_of(SimpleNamespace(state=SimpleNamespace(uterm_principal=principal, uterm_share_token=share_token)))


def _person(subject: str = "alice", tenant: str | None = "acme", issuer: str | None = "https://a.example") -> Principal:
    return Principal(subject, tenant_id=tenant, claims={} if issuer is None else {"iss": issuer})


def test_a_person_is_the_name_the_tenant_and_who_says_so() -> None:
    assert _person().person == ("https://a.example", "acme", "alice")
    assert _holder(_person()) == '["https://a.example", "acme", "alice"]'
    assert _holder(_person()) == _holder(
        Principal("alice", tenant_id="acme", claims={"iss": "https://a.example", "n": 1})
    )
    others = [_person("bob"), _person(tenant=None), _person(tenant="globex"), _person(issuer=None)]
    others += [_person(issuer="https://b.example")]
    holders = {_holder(other) for other in [_person(), *others]}
    assert len(holders) == 6


def test_a_link_is_known_by_its_token() -> None:
    link = Principal("share:s1:viewer", tunnel_share=True)
    guest = with_link(Principal("anonymous"), link)
    assert _holder(guest, "t1") == f'["link", "{hash_token("t1")}"]'
    assert _holder(guest, "t2") != _holder(guest, "t1")
    # Somebody who signed in is that person, with a link or without.
    assert _holder(with_link(_person(), link), "t1") == _holder(_person())


def test_nobody_is_known_where_nobody_signs_in() -> None:
    assert _holder(None) is None
    assert holder_of(SimpleNamespace()) is None
    guest = Principal("share:s1:viewer", link=Principal("share:s1:viewer"))
    assert holder_of(SimpleNamespace(state=SimpleNamespace(uterm_principal=guest))) == '["link", ""]'


async def test_the_store_in_memory_says_whose_a_token_is() -> None:
    store = InMemoryResumeStore()
    session = await store.get(await store.create("w1", "admin", 60, holder="ann"))
    assert session is not None
    assert session.holder == "ann"
