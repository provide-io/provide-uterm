#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Mutation-killing suite for how ``routes/`` reads fields a client controls."""

from __future__ import annotations

import pytest
from fastapi import HTTPException

from provide.uterm.server.routes._helpers import finite_number, whole_number


class TestWholeNumber:
    @pytest.mark.parametrize("payload", [{}, {"n": None}, {"other": 1}])
    def test_a_field_that_was_not_given_is_none(self, payload: dict[str, object]) -> None:
        assert whole_number(payload, "n") is None

    @pytest.mark.parametrize(("raw", "expected"), [(0, 0), (-1, -1), ("22", 22), (" 22 ", 22), (22.9, 22)])
    def test_what_int_reads_is_read(self, raw: object, expected: int) -> None:
        assert whole_number({"n": raw}, "n") == expected

    @pytest.mark.parametrize("raw", [True, False, "", "x", "1.5", [], {}, float("nan"), float("inf")])
    def test_anything_else_is_a_422_naming_the_field(self, raw: object) -> None:
        with pytest.raises(HTTPException) as refused:
            whole_number({"n": raw}, "n")
        assert (refused.value.status_code, refused.value.detail) == (422, "n must be a whole number")


class TestFiniteNumber:
    @pytest.mark.parametrize("payload", [{}, {"n": None}])
    def test_absent_and_null_mean_not_given(self, payload: dict[str, object]) -> None:
        assert finite_number(payload, "n") is None

    @pytest.mark.parametrize(("raw", "expected"), [(1.5, 1.5), ("2", 2.0), (0, 0.0)])
    def test_a_finite_number_is_read(self, raw: object, expected: float) -> None:
        assert finite_number({"n": raw}, "n") == expected

    @pytest.mark.parametrize("raw", [True, "x", [1], float("nan"), float("inf"), 10**400])
    def test_anything_else_is_a_422_that_names_the_field(self, raw: object) -> None:
        with pytest.raises(HTTPException) as refusal:
            finite_number({"n": raw}, "n")
        assert (refusal.value.status_code, refusal.value.detail) == (422, "n must be a finite number")
