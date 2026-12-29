//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package pynumber reads and rounds numbers as the reference does, whose int() takes more
// than strconv, and whose round() halves nothing away from zero.
package pynumber

import (
	"errors"
	"strconv"
	"strings"
	"unicode"
)

// errNoNumber is what text gets that is no whole number.
var errNoNumber = errors.New("not a whole number")

// Int is int(text): decimal digits of any script, single underscores between them, a sign
// before them and space around them. A number that no int holds is the nearest one, with
// an error that is [strconv.ErrRange].
func Int(text string) (int, error) {
	text = strings.TrimFunc(text, IsSpace)
	digits := strings.TrimLeft(text, "+-")
	if len(text)-len(digits) > 1 {
		return 0, errNoNumber
	}
	plain := []byte(text[:len(text)-len(digits)])
	between := false
	for _, r := range digits {
		switch {
		case unicode.IsDigit(r):
			plain = append(plain, '0'+byte(DigitValue(r)))
		case r != '_' || !between:
			return 0, errNoNumber
		}
		between = r != '_'
	}
	if !between {
		return 0, errNoNumber
	}
	return strconv.Atoi(string(plain))
}

// IsSpace reports whether str.isspace says so of r. That has the information separators
// U+001C to U+001F as well.
func IsSpace(r rune) bool { return unicode.IsSpace(r) || r >= 0x1c && r <= 0x1f }

// DigitValue is the value of the decimal digit r. Each block of them is a whole number of
// runs from 0 to 9, so it is how far r is into its block, modulo ten.
func DigitValue(r rune) int {
	if r <= '9' {
		return int(r - '0')
	}
	zero := r
	for unicode.IsDigit(zero - 1) {
		zero--
	}
	return int(r-zero) % 10
}

// Round is round(value, places): the decimal nearest to what value is exactly, and of two
// that are as near the even one. There are at least 0 places.
func Round(value float64, places int) float64 {
	rounded, _ := strconv.ParseFloat(strconv.FormatFloat(value, 'f', places, 64), 64)
	return rounded
}
