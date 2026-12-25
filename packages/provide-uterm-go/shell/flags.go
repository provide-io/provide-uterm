//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"regexp"
	"strconv"
)

// maxFPS is the highest speed, which no terminal shows either.
const maxFPS = 1000.0

var (
	wholeRE   = regexp.MustCompile(`^[0-9]+$`)
	decimalRE = regexp.MustCompile(`^([0-9]+(\.[0-9]*)?|\.[0-9]+)$`)
)

// wholeNumber is the number, from 1 to highest, that value is.
func wholeNumber(value string, highest int) (int, bool) {
	number, err := strconv.Atoi(value)
	return number, err == nil && wholeRE.MatchString(value) && number >= 1 && number <= highest
}

// speed is the speed, above 0 and at most maxFPS, that value is.
func speed(value string) (float64, bool) {
	number, err := strconv.ParseFloat(value, 64)
	return number, err == nil && decimalRE.MatchString(value) && number > 0 && number <= maxFPS
}
