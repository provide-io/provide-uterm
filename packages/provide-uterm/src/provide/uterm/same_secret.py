#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Comparison of a secret somebody presented with the one expected."""

from __future__ import annotations

import hmac


def same_secret(presented: str, expected: str) -> bool:
    """Whether the two are equal, in a time that does not tell how much of them is.

    As bytes: ``compare_digest`` raises on text that is not ASCII, and what is
    presented is whatever somebody put into a header.
    """
    return hmac.compare_digest(presented.encode("utf-8", "surrogatepass"), expected.encode("utf-8", "surrogatepass"))
