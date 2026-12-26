//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package capturestate

import (
	"strings"
	"testing"
)

// A capture file that nests deeper than it may is what one that is no JSON is.
func TestACaptureFileNestsNoDeeperThanItMay(t *testing.T) {
	for depth, want := range map[int]string{
		64: "unknown format", 65: "not an object", 5000: "not an object", 200000: "not an object",
	} {
		text := `{"x":` + strings.Repeat("[", depth-1) + strings.Repeat("]", depth-1) + `}`
		if _, err := ParseBytes([]byte(text), "s1", "login"); err == nil || err.Error() != want {
			t.Errorf("%d deep: %v, want %s", depth, err, want)
		}
	}
}
