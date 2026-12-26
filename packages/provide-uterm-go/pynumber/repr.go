//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pynumber

import (
	"fmt"
	"math"
	"strconv"
	"strings"
)

// Repr writes a float as repr() does: 0 is "0.0", NaN is "nan".
func Repr(v float64) string {
	// Deliberately an if-chain rather than a tagless `switch { case ...: }`: Go's
	// coverage instrumentation attributes a case body's counter starting *after*
	// the case guard, so the guard expression itself sits in a gap no block
	// covers — go-gremlins then reports any mutable literal inside a guard (the
	// -1 sign below) as permanently NOT_COVERED regardless of test quality. An
	// if-condition does not have this gap (its guard is part of the preceding
	// block, which runs on every call), so the -Inf case of the test actually
	// mutation-tests the sign literal.
	if math.IsNaN(v) {
		return "nan"
	}
	if math.IsInf(v, 1) {
		return "inf"
	}
	if math.IsInf(v, -1) {
		return "-inf"
	}
	return finiteRepr(v)
}

// finiteRepr is CPython's float_repr for a finite v: the shortest digits
// that round-trip (strconv's 'e' with precision -1 gives the same ones),
// laid out the way repr lays them out. FormatFloat's own 'g' cannot be
// used: it switches to exponent notation from 1e6 ("1e+06"), where repr
// stays fixed ("1000000.0") until 1e16.
//
// The layout, for decimal exponent x (the digits read d.ddd × 10^x):
//   - x < -4 or x >= 16: exponent notation, "1e-05", "1.5e+16", "-1e+20":
//     the digits with a point after the first only when there are more, then
//     a lower-case e, a sign and at least two exponent digits.
//   - otherwise fixed notation, always with a point and at least one digit
//     after it: "0.0001", "1234567.0", "1234567890123456.0", "-0.0".
func finiteRepr(v float64) string {
	e := strconv.FormatFloat(v, 'e', -1, 64) // "-1.2345e+06"
	sign := ""
	if e[0] == '-' {
		sign, e = "-", e[1:]
	}
	mant, expText, _ := strings.Cut(e, "e")
	x, _ := strconv.Atoi(expText)
	digits := strings.Replace(mant, ".", "", 1)
	if x < -4 || x >= 16 {
		out := digits[:1]
		if len(digits) > 1 {
			out += "." + digits[1:]
		}
		expSign := "+"
		if x < 0 {
			expSign, x = "-", -x
		}
		return fmt.Sprintf("%s%se%s%02d", sign, out, expSign, x)
	}
	point := x + 1 // digits before the decimal point
	// An if-chain rather than a tagless switch, for the coverage reason
	// Repr gives.
	if point <= 0 {
		return sign + "0." + strings.Repeat("0", -point) + digits
	}
	if point >= len(digits) {
		return sign + digits + strings.Repeat("0", point-len(digits)) + ".0"
	}
	return sign + digits[:point] + "." + digits[point:]
}
