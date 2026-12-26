#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Only the invitation gives back the token that was sealed with it."""

from __future__ import annotations

import secrets

import pytest
from provide.uterm.cloudflare._invitations import seal, unseal


def test_the_invitation_opens_it() -> None:
    token, invitation = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
    sealed = seal(token, invitation)
    assert token not in sealed
    assert unseal(sealed, invitation) == token
    assert unseal(sealed, secrets.token_urlsafe(32)) != token
    assert seal(token, secrets.token_urlsafe(32)) != sealed


@pytest.mark.parametrize("stored", ["", "a", "\u00e9", "a-token-that-was-never-sealed"])
def test_anything_else_is_no_token(stored: str) -> None:
    assert unseal(stored, "welcome") != stored or stored == ""


def test_nothing_of_a_token_stays_open() -> None:
    assert len(unseal(seal("t" * 64, "welcome"), "welcome")) == 64
    with pytest.raises(ValueError, match="too long"):
        seal("t" * 65, "welcome")


def test_every_backend_makes_the_same_of_it() -> None:
    assert seal("token", "invitation") == "DIWIlKI="
