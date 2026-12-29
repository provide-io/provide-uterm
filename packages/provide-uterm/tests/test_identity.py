#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A name means somebody within a tenant."""

from __future__ import annotations

from types import SimpleNamespace

import pytest

from provide.uterm.identity import identity_in, identity_of


@pytest.mark.parametrize(
    ("tenant", "subject", "identity"),
    [
        ("acme", "alice", "acme/alice"),
        ("globex", "alice", "globex/alice"),
        (None, "alice", "/alice"),
        ("", "alice", "/alice"),
        # Not the alice of acme.
        (None, "acme/alice", "/acme/alice"),
        ("acme", "", "acme/"),
    ],
)
def test_who_somebody_is_among_all_tenants(tenant: str | None, subject: str, identity: str) -> None:
    assert identity_in(tenant, subject) == identity
    assert identity_of(SimpleNamespace(subject_id=subject, tenant_id=tenant)) == identity


def test_who_says_nothing_of_a_tenant_has_none() -> None:
    assert identity_of(SimpleNamespace(subject_id="alice")) == "/alice"


@pytest.mark.parametrize("nobody", [None, "alice", object(), SimpleNamespace(subject_id=None, tenant_id="acme")])
def test_who_has_no_name_is_not_known(nobody: object) -> None:
    assert identity_of(nobody) is None
