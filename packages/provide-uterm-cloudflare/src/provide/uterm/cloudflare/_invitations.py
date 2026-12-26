#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How the registry keeps the token that an invitation is exchanged for.

Whoever redeems an invitation gets the token itself, of which the registry has
a digest only. So it is sealed with the invitation, which nobody has but whom
the link was given to: what the registry has lets nobody in.
"""

from __future__ import annotations

import base64
import hashlib
import hmac

_PURPOSE = b"provide-uterm tunnel invitation"


def _with_pad(text: bytes, invitation: str) -> bytes:
    """*text*, or what was made of it before, under a pad as long as a digest.

    An invitation is random and seals one token, so its pad is used once.
    """
    pad = hmac.digest(invitation.encode(), _PURPOSE, hashlib.sha512)
    return bytes(a ^ b for a, b in zip(text, pad, strict=False))


def seal(token: str, invitation: str) -> str:
    """The *token* as only the *invitation* opens it. It has 64 characters at most."""
    text = token.encode()
    if len(text) > hashlib.sha512().digest_size:
        raise ValueError("the token is too long to be sealed")
    return base64.urlsafe_b64encode(_with_pad(text, invitation)).decode()


def unseal(sealed: str, invitation: str) -> str:
    """What was sealed with the *invitation*. Of anything else it is no token; its digest tells."""
    try:
        return _with_pad(base64.urlsafe_b64decode(sealed), invitation).decode()
    except ValueError:
        return ""
