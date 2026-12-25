#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""In header mode the proxy's word is not topped up from the browser's cookies.

A cookie is the caller's own claim. Once the proxy has asserted any part of the
identity, a part it left out is absent, not something the caller may fill in.
"""

from __future__ import annotations

import pytest

from provide.uterm.server.auth import LocalIdentityProvider
from provide.uterm.server.models import AuthConfig

_COOKIES = {"uterm_principal": "mallory", "uterm_role": "admin", "uterm_tenant": "globex"}


def _auth() -> AuthConfig:
    return AuthConfig(mode="header", worker_bearer_token="w" * 40)


def test_role_cookie_does_not_complete_a_principal_header() -> None:
    principal = LocalIdentityProvider(_auth())._principal_from_header_auth({"x-uterm-principal": "alice"}, _COOKIES)
    assert principal.subject_id == "alice"
    assert principal.roles == frozenset({"viewer"})
    assert principal.tenant_id is None


@pytest.mark.parametrize(
    ("headers", "subject", "roles", "tenant"),
    [
        ({"x-uterm-role": "operator"}, "anonymous", {"operator"}, None),
        ({"x-uterm-tenant": "acme"}, "anonymous", {"viewer"}, "acme"),
        # A header the proxy sent empty is still the proxy speaking.
        ({"x-uterm-principal": ""}, "anonymous", {"viewer"}, None),
    ],
)
def test_any_identity_header_silences_every_cookie(
    headers: dict[str, str], subject: str, roles: set[str], tenant: str | None
) -> None:
    principal = LocalIdentityProvider(_auth())._principal_from_header_auth(headers, _COOKIES)
    assert (principal.subject_id, set(principal.roles), principal.tenant_id) == (subject, roles, tenant)


def test_cookies_speak_only_when_no_identity_header_is_present() -> None:
    principal = LocalIdentityProvider(_auth())._principal_from_header_auth({"x-other": "1"}, _COOKIES)
    assert (principal.subject_id, principal.roles, principal.tenant_id) == (
        "mallory",
        frozenset({"admin"}),
        "globex",
    )
