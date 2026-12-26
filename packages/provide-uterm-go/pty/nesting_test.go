//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"context"
	"strings"
	"testing"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

func TestAnEventNestsNoDeeperThanItMay(t *testing.T) {
	for depth, may := range nestings {
		line := `{"event":"open","username":"zed","pid":11,"pad":` + nesting(depth-1) + `}`
		if _, ok := ParsePamEvent(context.Background(), []byte(line)); ok != may {
			t.Errorf("%d deep: %v", depth, ok)
		}
	}
}
