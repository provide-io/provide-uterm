//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package mcp

import (
	"math"
	"testing"
)

// How pydantic reads what a corpus does not hold; an empty code says that it is taken.
func TestNumbersAsAModelMaySpellThem(t *testing.T) {
	for _, row := range []struct {
		value     any
		integer   any
		noInteger string
		number    any
		noNumber  string
	}{
		{"\t45\n", 45, "", 45.0, ""},
		{"-0", 0, "", 0.0, ""},
		{"045", 45, "", 45.0, ""},
		{"1_000.0", 1000, "", 1000.0, ""},
		{"45.", nil, "int_parsing", 45.0, ""},
		{"45.00_0", nil, "int_parsing", 45.0, ""},
		{".5", nil, "int_parsing", 0.5, ""},
		{"1_e5", nil, "int_parsing", 100000.0, ""},
		{"+ 45", nil, "int_parsing", nil, "float_parsing"},
		{"_1", nil, "int_parsing", nil, "float_parsing"},
		{"1_", nil, "int_parsing", nil, "float_parsing"},
		{"1__0", nil, "int_parsing", nil, "float_parsing"},
		{"0x10", nil, "int_parsing", nil, "float_parsing"},
		{"0X1p4", nil, "int_parsing", nil, "float_parsing"},
		{"1.2.3", nil, "int_parsing", nil, "float_parsing"},
		{"-Infinity", nil, "int_parsing", math.Inf(-1), ""},
		{"1e400", nil, "int_parsing", math.Inf(1), ""},
		{"NaN", nil, "int_parsing", nil, "finite_number"},
		{true, 1, "", 1.0, ""},
		{false, 0, "", 0.0, ""},
		{1e300, math.MaxInt64, "", 1e300, ""},
		{-1e300, math.MinInt64, "", -1e300, ""},
		{"99999999999999999999", math.MaxInt64, "", 1e20, ""},
		{[]any{}, nil, "int_type", nil, "float_type"},
	} {
		if got, _, code := readInteger(row.value); got != row.integer || code != row.noInteger {
			t.Errorf("%q as an integer is %v (%s)", row.value, got, code)
		}
		if got, _, code := readNumber(row.value); got != row.number || code != row.noNumber {
			t.Errorf("%q as a number is %v (%s)", row.value, got, code)
		}
	}
}
